//! Job artifacts keep scalar snapshots. Resolve link-backed cells when the reader requests them.
use super::{ApiError, AppState, BTreeSet, ExportRecordsResponse, FormResponse, HashMap, Uuid, Value};
use crate::forms::{event_redaction::historical_relation_keys, relation_v2};

async fn projected(
    state: &AppState,
    form: &FormResponse,
    reader: &relation_v2::Reader<'_>,
    ids: Vec<Uuid>,
    reverse: &[(String, Value)],
) -> Result<HashMap<Uuid, Value>, ApiError> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let Some(scope) = relation_v2::relation_read_scope(&state.db, reader, form, &form.key).await? else {
        return Ok(out);
    };
    for row in scope.records(&state.db, "r.id=ANY($9)", vec![ids.into()], "").await? {
        let mut values = row.values;
        if let Some(map) = values.as_object_mut() {
            map.retain(|key, _| scope.readable.contains(key));
        }
        relation_v2::present(&state.db, reader, form, row.id, &mut values, &scope.denied, reverse).await?;
        out.insert(row.id, values);
    }
    Ok(out)
}

pub(super) fn remove_keys(rows: Option<&mut Value>, map: &str, historical: &BTreeSet<String>) {
    if let Some(rows) = rows.and_then(Value::as_array_mut) {
        for row in rows {
            if let Some(values) = row.get_mut(map).and_then(Value::as_object_mut) {
                values.retain(|k, _| !historical.contains(k));
            }
        }
    }
}

pub(super) async fn import_result(
    state: &AppState,
    form: &FormResponse,
    reader: &relation_v2::Reader<'_>,
    input: &mut Value,
    result: Option<&mut Value>,
) -> Result<(), ApiError> {
    let historical = historical_relation_keys(&state.db, form).await?;
    remove_keys(input.get_mut("rows"), "values", &historical);
    let Some(result) = result else { return Ok(()) };
    remove_keys(result.get_mut("rows"), "normalized_values", &historical);
    remove_keys(result.get_mut("records"), "values", &historical);
    let Some(rows) = result.get_mut("records").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let ids = rows
        .iter()
        .filter_map(|r| r.get("id")?.as_str()?.parse().ok())
        .collect();
    let reverse = relation_v2::reverses(&state.db, form).await?;
    if historical.is_empty() && reverse.is_empty() {
        return Ok(());
    }
    let virtuals: BTreeSet<_> = reverse
        .iter()
        .filter_map(|(_, f)| f.pointer("/relation/reverse/key")?.as_str())
        .collect();
    let mut live = projected(state, form, reader, ids, &reverse).await?;
    for row in rows {
        if let Some(id) = row
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<Uuid>().ok())
            && let Some(Value::Object(fields)) = live.remove(&id)
            && let Some(values) = row.get_mut("values").and_then(Value::as_object_mut)
        {
            values.extend(
                fields
                    .into_iter()
                    .filter(|(key, _)| historical.contains(key) || virtuals.contains(key.as_str())),
            );
        }
    }
    Ok(())
}

pub(super) async fn export(
    state: &AppState,
    form: &FormResponse,
    reader: &relation_v2::Reader<'_>,
    result: &mut ExportRecordsResponse,
) -> Result<(), ApiError> {
    let historical = historical_relation_keys(&state.db, form).await?;
    let keys: Vec<_> = result
        .columns
        .iter()
        .filter(|col| historical.contains(&col.key))
        .map(|c| c.key.as_str())
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    let ids = result.rows.iter().map(|row| row.record_id).collect();
    let live = projected(state, form, reader, ids, &[]).await?;
    for row in &mut result.rows {
        for &key in &keys {
            let value = live
                .get(&row.record_id)
                .and_then(|v| v.get(key))
                .map(super::export_display_value)
                .unwrap_or_default();
            row.values.insert(key.into(), value);
        }
    }
    if result.csv.is_some() {
        let fields = super::parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
        for column in &mut result.columns {
            column.numeric = fields
                .iter()
                .find(|f| f.key == column.key)
                .and_then(|f| super::field_type(&f.field_type))
                .is_some_and(crate::forms::types::FieldType::numeric);
        }
        result.csv = Some(super::build_records_csv(&result.columns, &result.rows));
    }
    Ok(())
}
