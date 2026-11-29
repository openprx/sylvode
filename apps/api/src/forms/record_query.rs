// The optional helper keeps its focused internal call contract and avoids a wider API split.
#![allow(clippy::single_option_map)]

use serde_json::Value;

use crate::{
    error::ApiError,
    forms::{
        read_policy::QueryReadGuard,
        rules::ensure_queryable,
        schema::{FormField, normalize_key},
        types::{FieldType, Outlet, QueryKind, field_type},
    },
};

#[derive(Debug, Default)]
pub struct RecordQueryConfig {
    pub filter_expression: Option<RecordFilterExpressionConfig>,
    pub sort: Option<String>,
}

#[derive(Debug)]
pub struct RecordFilterConfig {
    field: String,
    op: String,
    value: Option<String>,
}

#[derive(Debug)]
struct RecordFilterGroupConfig {
    logic: RecordFilterLogic,
    filters: Vec<RecordFilterConfig>,
}

#[derive(Debug)]
pub enum RecordFilterExpressionConfig {
    Condition(RecordFilterConfig),
    Group {
        logic: RecordFilterLogic,
        children: Vec<Self>,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum RecordFilterLogic {
    All,
    Any,
}

pub fn query_filter_expression(
    filter_field: Option<&str>,
    filter_op: Option<String>,
    filter_value: Option<String>,
) -> Option<RecordFilterExpressionConfig> {
    filter_field.map(|field| {
        RecordFilterExpressionConfig::Condition(RecordFilterConfig {
            field: field.to_string(),
            op: filter_op.unwrap_or_else(|| "eq".to_string()),
            value: filter_value,
        })
    })
}

pub fn record_filter_expression_from_config(config: &Value) -> Option<RecordFilterExpressionConfig> {
    if let Some(value) = config.get("filter_expression") {
        let mut leaf_count = 0;
        if let Some(expression) = record_filter_expression_config_from_json(value, 0, &mut leaf_count) {
            return Some(expression);
        }
    }
    let groups = record_filter_groups_from_config(config);
    if !groups.is_empty() {
        return Some(record_filter_expression_from_groups(groups));
    }
    None
}

fn record_filter_groups_from_config(config: &Value) -> Vec<RecordFilterGroupConfig> {
    let groups = config.get("filter_groups").and_then(Value::as_array).map(|groups| {
        groups
            .iter()
            .take(5)
            .filter_map(Value::as_object)
            .filter_map(record_filter_group_config_from_json)
            .collect::<Vec<_>>()
    });
    if let Some(groups) = groups.filter(|groups| !groups.is_empty()) {
        return groups;
    }
    Vec::new()
}

fn record_filter_expression_from_groups(groups: Vec<RecordFilterGroupConfig>) -> RecordFilterExpressionConfig {
    let mut children = groups
        .into_iter()
        .map(|group| RecordFilterExpressionConfig::Group {
            logic: group.logic,
            children: group
                .filters
                .into_iter()
                .map(RecordFilterExpressionConfig::Condition)
                .collect(),
        })
        .collect::<Vec<_>>();
    if children.len() == 1
        && let Some(single) = children.pop()
    {
        return single;
    }
    RecordFilterExpressionConfig::Group {
        logic: RecordFilterLogic::All,
        children,
    }
}

fn record_filter_expression_config_from_json(
    value: &Value,
    depth: usize,
    leaf_count: &mut usize,
) -> Option<RecordFilterExpressionConfig> {
    if depth > 4 || *leaf_count >= 20 {
        return None;
    }
    let object = value.as_object()?;
    if record_filter_json_disabled(object) {
        return None;
    }
    if let Some(filter) = object.get("filter").and_then(Value::as_object) {
        let filter = record_filter_config_from_json(filter)?;
        *leaf_count += 1;
        return Some(RecordFilterExpressionConfig::Condition(filter));
    }
    if object.contains_key("field") {
        let filter = record_filter_config_from_json(object)?;
        *leaf_count += 1;
        return Some(RecordFilterExpressionConfig::Condition(filter));
    }
    let children = object
        .get("children")
        .or_else(|| object.get("expressions"))
        .and_then(Value::as_array)?;
    let children = children
        .iter()
        .take(10)
        .filter_map(|child| record_filter_expression_config_from_json(child, depth + 1, leaf_count))
        .collect::<Vec<_>>();
    if children.is_empty() {
        return None;
    }
    Some(RecordFilterExpressionConfig::Group {
        logic: record_filter_logic_from_value(object.get("logic")),
        children,
    })
}

fn record_filter_group_config_from_json(group: &serde_json::Map<String, Value>) -> Option<RecordFilterGroupConfig> {
    if record_filter_json_disabled(group) {
        return None;
    }
    let logic = record_filter_logic_from_value(group.get("logic"));
    let filters = group.get("filters").and_then(Value::as_array)?;
    let filters = filters
        .iter()
        .take(5)
        .filter_map(Value::as_object)
        .filter_map(record_filter_config_from_json)
        .collect::<Vec<_>>();
    if filters.is_empty() {
        return None;
    }
    Some(RecordFilterGroupConfig { logic, filters })
}

fn record_filter_json_disabled(filter: &serde_json::Map<String, Value>) -> bool {
    filter.get("disabled").and_then(Value::as_bool) == Some(true)
        || filter.get("enabled").and_then(Value::as_bool) == Some(false)
}

fn record_filter_logic_from_value(value: Option<&Value>) -> RecordFilterLogic {
    match value.and_then(Value::as_str).unwrap_or("all") {
        "any" | "or" => RecordFilterLogic::Any,
        _ => RecordFilterLogic::All,
    }
}

fn record_filter_config_from_json(filter: &serde_json::Map<String, Value>) -> Option<RecordFilterConfig> {
    if record_filter_json_disabled(filter) {
        return None;
    }
    let field = filter.get("field").and_then(Value::as_str).map(str::trim)?;
    if field.is_empty() {
        return None;
    }
    let op = match filter.get("operator").and_then(Value::as_str).unwrap_or("contains") {
        "equals" | "eq" => "eq",
        "not_equals" | "neq" => "neq",
        "not_empty" => "not_empty",
        "contains" => "contains",
        value => value,
    };
    let value = filter
        .get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if op != "not_empty" && value.is_none() {
        return None;
    }
    Some(RecordFilterConfig {
        field: field.to_string(),
        op: op.to_string(),
        value,
    })
}

pub fn indexed_value_kind(field_type_name: &str) -> Option<QueryKind> {
    field_type(field_type_name).and_then(FieldType::query_kind)
}

fn normalize_filter_op(raw: &str) -> Result<String, ApiError> {
    let op = raw.trim().to_ascii_lowercase();
    match op.as_str() {
        "eq" | "neq" | "not_equals" | "contains" | "gt" | "gte" | "lt" | "lte" | "not_empty" => {
            Ok(if op == "not_equals" { "neq".to_string() } else { op })
        }
        _ => Err(ApiError::BadRequest("unsupported filter_op".to_string())),
    }
}

type AuthFuture<'a> = std::pin::Pin<Box<dyn Future<Output = Result<uuid::Uuid, ApiError>> + Send + 'a>>;

pub(crate) fn relation_filter_authorizer<'a>(
    db: &'a impl sea_orm::ConnectionTrait,
    reader: super::relation_v2::Reader<'a>,
    form: &'a crate::routes::form::FormResponse,
) -> impl Fn(&FormField, String) -> AuthFuture<'a> + Sync + 'a {
    move |field, value| {
        let raw = super::relation_v2::fields(&form.schema)
            .find(|f| f.get("field_id").and_then(Value::as_str) == Some(field.field_id.as_str()));
        let reader = reader.clone();
        Box::pin(async move {
            let field = raw.ok_or_else(|| super::relation_v2::Refusal::NotFilterable.error())?;
            super::relation_v2::verify_filter(db, &reader, form, field, &value).await
        })
    }
}

/// Appends the filter expression as SQL. A condition on a field `guard` marks read-denied is
/// refused (`field_read_denied`): its match count would reveal the hidden value.
pub(crate) async fn append_record_filter_expression_sql<'a>(
    authorize: impl Fn(&FormField, String) -> AuthFuture<'a> + Sync,
    fields: &[FormField],
    guard: QueryReadGuard<'_>,
    filter_expression: Option<&RecordFilterExpressionConfig>,
    where_parts: &mut Vec<String>,
    values: &mut Vec<sea_orm::Value>,
    next_idx: &mut usize,
) -> Result<(), ApiError> {
    if let Some(expression) = filter_expression
        && let Some(condition) =
            record_filter_expression_sql(&authorize, fields, guard, expression, values, next_idx, &mut 0).await?
    {
        where_parts.push(condition);
    }
    Ok(())
}

