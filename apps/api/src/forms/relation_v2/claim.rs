//! A reverse claim consumes the writer's unclaimed rows under the project relation fence.
use super::{Reader, Refusal, derived, key, relation_read_scope, scope::ReadScope, write};
use crate::{
    error::ApiError,
    forms::{
        permissions::ensure_field_write_policy_allows_with_conn,
        rules::WriteContext,
        signature_objects::authorize_write,
        validation::{validate_update, write_context},
    },
    routes::form::{FormResponse, calculate_values_with_existing},
};
use sea_orm::DatabaseTransaction;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

struct Candidates {
    scope: ReadScope,
    relation: Value,
    ids: Vec<Uuid>,
}

#[derive(Default)]
pub struct Claims(Vec<Candidates>);

impl Claims {
    pub fn record_ids(&self) -> Vec<Uuid> {
        self.0.iter().flat_map(|c| c.ids.iter().copied()).collect()
    }
}

pub async fn discover(
    tx: &DatabaseTransaction,
    reader: &Reader<'_>,
    form: &FormResponse,
    new_id: Uuid,
) -> Result<Claims, ApiError> {
    let mut sets = Vec::new();
    for (source, rel) in super::reverses(tx, form).await? {
        let Some(cfg) = rel.pointer("/relation/claim") else {
            continue;
        };
        if cfg["form_key"] != source {
            return Err(Refusal::Configuration.error());
        }
        let scope = relation_read_scope(tx, reader, form, &source)
            .await?
            .ok_or_else(|| Refusal::NotReadable.error())?;
        let max = cfg["max"]
            .as_i64()
            .filter(|n| (1..=200).contains(n))
            .ok_or_else(|| Refusal::Configuration.error())?;
        let ids = scope.unclaimed(tx, reader, key(&rel, "field_id")?, new_id, max).await?;
        if i64::try_from(ids.len()).map_err(|_| ApiError::Internal)? > max {
            return Err(Refusal::WorkLimit.error());
        }
        sets.push(Candidates {
            scope,
            relation: rel,
            ids,
        });
    }
    Ok(Claims(sets))
}

pub(super) async fn apply(
    tx: &DatabaseTransaction,
    reader: &Reader<'_>,
    claims: Claims,
    ctx: &WriteContext,
    parent: Uuid,
) -> Result<BTreeMap<Uuid, (FormResponse, Vec<String>)>, ApiError> {
    let mut patches = BTreeMap::new();
    for set in claims.0 {
        let cfg = set
            .relation
            .pointer("/relation/claim")
            .ok_or_else(|| Refusal::Configuration.error())?;
        let program = derived::predicate(&cfg["match"])?;
        let name = key(&set.relation, "key")?;
        let mut count = 0u64;
        // R stabilizes membership. Read scalar values after acquiring the sorted D locks.
        let rows = set.scope.source_records(tx, set.ids, false).await?;
        for row in rows {
            if !set.scope.readable.contains(name) {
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
            let (_, _, _, patch) = patches.entry(row.id).or_insert_with(|| {
                (
                    set.scope.form.clone(),
                    set.scope.denied.clone(),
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
    for (id, (source, denied, row, patch)) in patches {
        let patch = Value::Object(patch);
        if let Some(role) = reader.role() {
            authorize_write(
                tx,
                &source,
                reader.user().ok_or(ApiError::Internal)?,
                role,
                ctx.caller.is_bot,
                "record.update",
                row.created_by,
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
        super::lookup::snapshots(tx, &source, id, &links.inserted, Some(&row.values), &mut values).await?;
        let values = calculate_values_with_existing(tx, &source, Some(id), Some(&row.values), values).await?;
        let context = write_context(&source, Some(id), ctx.caller.clone(), ctx.writer, denied);
        let values = validate_update(&source.schema, &context, values, &row.values, &BTreeSet::new())
            .await?
            .values;
        plan.validate_final(&values)?;
        derived::store(tx, &source, id, &values, actor).await?;
        events.insert(id, (source, links.changed));
    }
    Ok(events)
}
