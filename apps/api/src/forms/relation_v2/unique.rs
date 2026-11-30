//! All source writers and schema saves hold the project's exclusive relation fence
//! before F/D. The row comparison therefore sees every earlier commit.
use crate::forms::{permissions::ensure_field_write_policy_allows_with_conn, signature_objects::authorize_write};
use crate::{error::ApiError, forms::types::DefError, routes::form::FormResponse};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

struct Constraint<'a> {
    parts: Value,
    merge: Option<&'a str>,
}

fn constraints(schema: &Value) -> Result<Vec<Constraint<'_>>, DefError> {
    let Some(config) = schema.get("unique") else {
        return Ok(vec![]);
    };
    let bad = || DefError::invalid("/unique", "invalid unique constraint");
    let defs = schema["fields"].as_array().ok_or_else(bad)?;
    let rules = config.as_array().ok_or_else(bad)?;
    let find = |name: &str| defs.iter().find(|f| f["key"] == name).ok_or_else(bad);
    let mut result = Vec::new();
    for rule in rules {
        let keys = rule["fields"].as_array().filter(|a| !a.is_empty()).ok_or_else(bad)?;
        let mut seen = BTreeSet::new();
        let mut parts = Vec::new();
        for k in keys {
            let key = k.as_str().ok_or_else(bad)?;
            let def = find(key)?;
            if !seen.insert(key)
                || matches!(def["type"].as_str(), Some("child_table" | "secret"))
                || def.pointer("/lookup/mode").and_then(Value::as_str) == Some("live")
            {
                return Err(bad());
            }
            let part = if def["type"] == "relation" {
                super::lookup::single(schema, key).map_err(|_| bad())?;
                json!({"relation":def["field_id"]})
            } else {
                json!({"key":key,"type":def["type"]})
            };
            parts.push(part);
        }
        let action = rule["on_conflict"].as_str().ok_or_else(bad)?;
        let merge = if action == "refuse" {
            None
        } else {
            let key = action.strip_prefix("merge:").ok_or_else(bad)?;
            let def = find(key)?;
            if seen.contains(key)
                || !matches!(def["type"].as_str(), Some("integer" | "number" | "amount"))
                || def.get("formula").is_some()
                || def["read_only"] == true
            {
                return Err(bad());
            }
            Some(key)
        };
        result.push(Constraint {
            parts: Value::Array(parts),
            merge,
        });
    }
    Ok(result)
}

pub fn check_config(schema: &Value) -> Result<(), DefError> {
    constraints(schema).map(|_| ())
}

pub fn refused() -> ApiError {
    ApiError::conflict_coded("unique_conflict", "record violates a unique constraint", None)
}

pub async fn conflict<'a>(
    tx: &DatabaseTransaction,
    form: &'a FormResponse,
    id: Uuid,
    values: &Value,
) -> Result<Option<(Uuid, &'a str)>, ApiError> {
    let mut matched = None;
    for rule in constraints(&form.schema).map_err(|_| super::Refusal::Configuration.error())? {
        let row = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT r.id FROM form_records r WHERE r.form_id=$1 AND r.archived_at IS NULL AND r.id<>$2
             AND NOT EXISTS (SELECT FROM form_records current WHERE current.id=$2 AND current.archived_at IS NOT NULL)
             AND sv_form_unique_key(r.id,r.values,$3)=sv_form_unique_key($2,$4,$3) ORDER BY r.id LIMIT 1",
                [form.id.into(), id.into(), rule.parts.into(), values.clone().into()],
            ))
            .await?;
        if let Some(row) = row {
            let candidate = (row.try_get("", "id")?, rule.merge.ok_or_else(refused)?);
            if matched.is_some_and(|prev| prev != candidate) {
                return Err(refused());
            }
            matched = Some(candidate);
        }
    }
    Ok(matched)
}

pub async fn enforce(tx: &DatabaseTransaction, form: &FormResponse, id: Uuid, values: &Value) -> Result<(), ApiError> {
    if conflict(tx, form, id, values).await?.is_some() {
        return Err(refused());
    }
    Ok(())
}

pub(super) async fn check_existing(tx: &DatabaseTransaction, form: Uuid, schema: &Value) -> Result<(), ApiError> {
    for rule in constraints(schema).map_err(|_| super::Refusal::Configuration.error())? {
        if tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM form_records r WHERE form_id=$1 AND archived_at IS NULL
             GROUP BY sv_form_unique_key(r.id,r.values,$2) HAVING count(*)>1 LIMIT 1",
                [form.into(), rule.parts.into()],
            ))
            .await?
            .is_some()
        {
            return Err(refused());
        }
    }
    Ok(())
}

