use super::{Reader, fields, key, relation_read_scope, sort_order};
use crate::{error::ApiError, routes::form::FormResponse};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

type ByTarget = std::collections::BTreeMap<String, Vec<(String, Value)>>;

#[derive(Debug, Default)]
pub struct ReverseDeclarations(tokio::sync::OnceCell<ByTarget>);

impl ReverseDeclarations {
    pub(crate) async fn for_form<'a>(
        &'a self,
        db: &impl ConnectionTrait,
        form: &FormResponse,
    ) -> Result<&'a [(String, Value)], ApiError> {
        let by_target = self.0.get_or_try_init(|| load_declarations(db, form, None)).await?;
        Ok(by_target.get(&form.key).map_or(&[], Vec::as_slice))
    }
}

async fn load_declarations(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    target: Option<&str>,
) -> Result<ByTarget, ApiError> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT f.key, d AS field, d#>>'{relation,form_key}' AS target FROM project_forms f
                 CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d
                 WHERE f.workspace_id=$1 AND f.project_id=$2 AND f.archived_at IS NULL AND d->>'type'='relation'
                 AND ($3::text IS NULL OR d#>>'{relation,form_key}'=$3)
                 AND d#>>'{relation,relation_type}' IS DISTINCT FROM 'parent_child' AND d->'relation' ? 'reverse'
                 ORDER BY f.id,d->>'field_id'",
            [form.workspace_id.into(), form.project_id.into(), target.into()],
        ))
        .await?;
    let mut map = ByTarget::new();
    for row in rows {
        map.entry(row.try_get("", "target")?)
            .or_default()
            .push((row.try_get("", "key")?, row.try_get("", "field")?));
    }
    Ok(map)
}

pub async fn reverses(db: &impl ConnectionTrait, form: &FormResponse) -> Result<Vec<(String, Value)>, ApiError> {
    Ok(load_declarations(db, form, Some(&form.key))
        .await?
        .remove(&form.key)
        .unwrap_or_default())
}

#[derive(Default, serde::Deserialize)]
pub struct ReversePage {
    #[serde(default)]
    pub reverse_offset: u32,
}

pub(super) async fn forward_value(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &FormResponse,
    record: Uuid,
    field: &Value,
) -> Result<Value, ApiError> {
    let mut items = Vec::new();
    if let Some(scope) = relation_read_scope(db, reader, form, key(&field["relation"], "form_key")?).await? {
        let predicate = "EXISTS (SELECT FROM form_record_links l WHERE l.source_record_id=$9
                AND l.field_id=$10 AND l.target_id=r.id::text)";
        let rows = scope
            .records(
                db,
                predicate,
                vec![record.into(), key(field, "field_id")?.into()],
                "ORDER BY r.id LIMIT 200",
            )
            .await?;
        items.extend(rows.iter().map(|r| json!({"id":r.id,"title":scope.title(r)})));
    }
    Ok(
        if field.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many") {
            Value::Array(items)
        } else {
            items.pop().unwrap_or(Value::Null)
        },
    )
}

pub async fn present(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &FormResponse,
    record: Uuid,
    values: &mut Value,
    denied: &BTreeSet<String>,
    reverse: &[(String, Value)],
) -> Result<(), ApiError> {
    present_page(db, reader, form, record, values, denied, reverse, 0).await
}

pub async fn present_page(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &FormResponse,
    record: Uuid,
    values: &mut Value,
    denied: &BTreeSet<String>,
    reverse: &[(String, Value)],
    reverse_offset: u32,
) -> Result<(), ApiError> {
    let Some(map) = values.as_object_mut() else {
        return Ok(());
    };
    map.retain(|k, _| {
        form.schema
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|f| f["key"] == k.as_str())
    });
    for f in fields(&form.schema) {
        let name = key(f, "key")?;
        if denied.contains(name) {
            map.remove(name);
            continue;
        }
        map.insert(name.into(), forward_value(db, reader, form, record, f).await?);
    }
    for field in super::lookup::definitions(&form.schema)
        .filter(|f| f.pointer("/lookup/mode").and_then(Value::as_str) == Some("live"))
    {
        let name = key(field, "key")?;
        map.remove(name);
        if !denied.contains(name) {
            map.insert(
                name.to_owned(),
                super::lookup::value(db, reader, form, record, field, denied).await?,
            );
        }
    }
    for (source, f) in reverse {
        let Some(decl) = f.pointer("/relation/reverse") else {
            continue;
        };
        let name = key(decl, "key")?;
        if denied.contains(name) || map.contains_key(name) {
            continue;
        }
        let Some(scope) = relation_read_scope(db, reader, form, source).await? else {
            continue;
        };
        if !scope.readable.contains(key(f, "key")?) {
            continue;
        }
        let mut params = vec![record.to_string().into(), key(f, "field_id")?.into()];
        let order = match decl.get("sort").and_then(sort_order) {
            Some((field, desc)) => {
                let dir = if desc { "DESC" } else { "ASC" };
                match field {
                    "created_at" | "updated_at" => format!("ORDER BY r.{field} {dir},r.id"),
                    k if scope.readable.contains(k) => {
                        params.push(k.into());
                        let data_type = scope
                            .form
                            .schema
                            .get("fields")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .find(|f| f["key"] == k)
                            .and_then(|f| f["type"].as_str());
                        let value = match data_type {
                            Some("integer") => "(r.values->$11::text->'value')",
                            Some("number" | "amount") => {
                                "CASE WHEN pg_input_is_valid(r.values->$11::text->>'decimal','numeric') THEN (r.values->$11::text->>'decimal')::numeric END"
                            }
                            _ => "(r.values->>$11::text)",
                        };
                        format!("ORDER BY {value} {dir} NULLS LAST,r.id")
                    }
                    _ => "ORDER BY r.id".into(),
                }
            }
            None => "ORDER BY r.id".into(),
        };
        let predicate = "EXISTS (SELECT FROM form_record_links l WHERE l.project_id=f.project_id
            AND l.target_id=$9 AND l.field_id=$10 AND l.source_record_id=r.id)";
        let order = format!("{order} LIMIT 201 OFFSET {reverse_offset}");
        let mut rows = scope.records(db, predicate, params, &order).await?;
        let next_reverse_offset = if rows.len() > 200 {
            rows.truncate(200);
            Some(reverse_offset.checked_add(200).ok_or(ApiError::Internal)?)
        } else {
            None
        };
        let display = key(decl, "display")?;
        let items = rows
            .iter()
            .map(|row| {
                let mut item = json!({"id":row.id,"title":scope.title(row)});
                if display == "table" || display == "timeline" {
                    let mut details = serde_json::Map::new();
                    for key in &scope.readable {
                        if display == "timeline"
                            && !["time_field", "title_field", "body_field"]
                                .iter()
                                .any(|part| decl[part] == key.as_str())
                        {
                            continue;
                        }
                        if let Some(value) = row.values.get(key)
                            && !fields(&scope.form.schema).any(|f| f["key"] == key.as_str())
                        {
                            details.insert(key.clone(), value.clone());
                        }
                    }
                    if let Some(object) = item.as_object_mut() {
                        object.insert("values".into(), Value::Object(details));
                    }
                }
                item
            })
            .collect::<Vec<_>>();
        map.insert(
            name.into(),
            json!({"type":"reverse","display":display,"label":decl["label"],"items":items,"next_reverse_offset":next_reverse_offset}),
        );
    }
    Ok(())
}
