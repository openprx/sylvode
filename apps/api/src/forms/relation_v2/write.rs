use super::{Reader, Refusal, fields, key, members::Delta, relation_read_scope};
use crate::{
    error::ApiError,
    forms::{
        projections::refresh_record_projection,
        schema::{FormField, parse_field_at},
        values::{field_hidden_by_condition, field_read_only_by_condition},
    },
    routes::form::{FormResponse, insert_form_event_with_idempotency, render_title},
};
use futures_util::FutureExt;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub enum WriteMode<'a> {
    Create(super::claim::Claims),
    Update(&'a Value),
}

/// The source is locked (or private on create). Normalize scalar inputs, apply authorized link
/// operations, then calculate derived values and validate the resulting record in the same transaction.
pub async fn write(
    tx: &DatabaseTransaction,
    reader: &Reader<'_>,
    form: &FormResponse,
    ctx: &crate::forms::rules::WriteContext,
    mode: WriteMode<'_>,
    input: &Value,
    mut scalars: Value,
    checked: &BTreeSet<String>,
) -> Result<(crate::forms::values::NormalizedValues, Changes), ApiError> {
    use crate::forms::{
        validation::{validate_create, validate_update},
        values::NormalizedValues,
    };
    use crate::routes::form::{apply_autonumber_values, calculate_with_declarations};
    crate::middleware::write_credential::WriteCredential::presented_for_write()?;
    let actor = ctx.caller.actor_id.filter(|_| !ctx.caller.is_bot);
    let record = ctx.record_id.ok_or(ApiError::Internal)?;
    let (prior, claims) = match mode {
        WriteMode::Create(claims) => (None, claims),
        WriteMode::Update(old) => (Some(old), super::claim::Claims::default()),
    };
    super::check_output_input(&form.schema, input)?;
    super::strip_outputs(&form.schema, &mut scalars);
    let plan = plan(tx, reader, form, prior.map(|values| (record, values)), input, &scalars).await??;
    let mut parents = super::parent_ids(tx, &[record]).await?;
    let links = plan.sync(tx, form, record, actor).await?;
    super::owner::assign(tx, reader, form, record, prior, &mut scalars).await?;
    if prior.is_none()
        && let Some(role) = reader.role()
    {
        // Inherited ownership is known only after the relation and its owner have been assigned.
        crate::forms::permissions::ensure_record_scope_allows_owner_with_conn(
            tx,
            form.id,
            role,
            reader.user().ok_or(ApiError::Internal)?,
            super::owner::user(&form.schema, &scalars),
        )
        .await?;
    }
    let mut pending = Vec::new();
    let claimed = super::claim::apply(tx, reader, &claims, ctx, record, &mut pending)
        .boxed()
        .await?;
    if !links.inserted.is_empty() {
        super::lookup::snapshots(tx, form, record, &links.inserted, prior, &mut scalars, None)
            .boxed()
            .await?;
    }
    let affected = std::iter::once(record)
        .chain(claimed.keys().copied())
        .collect::<Vec<_>>();
    parents.extend(super::parent_ids(tx, &affected).await?);
    parents.remove(&record);
    let staged = if pending.is_empty() {
        None
    } else {
        Some(
            super::claim::finish_order_snapshots(tx, form, ctx, scalars.clone(), pending, &claims.declarations)
                .boxed()
                .await?,
        )
    };
    let calculated = calculate_with_declarations(tx, form, Some(record), prior, scalars, &claims.declarations).await?;
    let values = apply_autonumber_values(
        tx,
        form,
        prior.or_else(|| staged.as_ref().map(|s| &s.values)),
        calculated,
    )
    .await?;
    let mut out = if let Some(previous) = prior {
        validate_update(&form.schema, ctx, values, previous, checked).await?
    } else {
        let values = validate_create(&form.schema, ctx, values, checked).await?;
        if let Some(staged) = staged {
            staged.check(&values)?;
        }
        NormalizedValues {
            values,
            unmet_required_fields: Vec::new(),
        }
    };
    if prior.is_some() {
        super::unique::enforce(tx, form, record, &out.values).await?;
    }
    let changes = Changes {
        declarations: claims.declarations,
        parents,
        claimed,
        changed: links.changed,
    };
    out.unmet_required_fields.extend(plan.validate_final(&out.values)?);
    Ok((out, changes))
}