async fn record_filter_expression_sql<'a>(
    authorize: &(impl Fn(&FormField, String) -> AuthFuture<'a> + Sync),
    fields: &[FormField],
    guard: QueryReadGuard<'_>,
    expression: &RecordFilterExpressionConfig,
    values: &mut Vec<sea_orm::Value>,
    next_idx: &mut usize,
    alias_idx: &mut usize,
) -> Result<Option<String>, ApiError> {
    match expression {
        RecordFilterExpressionConfig::Condition(filter) => {
            let field = find_schema_field(fields, &filter.field)?;
            guard.ensure_field_readable(&field.key)?;
            ensure_queryable(field, Outlet::Filter)?;
            let op = normalize_filter_op(&filter.op)?;
            let filter_value = filter
                .value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            if field.field_type == "relation" {
                if op != "eq" {
                    return Err(super::relation_v2::Refusal::NotFilterable.error());
                }
                let id = authorize(field, filter_value.unwrap_or_default()).await?;
                let idx = *next_idx;
                let target_idx = idx.checked_add(1).ok_or(ApiError::Internal)?;
                *next_idx = target_idx.checked_add(1).ok_or(ApiError::Internal)?;
                values.extend([field.field_id.clone().into(), id.to_string().into()]);
                return Ok(Some(format!(
                    "EXISTS (SELECT FROM form_record_links l WHERE l.project_id=form_records.project_id AND l.source_record_id=form_records.id AND l.field_id=${idx} AND l.target_id=${target_idx})"
                )));
            }
            if op != "not_empty" && filter_value.is_none() {
                return Err(ApiError::BadRequest(
                    "filter_value is required when filter_field is set".to_string(),
                ));
            }
            let kind = indexed_value_kind(&field.field_type)
                .ok_or_else(|| ApiError::BadRequest("filter_field is not queryable".to_string()))?;
            let alias = format!("filter_idx_{}", *alias_idx);
            *alias_idx = alias_idx.checked_add(1).ok_or(ApiError::Internal)?;
            let field_key_idx = *next_idx;
            values.push(field.key.clone().into());
            *next_idx = next_idx.checked_add(1).ok_or(ApiError::Internal)?;
            let value_idx = *next_idx;
            let condition = filter_condition_sql(kind, &op, &alias, value_idx)?;
            if let Some(filter_value) = filter_value {
                values.push(filter_value.into());
                *next_idx = next_idx.checked_add(1).ok_or(ApiError::Internal)?;
            }
            Ok(Some(format!(
                "EXISTS (SELECT 1 FROM form_record_field_index {alias} WHERE {alias}.record_id = form_records.id AND {alias}.form_id = form_records.form_id AND {alias}.field_key = ${field_key_idx} AND {condition})"
            )))
        }
        RecordFilterExpressionConfig::Group { logic, children } => {
            let mut child_conditions = Vec::new();
            for child in children {
                if let Some(condition) = Box::pin(record_filter_expression_sql(
                    authorize, fields, guard, child, values, next_idx, alias_idx,
                ))
                .await?
                {
                    child_conditions.push(condition);
                }
            }
            if child_conditions.is_empty() {
                return Ok(None);
            }
            let separator = match logic {
                RecordFilterLogic::All => " AND ",
                RecordFilterLogic::Any => " OR ",
            };
            Ok(Some(format!("({})", child_conditions.join(separator))))
        }
    }
}

