use super::{Reader, fields, key, members::Delta, refused, relation_read_scope};
use crate::{
    error::ApiError,
    forms::{
        schema::parse_field_at,
        values::{field_hidden_by_condition, field_read_only_by_condition},
    },
    routes::form::{FormResponse, insert_form_event_with_idempotency},
};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The source is locked (or private on create). Normalize scalar inputs, apply authorized link
/// operations, then calculate derived values and validate the resulting record in the same transaction.
pub async fn write<'a>(
    tx: &DatabaseTransaction,
    reader: &Reader<'_>,
    form: &'a FormResponse,
    ctx: &crate::forms::rules::WriteContext,
    prior: Option<&Value>,
    input: &Value,
    scalars: Value,
    checked: &BTreeSet<String>,
) -> Result<(crate::forms::values::NormalizedValues, Vec<&'a str>), ApiError> {
    use crate::forms::{
        validation::{validate_create, validate_update},
        values::{NormalizedValues, normalize_record_values_with_existing},
    };
    use crate::routes::form::{apply_autonumber_values, calculate_values_with_existing};
    let actor = ctx.caller.actor_id.filter(|_| !ctx.caller.is_bot);
    let record = ctx.record_id.ok_or(ApiError::Internal)?;
    check_reverse_input(tx, form, input).await?;
    let mut conditional = Vec::new();
    let changes = if fields(&form.schema).next().is_some() {
        let mut schema = form.schema.clone();
        if let Some(defs) = schema.get_mut("fields").and_then(Value::as_array_mut) {
            defs.retain(|f| f.get("formula").is_none() && f["type"] != "autonumber");
        }
        let normalized = normalize_record_values_with_existing(&schema, scalars.clone(), prior)
            .map_err(crate::forms::rules::FieldErrors::into_api_error)?;
        let ops = plan(tx, reader, form, prior.map(|_| record), input, &normalized).await?;
        for (name, _, _) in &ops {
            if let Some(raw) = fields(&form.schema).find(|f| f["key"] == *name && f.get("conditional").is_some()) {
                conditional.push(parse_field_at(raw).map_err(|e| ApiError::BadRequest(e.detail))?);
            }
        }
        sync(tx, form, record, ops, actor).await?
    } else {
        Vec::new()
    };
    let calculated = calculate_values_with_existing(tx, form, prior.map(|_| record), prior, scalars).await?;
    let values = apply_autonumber_values(tx, form, prior, calculated).await?;
    let out = if let Some(previous) = prior {
        validate_update(&form.schema, ctx, values, previous, checked).await?
    } else {
        NormalizedValues {
            values: validate_create(&form.schema, ctx, values, checked).await?,
            unmet_required_fields: Vec::new(),
        }
    };
    // A scalar rule can transform a condition source. A relation forbidden by its final value
    // rolls the entire edit back, including operations that were idempotent.
    let scalar = out.values.as_object().ok_or(ApiError::Internal)?;
    for field in &conditional {
        if field_hidden_by_condition(field, scalar, None) || field_read_only_by_condition(field, scalar, None) {
            return Err(refused("relation_not_writable"));
        }
    }
    Ok((out, changes))
}

/// Apply only explicit operations after scalar normalization, under the writer's form and record locks.
async fn sync<'a>(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record: Uuid,
    ops: Vec<(&'a str, &'a str, Delta)>,
    actor: Option<Uuid>,
) -> Result<Vec<&'a str>, ApiError> {
    let mut changed = Vec::new();
    for (name, field_id, delta) in ops {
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
            SELECT $1,$2,$3,$4,$5,'form_record','relation',id,$7 FROM unnest($6::text[]) AS ids(id)";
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
            .execute(Statement::from_sql_and_values(DbBackend::Postgres, insert, args))
            .await?
            .rows_affected();
        if added + removed > 0 {
            changed.push(name);
        }
    }
    Ok(changed)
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
        return Err(refused("relation_not_writable"));
    }
    Ok(())
}

/// Preview and commit use the same normalized conditions, target authorization and resulting cardinality.
pub async fn plan<'a>(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &'a FormResponse,
    record: Option<Uuid>,
    input: &Value,
    normalized: &Value,
) -> Result<Vec<(&'a str, &'a str, Delta)>, ApiError> {
    let mut ops = Vec::new();
    for field in fields(&form.schema) {
        let name = key(field, "key")?;
        let definition = parse_field_at(field).map_err(|e| ApiError::BadRequest(e.detail))?;
        let scalar = normalized.as_object().ok_or(ApiError::Internal)?;
        let hidden = field_hidden_by_condition(&definition, scalar, None);
        let Some(op) = input.get(name) else {
            if record.is_none() && !hidden && definition.required {
                return Err(refused("relation_cardinality"));
            }
            continue;
        };
        if hidden || field_read_only_by_condition(&definition, scalar, None) {
            return Err(refused("relation_not_writable"));
        }
        let field_id = key(field, "field_id")?;
        let many = field.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many");
        let current: BTreeSet<Uuid> = db
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT target_id::uuid AS target FROM form_record_links WHERE source_record_id=$1 AND field_id=$2",
                [record.into(), field_id.into()],
            ))
            .await?
            .iter()
            .map(|r| r.try_get("", "target"))
            .collect::<Result<_, _>>()?;
        let delta = Delta::parse(op, many, record.is_none(), &current)?;
        if !delta.check.is_empty() {
            let scope = relation_read_scope(db, reader, form, key(&field["relation"], "form_key")?)
                .await?
                .ok_or_else(|| refused("relation_not_readable"))?;
            scope.authorize(db, &delta.check).await?;
        }
        let remaining = current.len() - delta.remove.len() + delta.add.len();
        if remaining > if many { 200 } else { 1 } || (remaining == 0 && definition.required) {
            return Err(refused("relation_cardinality"));
        }
        ops.push((name, field_id, delta));
    }
    Ok(ops)
}

pub async fn emit(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record: Uuid,
    actor: Option<Uuid>,
    changed: &[&str],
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
    let keys = fields(new).filter_map(|f| f["key"].as_str()).collect::<Vec<_>>();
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
    Ok(())
}