#[derive(Default, Debug)]
pub struct Changes {
    declarations: super::ReverseDeclarations,
    changed: Vec<String>,
    parents: BTreeSet<Uuid>,
    claimed: BTreeMap<Uuid, (FormResponse, Vec<String>)>,
}

impl Changes {
    /// The caller has persisted the source. Recalculate from its committed-in-transaction values
    /// before emitting any of the relation events.
    pub async fn finish(
        self,
        tx: &DatabaseTransaction,
        form: &FormResponse,
        id: Uuid,
        actor: Option<Uuid>,
    ) -> Result<(), ApiError> {
        super::derived::refresh_with_declarations(tx, &self.parents, actor, &self.declarations).await?;
        for (member, (source, fields)) in self.claimed {
            emit(tx, &source, member, actor, &fields).await?;
        }
        emit(tx, form, id, actor, &self.changed).await
    }
}

#[derive(Default)]
pub(super) struct Links {
    pub changed: Vec<String>,
    pub inserted: BTreeSet<String>,
}

impl RelationPlan<'_> {
    pub(super) async fn sync(
        &self,
        tx: &DatabaseTransaction,
        form: &FormResponse,
        record: Uuid,
        actor: Option<Uuid>,
    ) -> Result<Links, ApiError> {
        sync(tx, form, record, &self.ops, actor).await
    }
}
/// Apply only explicit operations after scalar normalization, under the writer's form and record locks.
async fn sync(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record: Uuid,
    ops: &[(&str, &str, Delta)],
    actor: Option<Uuid>,
) -> Result<Links, ApiError> {
    let mut links = Links::default();
    for &(name, field_id, ref delta) in ops {
        let removed = tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "DELETE FROM form_record_links WHERE source_record_id=$1 AND field_id=$2 AND target_id=ANY($3)",
                [
                    record.into(),
                    field_id.into(),
                    delta.remove.iter().map(Uuid::to_string).collect::<Vec<_>>().into(),
                ],
            ))
            .await?
            .rows_affected();
        let insert = "INSERT INTO form_record_links(workspace_id,project_id,source_record_id,field_id,
                relation_key,target_type,relation_type,target_id,created_by)
            SELECT $1,$2,$3,$4,$5,'form_record','relation',id,$7 FROM unnest($6::text[]) AS ids(id) RETURNING target_id";
        let args = [
            form.workspace_id.into(),
            form.project_id.into(),
            record.into(),
            field_id.into(),
            name.into(),
            delta.add.iter().map(Uuid::to_string).collect::<Vec<_>>().into(),
            actor.into(),
        ];
        let added = tx
            .query_all(Statement::from_sql_and_values(DbBackend::Postgres, insert, args))
            .await?;
        if !added.is_empty() {
            links.inserted.insert(name.to_owned());
        }
        if !added.is_empty() || removed != 0 {
            links.changed.push(name.to_owned());
        }
    }
    Ok(links)
}

async fn check_reverse_input(db: &impl ConnectionTrait, form: &FormResponse, input: &Value) -> Result<(), ApiError> {
    let Some(input) = input.as_object() else { return Ok(()) };
    let declared: BTreeSet<_> = form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| f["key"].as_str())
        .collect();
    if input.keys().all(|key| declared.contains(key.as_str())) {
        return Ok(());
    }
    if super::reverses(db, form).await?.iter().any(|(_, field)| {
        field
            .pointer("/relation/reverse/key")
            .and_then(Value::as_str)
            .is_some_and(|key| input.contains_key(key))
    }) {
        return Err(Refusal::NotWritable.error());
    }
    Ok(())
}

