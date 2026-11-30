//! A reverse claim consumes the writer's unclaimed rows under the project relation fence.
use super::{Reader, Refusal, derived, key, relation_read_scope, scope::ReadScope, write};
use crate::{
    error::ApiError,
    extensions::rules::PreparedRules,
    forms::{
        permissions::ensure_field_write_policy_allows_with_conn,
        rules::WriteContext,
        signature_objects::authorize_write,
        validation::{validate_update, write_context},
    },
    routes::form::{FormResponse, calculate_with_declarations},
};
use sea_orm::DatabaseTransaction;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

struct LineGrant {
    binding: String,
    fields: Vec<String>,
    terms: Value,
}

struct Candidates {
    scope: ReadScope,
    relation: Value,
    ids: Vec<Uuid>,
    writable: Option<Vec<LineGrant>>,
}

#[derive(Default)]
pub struct Claims {
    sets: Vec<Candidates>,
    pub(super) declarations: super::ReverseDeclarations,
}

impl Claims {
    pub(super) fn candidates(&self) -> impl Iterator<Item = (&FormResponse, &Value, &[Uuid])> {
        self.sets.iter().map(|s| (&s.scope.form, &s.relation, s.ids.as_slice()))
    }
}

pub async fn discover(
    tx: &DatabaseTransaction,
    reader: &Reader<'_>,
    form: &FormResponse,
    new_id: Uuid,
    bindings: &[crate::site::store::BindingRow],
) -> Result<Claims, ApiError> {
    let mut sets = Vec::new();
    let declarations = super::ReverseDeclarations::default();
    for (source, rel) in declarations.for_form(tx, form).await? {
        let Some(cfg) = rel.pointer("/relation/claim") else {
            continue;
        };
        if cfg["form_key"] != source.as_str() {
            return Err(Refusal::Configuration.error());
        }
        let scope = relation_read_scope(tx, reader, form, source)
            .await?
            .ok_or_else(|| Refusal::NotReadable.error())?;
        // A stored schema that predates the owner rule refuses loudly instead of claiming nothing.
        if super::owner::definition(&scope.form.schema).is_none() {
            return Err(Refusal::Configuration.error());
        }
        let max = cfg["max"]
            .as_i64()
            .filter(|n| (1..=200).contains(n))
            .ok_or_else(|| Refusal::Configuration.error())?;
        let ids = scope.unclaimed(tx, reader, key(rel, "field_id")?, new_id, max).await?;
        if i64::try_from(ids.len()).map_err(|_| ApiError::Internal)? > max {
            return Err(Refusal::WorkLimit.error());
        }
        let writable = match reader {
            Reader::SiteVisitor { site, .. } | Reader::SiteOperator { site, .. } => {
                use crate::site::{
                    projection::{Projection, site_fields},
                    site_write_fields,
                };
                let fields = site_fields(&scope.form.schema)?;
                // The same write list as a direct site update, including the operator's role exclusions.
                let operator = matches!(reader, Reader::SiteOperator { .. })
                    .then(|| reader.role().ok_or(ApiError::Internal))
                    .transpose()?;
                let mut grants = Vec::new();
                for b in bindings
                    .iter()
                    .filter(|b| b.form_id == scope.form.id && b.site_id == *site)
                {
                    let projection = Projection::stored(&b.projection);
                    if let Some(list) = site_write_fields(tx, &projection, &scope.form, &fields, operator).await? {
                        let terms = match reader {
                            Reader::SiteVisitor { visitor, .. } => projection
                                .visitor
                                .read
                                .as_ref()
                                .and_then(|r| r.visitor_terms(&fields, &scope.form.schema, *visitor)),
                            Reader::SiteOperator { .. } => projection
                                .operator
                                .read
                                .as_ref()
                                .filter(|r| r.scope == "all")
                                .map(|_| json!({})),
                            _ => None,
                        };
                        if let Some(terms) = terms {
                            grants.push(LineGrant {
                                binding: b.binding_key.clone(),
                                fields: list,
                                terms,
                            });
                        }
                    }
                }
                Some(grants)
            }
            _ => None,
        };
        sets.push(Candidates {
            writable,
            scope,
            relation: rel.clone(),
            ids,
        });
    }
    Ok(Claims { sets, declarations })
}

