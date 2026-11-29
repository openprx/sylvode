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

pub async fn apply(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    id: Option<Uuid>,
    values: &mut Value,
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
        let stored = if let Some(id) = id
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
        let field = parse_field_at(def).map_err(|_| error("computed_configuration"))?;
        let ty = field_type(&field.field_type).ok_or(ApiError::Internal)?;
        let operand = if ty.cel_type().is_some() && !stored.is_null() {
            let normalized = ty
                .normalize(&field, &stored, None)
                .map_err(|_| error("computed_operand"))?;
            ty.cel_value(&field, &normalized).unwrap_or(Value::Null)
        } else {
            stored
                .get("decimal")
                .or_else(|| stored.get("value"))
                .unwrap_or(&stored)
                .clone()
        };
        record.insert(name.to_owned(), operand);
    }
    for def in defs.iter().filter(|f| f["type"] == "computed") {
        let name = key(def, "key")?;
        let cfg = &def["computed"];
        let program = sv_rules::compile(key(cfg, "cel")?, Env::Computed).map_err(|e| error(e.code))?;
        let result = program
            .eval_json(
                &Vars::new()
                    .with("record", Value::Object(record.clone()))
                    .with("now", json!(now)),
            )
            .map_err(|e| error(e.code))?;
        record.insert(name.to_owned(), result.clone());
        values
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(name.to_owned(), typed_result(key(cfg, "result")?, result)?);
    }
    Ok(())
}