/// Preview and commit use the same normalized conditions, target authorization and resulting cardinality.
pub async fn plan<'a>(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &'a FormResponse,
    prior: Option<(Uuid, &Value)>,
    input: &Value,
    scalars: &Value,
) -> Result<Result<RelationPlan<'a>, crate::forms::rules::FieldErrors>, ApiError> {
    check_reverse_input(db, form, input).await?;
    if fields(&form.schema).next().is_none() {
        return Ok(Ok(RelationPlan::default()));
    }
    let mut schema = form.schema.clone();
    if let Some(defs) = schema.get_mut("fields").and_then(Value::as_array_mut) {
        defs.retain(|f| {
            f.get("formula").is_none()
                && f["type"] != "autonumber"
                && !matches!(f["type"].as_str(), Some("lookup" | "computed" | "owner"))
        });
    }
    let normalized = crate::forms::values::normalize_record_values_with_existing(
        &schema,
        scalars.clone(),
        prior.map(|(_, values)| values),
    );
    match normalized {
        Ok(values) => plan_operations(db, reader, form, prior.map(|(id, _)| id), input, &values)
            .await
            .map(Ok),
        Err(errors) => Ok(Err(errors)),
    }
}

#[derive(Default)]
pub struct RelationPlan<'a> {
    ops: Vec<(&'a str, &'a str, Delta)>,
    pub(super) final_checks: FinalChecks,
}

#[derive(Default)]
pub(super) struct FinalChecks {
    checks: Vec<FinalCheck>,
    updating: bool,
}

struct FinalCheck {
    field: FormField,
    submitted: bool,
    empty: bool,
}

impl RelationPlan<'_> {
    pub fn validate_final(&self, normalized: &Value) -> Result<Vec<String>, ApiError> {
        self.final_checks.validate_final(normalized)
    }
}

impl FinalChecks {
    /// Return the visible required gaps the update left untouched.
    pub fn validate_final(&self, normalized: &Value) -> Result<Vec<String>, ApiError> {
        let mut gaps = Vec::new();
        let scalar = normalized.as_object().ok_or(ApiError::Internal)?;
        for check in &self.checks {
            let hidden = field_hidden_by_condition(&check.field, scalar, None);
            if check.submitted && (hidden || field_read_only_by_condition(&check.field, scalar, None)) {
                return Err(Refusal::NotWritable.error());
            }
            if !hidden && check.field.required && check.empty {
                if !self.updating || check.submitted {
                    return Err(Refusal::Cardinality.error());
                }
                gaps.push(check.field.key.clone());
            }
        }
        Ok(gaps)
    }
}

async fn plan_operations<'a>(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &'a FormResponse,
    record: Option<Uuid>,
    input: &Value,
    normalized: &Value,
) -> Result<RelationPlan<'a>, ApiError> {
    let mut ops = Vec::new();
    let mut checks = Vec::new();
    for field in fields(&form.schema) {
        let name = key(field, "key")?;
        let definition = parse_field_at(field).map_err(|e| ApiError::BadRequest(e.detail))?;
        let scalar = normalized.as_object().ok_or(ApiError::Internal)?;
        let hidden = field_hidden_by_condition(&definition, scalar, None);
        let op = input.get(name);
        if op.is_none() && !definition.required {
            continue;
        }
        if op.is_some()
            && (field["read_only"] == true || hidden || field_read_only_by_condition(&definition, scalar, None))
        {
            return Err(Refusal::NotWritable.error());
        }
        let field_id = key(field, "field_id")?;
        let many = field.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many");
        let current: BTreeSet<Uuid> = if let Some(record) = record {
            db.query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT target_id::uuid AS target FROM form_record_links WHERE source_record_id=$1 AND field_id=$2",
                [record.into(), field_id.into()],
            ))
            .await?
            .iter()
            .map(|r| r.try_get("", "target"))
            .collect::<Result<_, _>>()?
        } else {
            BTreeSet::new()
        };
        let Some(op) = op else {
            checks.push(FinalCheck {
                field: definition,
                submitted: false,
                empty: current.is_empty(),
            });
            continue;
        };
        let delta = Delta::parse(op, many, record.is_none(), &current)?;
        if !delta.check.is_empty() {
            let scope = relation_read_scope(db, reader, form, key(&field["relation"], "form_key")?)
                .await?
                .ok_or_else(|| Refusal::NotReadable.error())?;
            scope.authorize(db, &delta.check).await?;
        }
        let remaining = current
            .len()
            .checked_sub(delta.remove.len())
            .and_then(|n| n.checked_add(delta.add.len()))
            .ok_or(ApiError::Internal)?;
        if remaining > if many { 200 } else { 1 } {
            return Err(Refusal::Cardinality.error());
        }
        checks.push(FinalCheck {
            field: definition,
            submitted: true,
            empty: remaining == 0,
        });
        ops.push((name, field_id, delta));
    }
    Ok(RelationPlan {
        ops,
        final_checks: FinalChecks {
            checks,
            updating: record.is_some(),
        },
    })
}