pub struct Merge<'a> {
    pub id: Uuid,
    pub inline_parent: Option<Uuid>,
    pub key: &'a str,
    pub incoming: &'a Value,
    pub source: &'a Value,
    pub receipt: Option<String>,
}

/// A duplicate create applies only the declared additive update. The caller rolled
/// back its tentative row, claim and link changes before planning these D locks.
pub async fn merge(
    tx: &DatabaseTransaction,
    state: &platform::app::AppState,
    form: &FormResponse,
    reader: &super::Reader<'_>,
    ctx: &mut crate::forms::rules::WriteContext,
    site: Option<&crate::site::BindingWrite<'_>>,
    attempt: Merge<'_>,
) -> Result<(crate::forms::native_create::NativeRecordCreation, super::PendingRefresh), ApiError> {
    let Merge {
        id,
        inline_parent,
        key,
        incoming,
        source,
        receipt,
    } = attempt;
    let scope = super::relation_read_scope(tx, reader, form, &form.key)
        .await?
        .ok_or_else(refused)?;
    let changed_rows = std::iter::once(id).chain(inline_parent).collect();
    let locks = super::write_rows_with_legacy(tx, form, reader, vec![], changed_rows, None).await?;
    crate::locks::lock_record_rows(tx, &locks).await?;
    let existing = scope
        .records(tx, "r.id=$9", vec![id.into()], "")
        .await?
        .pop()
        .ok_or_else(refused)?;
    if let Some(binding) = site {
        binding.check_locked_read(&existing.values)?;
    }
    let read_number = |values: &Value| {
        let v = values.get(key).ok_or_else(refused)?;
        if let Some(i) = v["value"].as_i64() {
            return Ok(rust_decimal::Decimal::from(i));
        }
        sv_rules::checked_decimal(v["decimal"].as_str().ok_or_else(refused)?)
            .map_err(|_| super::Refusal::DecimalOverflow.error())
    };
    let total = read_number(&existing.values)?
        .checked_add(read_number(incoming)?)
        .ok_or_else(|| super::Refusal::DecimalOverflow.error())?;
    let patch = json!({(key):total.to_string()});
    if let Some(site) = site {
        if matches!(reader, super::Reader::SiteVisitor { .. }) {
            site.check_submit_fields(&patch)?;
        } else {
            site.update_projection(tx, &patch).await?;
        }
    }
    if matches!(reader, super::Reader::SiteVisitor { .. }) {
        super::owner::require_action(tx, reader, form, &existing, "update").await?;
    } else {
        let user = reader.user().ok_or_else(refused)?;
        let role = reader.role().ok_or_else(refused)?;
        authorize_write(
            tx,
            form,
            user,
            role,
            ctx.caller.is_bot,
            "record.update",
            super::owner::user(&form.schema, &existing.values),
        )
        .await?;
        ensure_field_write_policy_allows_with_conn(tx, form.id, role, &patch).await?;
    }
    ctx.record_id = Some(id);
    ctx.writer = if site.is_some() {
        crate::forms::rules::external::Writer::Site
    } else {
        crate::forms::rules::external::Writer::Update
    };
    let (values, mut changes) = Box::pin(super::write(
        tx,
        reader,
        form,
        ctx,
        super::WriteMode::Update(&existing.values),
        &patch,
        patch.clone(),
        &BTreeSet::new(),
    ))
    .await?;
    let actor = ctx.caller.actor_id.filter(|_| !ctx.caller.is_bot);
    super::write::persist_system_update(tx, state, form, id, &values.values, actor).await?;
    changes.include_legacy_parents(tx, &[id]).await?;
    let rollups = changes.apply(tx, state, form, id, actor).await?;
    let payload = json!({"record_id":id,"values":values.values});
    crate::routes::form::insert_form_event_with_changes(
        tx,
        form,
        Some(id),
        "form.record.updated",
        actor,
        source.clone(),
        payload.clone(),
        receipt,
        Some(crate::routes::form::changed_field_keys(
            &existing.values,
            &values.values,
        )),
    )
    .await?;
    Ok((
        crate::forms::native_create::NativeRecordCreation {
            record_id: id,
            values: values.values,
            created_by: existing.created_by,
            event_payload: payload,
            was_created: false,
            was_merged: true,
        },
        rollups,
    ))
}