pub(super) struct PendingLine {
    id: Uuid,
    form: FormResponse,
    prior: Value,
    values: Value,
    captures: Vec<super::lookup::OrderCapture>,
    checks: write::FinalChecks,
    ctx: WriteContext,
    actor: Option<Uuid>,
}

impl PendingLine {
    pub(super) fn observed_fields(&self) -> impl Iterator<Item = &str> {
        self.captures.iter().map(|c| c.source.as_str())
    }
    /// The line's values with the captures filled from `order` (left empty without one), under
    /// the line form's own rule set.
    async fn computed(
        &self,
        tx: &DatabaseTransaction,
        order: Option<&Value>,
        declarations: &super::ReverseDeclarations,
    ) -> Result<Value, ApiError> {
        let mut values = self.values.clone();
        if let Some(order) = order {
            for capture in &self.captures {
                capture.fill(order, &mut values)?;
            }
        }
        let values =
            calculate_with_declarations(tx, &self.form, Some(self.id), Some(&self.prior), values, declarations).await?;
        let validated = PreparedRules::scope_form(
            self.form.id,
            validate_update(tx, &self.form, &self.ctx, values, &self.prior, &BTreeSet::new()),
        )
        .await?;
        Ok(validated.values)
    }

    /// Persist the inputs that do not depend on the new order (other snapshots and the formulas
    /// over them), so the order's preliminary calculation reads them. Only fields derived from a
    /// captured order field can still change in `finish`; the order check refuses a true cycle.
    async fn persist_independent(
        &self,
        tx: &DatabaseTransaction,
        declarations: &super::ReverseDeclarations,
    ) -> Result<(), ApiError> {
        let values = self.computed(tx, None, declarations).await?;
        write::store_derived(tx, &self.form, self.id, &values, self.actor, None)
            .await
            .map(|_| ())
    }

    pub(super) async fn finish(
        self,
        tx: &DatabaseTransaction,
        order: Option<&Value>,
        declarations: &super::ReverseDeclarations,
    ) -> Result<(), ApiError> {
        let values = self.computed(tx, order, declarations).await?;
        self.checks.validate_final(&values)?;
        write::store_derived(tx, &self.form, self.id, &values, self.actor, None)
            .await
            .map(|_| ())
    }
}

pub(super) struct CapturedOrder {
    pub(super) values: Value,
    fields: BTreeSet<String>,
}

impl CapturedOrder {
    pub(super) fn check(&self, final_values: &Value) -> Result<(), ApiError> {
        if self.fields.iter().any(|k| self.values.get(k) != final_values.get(k)) {
            // A captured field depends on the lines whose snapshots it supplies.
            return Err(Refusal::Configuration.error());
        }
        Ok(())
    }
}

/// Resolve only after all claim links exist. Ordinary order scalars do not need a
/// preliminary rollup. The caller validates the completed order and checks every capture.
pub(super) async fn finish_order_snapshots(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    ctx: &WriteContext,
    scalars: Value,
    lines: Vec<PendingLine>,
    declarations: &super::ReverseDeclarations,
) -> Result<CapturedOrder, ApiError> {
    use crate::{forms::validation::validate_recalculated, routes::form::apply_autonumber_values};
    let fields: BTreeSet<String> = lines
        .iter()
        .flat_map(PendingLine::observed_fields)
        .map(str::to_owned)
        .collect();
    let computed = form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|f| {
            f.get("type").and_then(Value::as_str) == Some("computed")
                || f.get("formula").is_some()
                    && f.get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|key| fields.contains(key))
        });
    let input = if computed {
        calculate_with_declarations(tx, form, ctx.record_id, None, scalars, declarations).await?
    } else {
        scalars
    };
    let input = apply_autonumber_values(tx, form, None, input).await?;
    let values = validate_recalculated(tx, form, ctx, input, &json!({})).await?.values;
    for line in lines {
        line.finish(tx, Some(&values), declarations).await?;
    }
    Ok(CapturedOrder { values, fields })
}