pub(super) async fn store_derived(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    id: Uuid,
    values: &Value,
    actor: Option<Uuid>,
) -> Result<String, ApiError> {
    super::unique::enforce(tx, form, id, values).await?;
    let title = render_title(&form.title_template, id, values);
    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE form_records SET values=$2,title=$3,updated_by=$4,updated_at=GREATEST(clock_timestamp(),updated_at + interval '1 microsecond') WHERE id=$1",
        [id.into(),values.clone().into(),title.as_str().into(),actor.into()])).await?;
    refresh_record_projection(tx, form.project_id, form.id, id, &form.schema, values).await?;
    Ok(title)
}

pub async fn emit(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record: Uuid,
    actor: Option<Uuid>,
    changed: &[String],
) -> Result<(), ApiError> {
    for field in changed {
        insert_form_event_with_idempotency(
            tx,
            form,
            Some(record),
            "form.record.relation_changed",
            actor,
            json!({}),
            json!({"record_id":record,"field":field}),
            None,
        )
        .await?;
    }
    Ok(())
}

/// Retire field-owned links when their field or target changes.
pub async fn retire(tx: &DatabaseTransaction, old: &FormResponse, new: &Value) -> Result<(), ApiError> {
    if super::owner::definition(&old.schema).map(|f| (&f["key"], &f["field_id"]))
        != super::owner::definition(new).map(|f| (&f["key"], &f["field_id"]))
        && tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM form_records WHERE form_id=$1 AND (owner_principal IS NOT NULL OR values ? $2) LIMIT 1",
                [
                    old.id.into(),
                    super::owner::definition(new).and_then(|f| f["key"].as_str()).into(),
                ],
            ))
            .await?
            .is_some()
    {
        return Err(ApiError::conflict_coded(
            "owner_in_use",
            "stored records use this owner field",
            None,
        ));
    }
    let fresh_snapshots = super::lookup::definitions(new).filter(|field| {
        field.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot")
            && !super::lookup::definitions(&old.schema).any(|prior| {
                prior["key"] == field["key"]
                    && prior["field_id"] == field["field_id"]
                    && prior["lookup"] == field["lookup"]
            })
    });
    let keys = super::virtual_fields(new)
        .chain(fresh_snapshots)
        .filter_map(|f| f["key"].as_str())
        .collect::<Vec<_>>();
    if !keys.is_empty() {
        let keys = keys.into_iter().map(str::to_owned).collect::<Vec<_>>();
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_records SET values=values-$2::text[] WHERE form_id=$1 AND values ?| $2",
            [old.id.into(), keys.clone().into()],
        ))
        .await?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM form_record_field_index WHERE form_id=$1 AND field_key=ANY($2)",
            [old.id.into(), keys.into()],
        ))
        .await?;
    }
    for f in fields(&old.schema) {
        if fields(new).any(|n| {
            n["field_id"] == f["field_id"]
                && n.pointer("/relation/form_key") == f.pointer("/relation/form_key")
                && (n.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many"))
                    == (f.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many"))
        }) {
            continue;
        }
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "DELETE FROM form_record_links l USING form_records r WHERE r.form_id=$1 AND l.source_record_id=r.id AND l.field_id=$2",
            [old.id.into(),key(f,"field_id")?.into()])).await?;
    }
    if old.schema.get("unique") != new.get("unique") || old.schema.get("fields") != new.get("fields") {
        super::unique::check_existing(tx, old.id, new).await?;
    }
    Ok(())
}
