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
    Ok(resolve(db, reader, source, Some(record), field, denied)
        .await?
        .unwrap_or(Value::Null))
}

/// Without a row, follow the same allowed fields to resolve publishable schema metadata.
async fn resolve(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    source: &FormResponse,
    record: Option<Uuid>,
    field: &Value,
    denied: &BTreeSet<String>,
) -> Result<Option<Value>, ApiError> {
    match follow(db, reader, source, record, field, denied, None, None).await? {
        Some(Found::Value(v)) => Ok(Some(v)),
        None => Ok(None),
        Some(Found::OrderField(_)) => Err(ApiError::Internal),
    }
}

enum Found {
    Value(Value),
    OrderField(String),
}

async fn follow(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    source: &FormResponse,
    record: Option<Uuid>,
    field: &Value,
    denied: &BTreeSet<String>,
    pending_order: Option<Uuid>,
    mut proposed_target: Option<Uuid>,
) -> Result<Option<Found>, ApiError> {
    let mut form = source.clone();
    let mut record = record;
    let mut cfg = field["lookup"].clone();
    let mut seen = BTreeSet::new();
    loop {
        let via = key(&cfg, "via")?;
        if seen.is_empty() && denied.contains(via) {
            return Ok(None);
        }
        if !seen.insert((form.id, via.to_owned(), key(&cfg, "field")?.to_owned()))
            || seen.len() > crate::forms::reader_context::MAX_EXPLORED_FORMS
        {
            return Err(Refusal::Configuration.error());
        }
        let rel = single(&form.schema, via)?;
        let Some(scope) = relation_read_scope(db, reader, &form, key(&rel["relation"], "form_key")?).await? else {
            return Ok(None);
        };
        let target = key(&cfg, "field")?;
        if !scope.readable.contains(target) {
            return Ok(None);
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
            return Ok(None);
        };
        if def.get("mask").is_some() && !matches!(reader, Reader::System) {
            return Ok(None);
        }
        if record.is_some() || proposed_target.is_some() {
            let rows = if let Some(id) = proposed_target.take() {
                scope.records(db, "r.id=$9", vec![id.into()], "").await?
            } else {
                let linked = "EXISTS (SELECT FROM form_record_links l
                    WHERE l.source_record_id=$9 AND l.field_id=$10 AND l.target_id=r.id::text)";
                scope
                    .records(db, linked, vec![record.into(), key(rel, "field_id")?.into()], "LIMIT 1")
                    .await?
            };
            let Some(row) = rows.first() else { return Ok(None) };
            if super::is_relation(def) {
                return super::projection::forward_value(db, reader, &scope.form, row.id, def)
                    .await
                    .map(|v| Some(Found::Value(v)));
            }
            if def.get("type").and_then(Value::as_str) != Some("lookup")
                || def.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot")
            {
                return Ok(if Some(row.id) == pending_order {
                    Some(Found::OrderField(target.to_owned()))
                } else {
                    row.values.get(target).cloned().map(Found::Value)
                });
            }
            record = Some(row.id);
        } else if def.get("type").and_then(Value::as_str) != Some("lookup") {
            return Ok(Some(Found::Value(def.clone())));
        } else if def.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot") {
            // Values stop at this readable stored snapshot, so its type does too: the snapshot's
            // metadata belongs to its own source field, as for a snapshot read directly.
            return Ok(lookup_definitions(db, &scope.form)
                .await?
                .remove(target)
                .map(Found::Value));
        }
        cfg = def["lookup"].clone();
        if !scope.readable.contains(key(&cfg, "via")?) {
            return Ok(None);
        }
        form = scope.form;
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

pub(super) struct OrderCapture {
    pub(super) source: String,
    destination: String,
    definition: Value,
}

impl OrderCapture {
    pub(super) fn fill(&self, order: &Value, line: &mut Value) -> Result<(), ApiError> {
        let value = order.get(&self.source).cloned().unwrap_or(Value::Null);
        line.as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(self.destination.clone(), snapshot_scalar(&self.definition, value)?);
        Ok(())
    }
}

pub(super) async fn snapshots(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    record: Uuid,
    inserted: &BTreeSet<String>,
    prior: Option<&Value>,
    values: &mut Value,
    pending_order: Option<Uuid>,
) -> Result<Vec<OrderCapture>, ApiError> {
    let mut pending = Vec::new();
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
        let captured = match follow(
            db,
            &Reader::System,
            form,
            Some(record),
            field,
            &BTreeSet::new(),
            pending_order,
            None,
        )
        .await?
        {
            Some(Found::OrderField(source)) => {
                pending.push(OrderCapture {
                    source,
                    destination: name.to_owned(),
                    definition: def.clone(),
                });
                continue;
            }
            Some(Found::Value(v)) => v,
            None => Value::Null,
        };
        let captured = snapshot_scalar(def, captured)?;
        values
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(name.to_owned(), captured);
    }
    Ok(pending)
}

/// Snapshot metadata belongs to the stored source field. Live metadata follows the reader.
pub async fn reader_definitions(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &FormResponse,
    denied: &BTreeSet<String>,
) -> Result<BTreeMap<String, Value>, ApiError> {
    let mut result = BTreeMap::new();
    let mut snapshots =
        if definitions(&form.schema).any(|f| f.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot")) {
            lookup_definitions(db, form).await?
        } else {
            BTreeMap::new()
        };
    for field in definitions(&form.schema) {
        let name = key(field, "key")?;
        if denied.contains(name) {
            continue;
        }
        let definition = if field.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot") {
            snapshots.remove(name)
        } else {
            resolve(db, reader, form, None, field, denied).await?
        };
        if let Some(definition) = definition {
            result.insert(name.to_owned(), definition);
        }
    }
    Ok(result)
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

pub(super) async fn proposed_value(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    field: &Value,
    target: Option<Uuid>,
) -> Result<Value, ApiError> {
    let Some(target) = target else { return Ok(Value::Null) };
    let value = match follow(
        db,
        &Reader::System,
        form,
        None,
        field,
        &BTreeSet::new(),
        None,
        Some(target),
    )
    .await?
    {
        Some(Found::Value(value)) => value,
        None => Value::Null,
        Some(Found::OrderField(_)) => return Err(ApiError::Internal),
    };
    if field.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot") {
        let types = lookup_definitions(db, form).await?;
        snapshot_scalar(
            types
                .get(key(field, "key")?)
                .ok_or_else(|| Refusal::Configuration.error())?,
            value,
        )
    } else {
        Ok(value)
    }
}

pub(super) async fn stored_snapshot(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    id: Uuid,
    field: &Value,
) -> Result<Value, ApiError> {
    let captured = value(db, &Reader::System, form, id, field, &BTreeSet::new()).await?;
    let types = lookup_definitions(db, form).await?;
    snapshot_scalar(
        types
            .get(key(field, "key")?)
            .ok_or_else(|| Refusal::Configuration.error())?,
        captured,
    )
}
