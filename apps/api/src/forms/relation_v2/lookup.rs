//! A lookup follows field-owned links. A live read intersects the reader's policy at every hop.
use super::{Reader, Refusal, fields, key, relation_read_scope};
use crate::{error::ApiError, routes::form::FormResponse};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) fn definitions(schema: &Value) -> impl Iterator<Item = &Value> {
    schema["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["type"] == "lookup")
}

pub(super) fn single<'a>(schema: &'a Value, name: &str) -> Result<&'a Value, ApiError> {
    fields(schema)
        .find(|f| f["key"] == name && f.pointer("/relation/cardinality").and_then(Value::as_str) != Some("many"))
        .ok_or_else(|| Refusal::Configuration.error())
}

pub(super) fn trigger<'a>(schema: &'a Value, cfg: &'a Value) -> Result<&'a str, ApiError> {
    let via = key(cfg, "via")?;
    if cfg["snapshot_on"] != "link" {
        return Ok(via);
    }
    if let Some(name) = cfg.get("link_via") {
        return key(
            single(schema, name.as_str().ok_or_else(|| Refusal::Configuration.error())?)?,
            "key",
        );
    }
    let mut claims = fields(schema).filter(|f| f["relation"].get("claim").is_some());
    match (claims.next(), claims.next()) {
        (Some(f), None) => key(f, "key"),
        (Some(_), Some(_)) if single(schema, via)?["relation"].get("claim").is_none() => {
            Err(Refusal::Configuration.error())
        }
        _ => Ok(via),
    }
}

pub(super) async fn value(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    source: &FormResponse,
    record: Uuid,
    field: &Value,
    denied: &BTreeSet<String>,
) -> Result<Value, ApiError> {
    let mut form = source.clone();
    let mut id = record;
    let mut cfg = field["lookup"].clone();
    let mut seen = BTreeSet::new();
    loop {
        let via = key(&cfg, "via")?;
        if seen.is_empty() && denied.contains(via) {
            return Ok(Value::Null);
        }
        if !seen.insert((form.id, via.to_owned(), key(&cfg, "field")?.to_owned()))
            || seen.len() > crate::forms::reader_context::MAX_EXPLORED_FORMS
        {
            return Err(Refusal::Configuration.error());
        }
        let rel = single(&form.schema, via)?;
        let Some(scope) = relation_read_scope(db, reader, &form, key(&rel["relation"], "form_key")?).await? else {
            return Ok(Value::Null);
        };
        let target = key(&cfg, "field")?;
        if !scope.readable.contains(target) {
            return Ok(Value::Null);
        }
        let Some(def) = scope
            .form
            .schema
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|f| f["key"] == target)
        else {
            return Ok(Value::Null);
        };
        if def.get("mask").is_some() && !matches!(reader, Reader::System) {
            return Ok(Value::Null);
        }
        let linked = "EXISTS (SELECT FROM form_record_links l
            WHERE l.source_record_id=$9 AND l.field_id=$10 AND l.target_id=r.id::text)";
        let rows = scope
            .records(db, linked, vec![id.into(), key(rel, "field_id")?.into()], "LIMIT 1")
            .await?;
        let Some(row) = rows.first() else {
            return Ok(Value::Null);
        };
        if super::is_relation(def) {
            return super::projection::forward_value(db, reader, &scope.form, row.id, def).await;
        }
        if def["type"] != "lookup" || def.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot") {
            return Ok(row.values.get(target).cloned().unwrap_or(Value::Null));
        }
        cfg = def["lookup"].clone();
        if !scope.readable.contains(key(&cfg, "via")?) {
            return Ok(Value::Null);
        }
        form = scope.form;
        id = row.id;
    }
}