fn filter_condition_sql(kind: QueryKind, op: &str, alias: &str, value_idx: usize) -> Result<String, ApiError> {
    match (kind, op) {
        (QueryKind::Text, "eq") => Ok(format!("{alias}.value_text = ${value_idx}")),
        (QueryKind::Text, "neq") => Ok(format!("{alias}.value_text <> ${value_idx}")),
        (QueryKind::Text, "contains") => Ok(format!("{alias}.value_text ILIKE '%' || ${value_idx} || '%'")),
        (QueryKind::Text, "not_empty") => Ok(format!("COALESCE({alias}.value_text, '') <> ''")),
        (QueryKind::Decimal, "eq") => Ok(format!("{alias}.value_decimal = ${value_idx}::numeric")),
        (QueryKind::Decimal, "neq") => Ok(format!("{alias}.value_decimal <> ${value_idx}::numeric")),
        (QueryKind::Decimal, "gt") => Ok(format!("{alias}.value_decimal > ${value_idx}::numeric")),
        (QueryKind::Decimal, "gte") => Ok(format!("{alias}.value_decimal >= ${value_idx}::numeric")),
        (QueryKind::Decimal, "lt") => Ok(format!("{alias}.value_decimal < ${value_idx}::numeric")),
        (QueryKind::Decimal, "lte") => Ok(format!("{alias}.value_decimal <= ${value_idx}::numeric")),
        (QueryKind::Decimal, "not_empty") => Ok(format!("{alias}.value_decimal IS NOT NULL")),
        (QueryKind::Bool, "eq") => Ok(format!("{alias}.value_bool = ${value_idx}::boolean")),
        (QueryKind::Bool, "neq") => Ok(format!("{alias}.value_bool <> ${value_idx}::boolean")),
        (QueryKind::Bool, "not_empty") => Ok(format!("{alias}.value_bool IS NOT NULL")),
        (QueryKind::Datetime, "eq") => Ok(format!("{alias}.value_datetime = ${value_idx}::timestamptz")),
        (QueryKind::Datetime, "neq") => Ok(format!("{alias}.value_datetime <> ${value_idx}::timestamptz")),
        (QueryKind::Datetime, "gt") => Ok(format!("{alias}.value_datetime > ${value_idx}::timestamptz")),
        (QueryKind::Datetime, "gte") => Ok(format!("{alias}.value_datetime >= ${value_idx}::timestamptz")),
        (QueryKind::Datetime, "lt") => Ok(format!("{alias}.value_datetime < ${value_idx}::timestamptz")),
        (QueryKind::Datetime, "lte") => Ok(format!("{alias}.value_datetime <= ${value_idx}::timestamptz")),
        (QueryKind::Datetime, "not_empty") => Ok(format!("{alias}.value_datetime IS NOT NULL")),
        _ => Err(ApiError::BadRequest(
            "filter_op is not supported for field type".to_string(),
        )),
    }
}

