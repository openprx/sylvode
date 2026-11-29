//! Job artifacts keep scalar snapshots. Resolve link-backed cells when the reader requests them.
use super::{ApiError, AppState, BTreeSet, ExportRecordsResponse, FormResponse, HashMap, Uuid, Value};
use crate::forms::{event_redaction::historical_relation_keys, relation_v2};

async fn projected(
    state: &AppState,
    form: &FormResponse,
    reader: &relation_v2::Reader<'_>,
    ids: Vec<Uuid>,
    reverse: Option<&[(String, Value)]>,
    include_archived: bool,
) -> Result<HashMap<Uuid, (String, Value)>, ApiError> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let Some(scope) = relation_v2::relation_read_scope(&state.db, reader, form, &form.key).await? else {
        return Ok(out);
    };
    for row in scope.source_records(&state.db, ids, include_archived).await? {
        let title = scope.title(&row).unwrap_or_default();
        let mut values = row.values;
        if let Some(map) = values.as_object_mut() {
            map.retain(|key, _| scope.readable.contains(key));
        }
        if let Some(reverse) = reverse {
            relation_v2::present(&state.db, reader, form, row.id, &mut values, &scope.denied, reverse).await?;
        }
        out.insert(row.id, (title, values));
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
    if !historical.is_empty()
        && let Some(rows) = result.get_mut("rows").and_then(Value::as_array_mut)
    {
        for row in rows {
            if let Some(title) = row.get_mut("title") {
                *title = Value::Null;
            }
        }
    }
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
    let mut live = projected(state, form, reader, ids, Some(&reverse), false).await?;
    for row in rows {
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<Uuid>().ok());
        let projected = id.and_then(|id| live.remove(&id));
        if !historical.is_empty()
            && let Some(title) = row.get_mut("title")
        {
            *title = projected
                .as_ref()
                .map_or(Value::Null, |(title, _)| Value::String(title.clone()));
        }
        if let Some((_, Value::Object(fields))) = projected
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
    can_include_archived: bool,
    stored: bool,
    locale: &str,
) -> Result<(), ApiError> {
    let historical = historical_relation_keys(&state.db, form).await?;
    if historical.is_empty() {
        return Ok(());
    }
    let fields = super::parse_fields(&form.schema).map_err(ApiError::BadRequest)?;
    let field_types: HashMap<_, _> = fields.iter().map(|f| (f.key.as_str(), f.field_type.as_str())).collect();
    let keys: Vec<_> = result
        .columns
        .iter()
        .filter(|col| historical.contains(&col.key))
        .map(|col| (col.key.as_str(), field_types.get(col.key.as_str()).copied()))
        .collect();
    let ids = result.rows.iter().map(|row| row.record_id).collect();
    let link_columns = relation_v2::virtual_fields(&form.schema).any(|f| {
        f.get("key")
            .and_then(Value::as_str)
            .is_some_and(|k| keys.iter().any(|(key, _)| *key == k))
    });
    let include_archived = result.export_policy.include_archived && can_include_archived;
    let live = projected(
        state,
        form,
        reader,
        ids,
        link_columns.then_some([].as_slice()),
        include_archived,
    )
    .await?;
    for row in &mut result.rows {
        // A fresh title comes from cleaned storage; only a stored job snapshot is blanked when unreadable.
        if let Some((title, _)) = live.get(&row.record_id) {
            row.title.clone_from(title);
        } else if stored {
            row.title.clear();
        }
        for &(key, field_type) in &keys {
            let value = live
                .get(&row.record_id)
                .and_then(|(_, v)| v.get(key))
                .zip(field_type)
                .map(|(value, ty)| super::export_field_text(ty, value, locale))
                .unwrap_or_default();
            row.values.insert(key.into(), value);
        }
    }
    if result.csv.is_some() {
        for column in &mut result.columns {
            column.numeric = field_types
                .get(column.key.as_str())
                .and_then(|ty| super::field_type(ty))
                .is_some_and(crate::forms::types::FieldType::numeric);
        }
        result.csv = Some(super::build_records_csv_localized(
            &result.columns,
            &result.rows,
            super::export_title_header(locale),
        ));
    }
    Ok(())
}
