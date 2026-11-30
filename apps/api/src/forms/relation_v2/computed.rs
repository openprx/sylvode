//! Derived CEL fields run after lookups and rollups, including on parent recalculation.
use std::collections::BTreeSet;

use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{Map, Value, json};
use sv_rules::{Env, Vars};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::{Reader, key};
use crate::{
    error::ApiError,
    forms::{
        schema::parse_field_at,
        types::{DefError, field_type},
    },
    routes::form::FormResponse,
};

fn error(code: &'static str) -> ApiError {
    ApiError::Coded {
        status: 422,
        code,
        message: code.replace('_', " "),
        details: None,
    }
}

pub(super) fn check_field(field: &Value) -> Result<(), DefError> {
    if field["type"] != "computed" {
        return Ok(());
    }
    let cfg = &field["computed"];
    if !matches!(
        cfg["result"].as_str(),
        Some("int" | "decimal" | "string" | "bool" | "timestamp")
    ) {
        return Err(DefError::invalid("/computed/result", "unknown computed result type"));
    }
    if ["default", "formula", "conditional"]
        .iter()
        .any(|key| field.get(*key).is_some())
    {
        return Err(DefError::invalid(
            "/computed",
            "computed fields are always server-derived",
        ));
    }
    sv_rules::compile(cfg["cel"].as_str().unwrap_or_default(), Env::Computed)
        .map(|_| ())
        .map_err(|e| DefError::new("/computed/cel", e.code, "invalid computed expression"))
}

fn typed_result(kind: &str, value: Value) -> Result<Value, ApiError> {
    let mismatch = || error("computed_result_type");
    match kind {
        "bool" if value.is_boolean() => Ok(value),
        "int" if value.is_i64() => Ok(value),
        "string" if value.is_string() => Ok(value),
        "decimal" => {
            sv_rules::checked_decimal(value.as_str().ok_or_else(mismatch)?).map_err(error)?;
            Ok(value)
        }
        "timestamp" => {
            let time =
                OffsetDateTime::from_unix_timestamp(value.as_i64().ok_or_else(mismatch)?).map_err(|_| mismatch())?;
            Ok(Value::String(time.format(&Rfc3339).map_err(|_| mismatch())?))
        }
        _ => Err(mismatch()),
    }
}

pub(super) fn operand(def: &Value, stored: &Value) -> Result<Value, ApiError> {
    let field = parse_field_at(def).map_err(|_| error("computed_configuration"))?;
    let ty = field_type(&field.field_type).ok_or(ApiError::Internal)?;
    Ok(if ty.cel_type().is_some() && !stored.is_null() {
        ty.cel_value(&field, stored).unwrap_or(Value::Null)
    } else {
        stored
            .get("decimal")
            .or_else(|| stored.get("value"))
            .unwrap_or(stored)
            .clone()
    })
}

fn evaluate(cfg: &Value, record: &Map<String, Value>, now: i64) -> Result<Value, ApiError> {
    let program = sv_rules::compile(key(cfg, "cel")?, Env::Computed).map_err(|e| error(e.code))?;
    program
        .eval_json(
            &Vars::new()
                .with("record", Value::Object(record.clone()))
                .with("now", json!(now)),
        )
        .map_err(|e| error(e.code))
}

/// Verify stored cross-record CEL results using only the values this caller can actually see.
/// A null scoped link or lookup cannot distinguish a missing target from a hidden one.
pub fn verify_site_outputs(
    schema: &Value,
    fields: &[crate::site::projection::SiteField],
    keys: &[String],
    values: &mut Value,
) -> Result<(), ApiError> {
    if !fields.iter().any(|f| f.verify_computed && keys.contains(&f.key)) {
        return Ok(());
    }
    let map = values.as_object_mut().ok_or(ApiError::Internal)?;
    let defs = schema["fields"].as_array().ok_or(ApiError::Internal)?;
    let mut visible = Map::new();
    let now = crate::forms::rules::WriteContext::now_seconds();
    for def in defs.iter().filter(|f| f["type"] != "computed") {
        let name = key(def, "key")?;
        if !keys.iter().any(|k| k == name) || fields.iter().any(|f| f.key == name && f.masked) {
            continue;
        }
        let stored = map.get(name).unwrap_or(&Value::Null);
        let scoped = super::is_relation(def) || def.pointer("/lookup/mode").and_then(Value::as_str) == Some("live");
        if scoped && (stored.is_null() || stored.get("title").is_some_and(Value::is_null)) {
            continue;
        }
        visible.insert(name.to_owned(), operand(def, stored)?);
    }
    for def in defs.iter().filter(|f| f["type"] == "computed") {
        let name = key(def, "key")?;
        let Some(field) = fields.iter().find(|f| f.key == name && keys.contains(&f.key)) else {
            continue;
        };
        let cfg = &def["computed"];
        let Some(stored) = map.get(name) else { continue };
        if field.verify_computed {
            let result = field
                .inputs
                .as_ref()
                .filter(|deps| deps.iter().all(|k| visible.contains_key(k)))
                .and_then(|_| evaluate(cfg, &visible, now).ok());
            if let Some(result) = result
                && typed_result(key(cfg, "result")?, result.clone()).ok().as_ref() == Some(stored)
            {
                if !field.masked {
                    visible.insert(name.to_owned(), result);
                }
            } else {
                map.remove(name);
            }
        } else if !field.masked {
            let raw = if cfg["result"] == "timestamp" {
                stored
                    .as_str()
                    .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok())
                    .map(|t| json!(t.unix_timestamp()))
            } else {
                Some(stored.clone())
            };
            if let Some(raw) = raw {
                visible.insert(name.to_owned(), raw);
            }
        }
    }
    Ok(())
}