/// Builds the ORDER BY for `raw_sort`. Sorting by a read-denied field, or by a title whose template
/// renders one, is refused (`field_read_denied`): the order would reveal the hidden value.
pub fn record_sort_sql(
    raw_sort: Option<&str>,
    fields: &[FormField],
    guard: QueryReadGuard<'_>,
    key_idx: usize,
) -> Result<(Option<String>, String, Option<String>), ApiError> {
    let Some(raw_sort) = raw_sort.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok((None, "form_records.updated_at DESC".to_string(), None));
    };
    let mut parts = raw_sort.split(':');
    let raw_field = parts.next().unwrap_or_default().trim();
    let direction = parts.next().unwrap_or("asc").trim().to_ascii_lowercase();
    let direction = match direction.as_str() {
        "asc" => "ASC",
        "desc" => "DESC",
        _ => return Err(ApiError::BadRequest("unsupported sort direction".to_string())),
    };
    match raw_field {
        "title" => {
            guard.ensure_title_queryable()?;
            return Ok((None, format!("form_records.title {direction}"), None));
        }
        "created_at" => return Ok((None, format!("form_records.created_at {direction}"), None)),
        "updated_at" => return Ok((None, format!("form_records.updated_at {direction}"), None)),
        _ => {}
    }

    let field = find_schema_field(fields, raw_field)?;
    guard.ensure_field_readable(&field.key)?;
    ensure_queryable(field, Outlet::Sort)?;
    let kind = indexed_value_kind(&field.field_type)
        .ok_or_else(|| ApiError::BadRequest("sort field is not queryable".to_string()))?;
    let join = format!(
        "LEFT JOIN form_record_field_index sort_idx ON sort_idx.record_id = form_records.id AND sort_idx.form_id = form_records.form_id AND sort_idx.field_key = ${key_idx}"
    );
    let value_expr = match kind {
        QueryKind::Text => "LOWER(sort_idx.value_text)",
        QueryKind::Decimal => "sort_idx.value_decimal",
        QueryKind::Bool => "sort_idx.value_bool",
        QueryKind::Datetime => "sort_idx.value_datetime",
    };
    Ok((
        Some(join),
        format!("{value_expr} {direction} NULLS LAST, form_records.updated_at DESC"),
        Some(field.key.clone()),
    ))
}