pub(super) async fn apply(
    tx: &DatabaseTransaction,
    reader: &Reader<'_>,
    claims: &Claims,
    ctx: &WriteContext,
    parent: Uuid,
    pending: &mut Vec<PendingLine>,
) -> Result<BTreeMap<Uuid, (FormResponse, Vec<String>)>, ApiError> {
    let mut patches = BTreeMap::new();
    for set in &claims.sets {
        let cfg = set
            .relation
            .pointer("/relation/claim")
            .ok_or_else(|| Refusal::Configuration.error())?;
        let program = derived::predicate(&cfg["match"])?;
        let name = key(&set.relation, "key")?;
        let mut count = 0u64;
        // R stabilizes membership. Read scalar values after acquiring the sorted D locks.
        let rows = set.scope.source_records(tx, set.ids.clone(), false).await?;
        for row in rows {
            if set.writable.is_none() && !set.scope.readable.contains(name) {
                return Err(Refusal::NotWritable.error());
            }
            let mut visible = row.values.clone();
            super::present(
                tx,
                reader,
                &set.scope.form,
                row.id,
                &mut visible,
                &set.scope.denied,
                &[],
            )
            .await?;
            if !derived::matches(&program, &set.scope.form.schema, &visible, Some(&set.scope.readable))? {
                continue;
            }
            let (_, _, _, _, patch) = patches.entry(row.id).or_insert_with(|| {
                (
                    set.scope.form.clone(),
                    set.scope.denied.clone(),
                    set.writable.as_deref(),
                    row,
                    serde_json::Map::new(),
                )
            });
            patch.insert(name.to_owned(), json!(parent));
            count = count.checked_add(1).ok_or(ApiError::Internal)?;
        }
        if count < cfg["min"].as_u64().ok_or_else(|| Refusal::Configuration.error())? {
            return Err(Refusal::ClaimEmpty.error());
        }
    }
    let mut events = BTreeMap::new();
    for (id, (source, denied, writable, row, patch)) in patches {
        if let Some(grants) = writable {
            let origin = row.source.get("binding").and_then(Value::as_str);
            if !grants.iter().any(|grant| {
                origin.is_none_or(|k| grant.binding == k)
                    && patch.keys().all(|k| grant.fields.contains(k))
                    && crate::site::projection::matches_terms(&row.values, &grant.terms)
            }) {
                return Err(Refusal::NotWritable.error());
            }
        }
        let patch = Value::Object(patch);
        if matches!(reader, Reader::SiteVisitor { .. }) {
            super::owner::require_action(tx, reader, &source, &row, "update").await?;
        }
        if let Some(role) = reader.role() {
            authorize_write(
                tx,
                &source,
                reader.user().ok_or(ApiError::Internal)?,
                role,
                ctx.caller.is_bot,
                "record.update",
                super::owner::user(&source.schema, &row.values),
            )
            .await?;
            ensure_field_write_policy_allows_with_conn(tx, source.id, role, &patch).await?;
        }
        let plan = write::plan(tx, reader, &source, Some((id, &row.values)), &patch, &row.values).await??;
        let actor = ctx
            .caller
            .actor_id
            .filter(|_| !ctx.caller.is_bot && !matches!(reader, Reader::SiteVisitor { .. }));
        let links = plan.sync(tx, &source, id, actor).await?;
        if links.inserted.len() != patch.as_object().ok_or(ApiError::Internal)?.len() {
            return Err(Refusal::NotWritable.error());
        }
        let mut values = json!({});
        let captures = super::lookup::snapshots(
            tx,
            &source,
            id,
            &links.inserted,
            Some(&row.values),
            &mut values,
            Some(parent),
        )
        .await?;
        let checks = plan.final_checks;
        let line = PendingLine {
            id,
            ctx: write_context(&source, Some(id), ctx.caller.clone(), ctx.writer, denied),
            form: source.clone(),
            prior: row.values,
            values,
            captures,
            checks,
            actor,
        };
        if line.captures.is_empty() {
            line.finish(tx, None, &claims.declarations).await?;
        } else {
            line.persist_independent(tx, &claims.declarations).await?;
            pending.push(line);
        }
        events.insert(id, (source, links.changed));
    }
    Ok(events)
}