fn scalar(def: &Value) -> bool {
    use crate::forms::types::{StorageKind, field_type};
    def["type"].as_str().and_then(field_type).is_some_and(|ty| {
        ty.name() == "formula"
            || matches!(
                ty.storage(),
                StorageKind::Text | StorageKind::Number | StorageKind::Bool | StorageKind::Date | StorageKind::DateTime
            )
    })
}

fn snapshot_scalar(def: &Value, captured: Value) -> Result<Value, ApiError> {
    use crate::forms::{
        schema::parse_field_at,
        types::{StorageKind, field_type},
    };
    let field = parse_field_at(def).map_err(|_| Refusal::Configuration.error())?;
    let ty = field_type(&field.field_type).ok_or_else(|| Refusal::Configuration.error())?;
    if !captured.is_null() && ty.storage() == StorageKind::Number {
        return ty
            .normalize(&field, &captured, None)
            .map_err(|_| Refusal::DecimalInvalid.error());
    }
    if captured.is_object() || captured.is_array() {
        return Err(Refusal::Configuration.error());
    }
    Ok(captured)
}

pub(super) async fn snapshots(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    record: Uuid,
    inserted: &BTreeSet<String>,
    prior: Option<&Value>,
    values: &mut Value,
) -> Result<(), ApiError> {
    for field in definitions(&form.schema) {
        let cfg = &field["lookup"];
        let name = key(field, "key")?;
        if cfg["mode"] != "snapshot"
            || prior.is_some_and(|v| v.get(name).is_some())
            || (cfg["snapshot_on"] == "create" && prior.is_some())
            || !inserted.contains(trigger(&form.schema, cfg)?)
        {
            continue;
        }
        let types = lookup_definitions(db, form).await?;
        let def = types
            .get(name)
            .filter(|def| scalar(def))
            .ok_or_else(|| Refusal::Configuration.error())?;
        let captured = value(db, &Reader::System, form, record, field, &BTreeSet::new()).await?;
        let captured = snapshot_scalar(def, captured)?;
        values
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(name.to_owned(), captured);
    }
    Ok(())
}

pub async fn lookup_definitions<C: ConnectionTrait>(
    db: &C,
    form: &FormResponse,
) -> Result<BTreeMap<String, Value>, ApiError> {
    if definitions(&form.schema).next().is_none() {
        return Ok(BTreeMap::new());
    }
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "
        WITH RECURSIVE chain(origin, schema, field, depth) AS (
          SELECT field->>'key', $1::jsonb, field, 0
          FROM jsonb_array_elements($1::jsonb->'fields') field WHERE field->>'type'='lookup'
          UNION ALL
          SELECT c.origin, target.schema, resolved, c.depth+1 FROM chain c
          CROSS JOIN LATERAL jsonb_array_elements(c.schema->'fields') via
          JOIN project_forms target ON target.key=via->'relation'->>'form_key'
            AND target.project_id=$2 AND target.workspace_id=$3 AND target.archived_at IS NULL
          CROSS JOIN LATERAL jsonb_array_elements(target.schema->'fields') resolved
          WHERE c.field->>'type'='lookup' AND c.depth < $4 AND via->>'type'='relation'
            AND via->'relation'->>'cardinality' IS DISTINCT FROM 'many'
            AND via#>>'{relation,relation_type}' IS DISTINCT FROM 'parent_child' AND via->>'key'=c.field->'lookup'->>'via' AND resolved->>'key'=c.field->'lookup'->>'field'
        ) SELECT origin, field AS result FROM chain WHERE field->>'type' NOT IN ('lookup','secret')",
            [
                form.schema.clone().into(),
                form.project_id.into(),
                form.workspace_id.into(),
                i32::try_from(crate::forms::reader_context::MAX_EXPLORED_FORMS)
                    .map_err(|_| ApiError::Internal)?
                    .into(),
            ],
        ))
        .await?;
    let mut types = BTreeMap::new();
    for row in rows {
        let def = row.try_get("", "result")?;
        types.insert(row.try_get("", "origin")?, def);
    }
    Ok(types)
}