pub async fn apply(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    id: Option<Uuid>,
    values: &mut Value,
    proposed: Option<&Map<String, Value>>,
) -> Result<(), ApiError> {
    let defs = form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !defs.iter().any(|f| f["type"] == "computed") {
        return Ok(());
    }
    // One clock for the whole transaction, including a preliminary order snapshot and its final check.
    let now: i64 = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT floor(extract(epoch FROM transaction_timestamp()))::bigint AS seconds",
        ))
        .await?
        .ok_or(ApiError::Internal)?
        .try_get("", "seconds")?;
    let mut record = Map::new();
    for def in defs.iter().filter(|f| f["type"] != "computed" && f["type"] != "secret") {
        let name = key(def, "key")?;
        let stored = if let Some(value) = proposed.and_then(|links| links.get(name)) {
            value.clone()
        } else if let Some(id) = id
            && def.pointer("/lookup/mode").and_then(Value::as_str) == Some("live")
        {
            super::lookup::value(db, &Reader::System, form, id, def, &BTreeSet::new()).await?
        } else if let Some(id) = id
            && super::is_relation(def)
        {
            super::projection::forward_value(db, &Reader::System, form, id, def).await?
        } else {
            values[name].clone()
        };
        let operand = operand(def, &stored)?;
        record.insert(name.to_owned(), operand);
    }
    for def in defs.iter().filter(|f| f["type"] == "computed") {
        let name = key(def, "key")?;
        let cfg = &def["computed"];
        let result = evaluate(cfg, &record, now)?;
        record.insert(name.to_owned(), result.clone());
        values
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(name.to_owned(), typed_result(key(cfg, "result")?, result)?);
    }
    Ok(())
}

pub(super) fn changed<'a>(old: &'a Value, new: &'a Value) -> impl Iterator<Item = &'a Value> {
    new["fields"].as_array().into_iter().flatten().filter(|field| {
        field["type"] == "computed"
            && !old["fields"].as_array().into_iter().flatten().any(|prior| {
                prior["type"] == "computed"
                    && prior["key"] == field["key"]
                    && prior["field_id"] == field["field_id"]
                    && prior["computed"] == field["computed"]
            })
    })
}

/// Rebuild stored outputs before the new schema is visible, including archived rows.
/// Check composite keys against the finished set so two rows can exchange keys.
pub async fn finish_schema_change(
    tx: &sea_orm::DatabaseTransaction,
    form: &FormResponse,
    old_schema: &Value,
) -> Result<(), ApiError> {
    for field in super::transitions::fields(&form.schema).filter(|f| f.get("transitions").is_some()) {
        if super::transitions::fields(old_schema).any(|old| {
            old["key"] == field["key"]
                && old["transitions"] == field["transitions"]
                && old["options"] == field["options"]
        }) {
            continue;
        }
        let name = key(field, "key")?;
        if tx.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT 1 FROM form_records WHERE form_id=$1 AND NOT COALESCE($3::jsonb @> jsonb_build_array(values->$2::text), false) LIMIT 1",
            [form.id.into(), name.into(), field["options"].clone().into()])).await?.is_some() {
            return Err(ApiError::conflict_coded("state_backfill_required",
                format!("Set {name} to a declared state on every record, including archived records, before enabling these transitions"), None));
        }
    }
    let added_payment = super::transitions::fields(&form.schema).any(|f| {
        f["type"] == "payment"
            && !super::transitions::fields(old_schema)
                .any(|old| old["type"] == "payment" && old["key"] == f["key"] && old["field_id"] == f["field_id"])
    });
    if added_payment || changed(old_schema, &form.schema).next().is_some() {
        let declarations = super::ReverseDeclarations::default();
        let mut after: Option<Uuid> = None;
        loop {
            let rows = tx
                .query_all(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT id, values FROM form_records WHERE form_id=$1 AND ($2::uuid IS NULL OR id>$2)
                 ORDER BY id LIMIT 128",
                    [form.id.into(), after.into()],
                ))
                .await?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                let id = row.try_get("", "id")?;
                let old: Value = row.try_get("", "values")?;
                let values = super::recalculate_values(tx, form, id, &old, &declarations).await?;
                let title = crate::routes::form::render_title(&form.title_template, id, &values);
                super::write::store_projection(tx, form, id, &values, &title, None).await?;
                tx.execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "UPDATE form_records SET schema_version=$2,
                     updated_at=GREATEST(clock_timestamp(),updated_at + interval '1 microsecond') WHERE id=$1",
                    [id.into(), form.schema_version.into()],
                ))
                .await?;
                after = Some(id);
            }
        }
    }
    if old_schema.get("unique") != form.schema.get("unique") || old_schema.get("fields") != form.schema.get("fields") {
        super::unique::check_existing(tx, form.id, &form.schema).await?;
    }
    Ok(())
}