fn find_schema_field<'a>(fields: &'a [FormField], raw_key: &str) -> Result<&'a FormField, ApiError> {
    let key = normalize_key(raw_key).map_err(ApiError::BadRequest)?;
    fields
        .iter()
        .find(|field| field.key == key)
        .ok_or_else(|| ApiError::BadRequest("field does not exist in form schema".to_string()))
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::{
        append_record_filter_expression_sql, indexed_value_kind, query_filter_expression,
        record_filter_expression_from_config, record_sort_sql,
    };
    use crate::forms::{read_policy::QueryReadGuard, schema::FormField};
    use serde_json::json;
    use std::collections::BTreeSet;

    fn open_guard(denied: &BTreeSet<String>) -> QueryReadGuard<'_> {
        QueryReadGuard {
            denied_read_fields: denied,
            title_excluded_fields: denied,
            title_template: "{name} {salary}",
        }
    }

    #[tokio::test]
    async fn filters_and_sorts_on_read_denied_fields_are_refused() {
        let fields = vec![
            test_field("name", "Name", "text"),
            test_field("salary", "Salary", "number"),
        ];
        let denied: BTreeSet<String> = std::iter::once("salary".to_string()).collect();
        let guard = open_guard(&denied);
        let expression = query_filter_expression(Some("salary"), Some("gt".to_string()), Some("100".to_string()));
        let mut where_parts = Vec::new();
        let mut values = Vec::new();
        let mut next_idx = 1;

        assert!(
            append_record_filter_expression_sql(
                |_, _| Box::pin(async { Err(crate::error::ApiError::Internal) }),
                &fields,
                guard,
                expression.as_ref(),
                &mut where_parts,
                &mut values,
                &mut next_idx,
            )
            .await
            .is_err()
        );
        assert!(where_parts.is_empty());
        assert!(record_sort_sql(Some("salary:asc"), &fields, guard, 2).is_err());
        assert!(record_sort_sql(Some("title:asc"), &fields, guard, 2).is_err());
        assert!(record_sort_sql(Some("name:asc"), &fields, guard, 2).is_ok());
    }

    #[tokio::test]
    async fn parses_nested_filter_expression_and_appends_sql() {
        let expression = record_filter_expression_from_config(&json!({
            "filter_expression": {
                "logic": "any",
                "children": [
                    {"field": "status", "operator": "equals", "value": "open"},
                    {"field": "quantity", "operator": "gt", "value": "2"},
                    {"field": "hidden", "operator": "equals", "value": "ignored", "disabled": true}
                ]
            }
        }));
        let fields = vec![
            test_field("status", "Status", "text"),
            test_field("quantity", "Quantity", "integer"),
            test_field("hidden", "Hidden", "text"),
        ];
        let mut where_parts = Vec::new();
        let mut values = Vec::new();
        let mut next_idx = 1;
        let no_denied = BTreeSet::new();

        append_record_filter_expression_sql(
            |_, _| Box::pin(async { Err(crate::error::ApiError::Internal) }),
            &fields,
            open_guard(&no_denied),
            expression.as_ref(),
            &mut where_parts,
            &mut values,
            &mut next_idx,
        )
        .await
        .unwrap();

        assert_eq!(where_parts.len(), 1);
        assert!(where_parts[0].contains(" OR "));
        assert!(where_parts[0].contains("filter_idx_0.value_text = $2"));
        assert!(where_parts[0].contains("filter_idx_1.value_decimal > $4::numeric"));
        assert_eq!(values.len(), 4);
        assert_eq!(next_idx, 5);
    }

    #[test]
    fn a_flat_filter_list_or_a_single_filter_is_not_a_view_filter() {
        for config in [
            json!({"filters": [{"field": "status", "operator": "equals", "value": "open"}]}),
            json!({"filter": {"field": "status", "operator": "equals", "value": "open"}}),
        ] {
            assert!(record_filter_expression_from_config(&config).is_none(), "{config}");
        }
    }

    #[tokio::test]
    async fn builds_sql_for_a_single_filter_group_without_panicking() {
        let expression = record_filter_expression_from_config(&json!({
            "filter_groups": [{
                "logic": "any",
                "filters": [{"field": "status", "operator": "equals", "value": "open"}]
            }]
        }));
        let fields = vec![test_field("status", "Status", "text")];
        let mut where_parts = Vec::new();
        let mut values = Vec::new();
        let mut next_idx = 1;
        let no_denied = BTreeSet::new();

        append_record_filter_expression_sql(
            |_, _| Box::pin(async { Err(crate::error::ApiError::Internal) }),
            &fields,
            open_guard(&no_denied),
            expression.as_ref(),
            &mut where_parts,
            &mut values,
            &mut next_idx,
        )
        .await
        .unwrap();

        assert_eq!(where_parts.len(), 1);
        assert!(where_parts[0].contains("filter_idx_0.value_text = $2"));
        assert_eq!(values.len(), 2);
    }

    #[tokio::test]
    async fn builds_query_filter_expression_from_request_params() {
        let expression = query_filter_expression(
            Some("status"),
            Some("not_equals".to_string()),
            Some("closed".to_string()),
        );
        let fields = vec![test_field("status", "Status", "single_select")];
        let mut where_parts = Vec::new();
        let mut values = Vec::new();
        let mut next_idx = 1;
        let no_denied = BTreeSet::new();

        append_record_filter_expression_sql(
            |_, _| Box::pin(async { Err(crate::error::ApiError::Internal) }),
            &fields,
            open_guard(&no_denied),
            expression.as_ref(),
            &mut where_parts,
            &mut values,
            &mut next_idx,
        )
        .await
        .unwrap();

        assert!(where_parts[0].contains("filter_idx_0.value_text <> $2"));
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn builds_indexed_field_sort_sql() {
        let fields = vec![test_field("quantity", "Quantity", "integer")];
        let no_denied = BTreeSet::new();
        let (join, order_by, field_key) =
            record_sort_sql(Some("quantity:desc"), &fields, open_guard(&no_denied), 7).unwrap();

        assert!(join.unwrap().contains("sort_idx.field_key = $7"));
        assert_eq!(
            order_by,
            "sort_idx.value_decimal DESC NULLS LAST, form_records.updated_at DESC"
        );
        assert_eq!(field_key.as_deref(), Some("quantity"));
    }

    #[test]
    fn detects_indexed_field_kinds() {
        assert!(indexed_value_kind("text").is_some());
        assert!(indexed_value_kind("integer").is_some());
        assert!(indexed_value_kind("boolean").is_some());
        assert!(indexed_value_kind("datetime").is_some());
        assert!(indexed_value_kind("attachment").is_none());
    }

    fn test_field(key: &str, label: &str, field_type: &str) -> FormField {
        FormField {
            field_id: format!("fld_{key}"),
            key: key.to_string(),
            label: label.to_string(),
            field_type: field_type.to_string(),
            required: false,
            options: Vec::new(),
            option_disabled: Vec::new(),
            option_archived: Vec::new(),
            conditional: None,
            amount: None,
            signature: None,
        }
    }
}
