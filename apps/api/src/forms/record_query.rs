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

/// How a list or export applies the working filter relative to a saved view.
pub enum WorkingFilter {
    /// No `filter` parameter: the saved view's filter stands.
    Saved,
    /// The working view has no filter. The saved view's filter must not apply.
    Cleared,
    /// The working filter, which replaces the saved view's filter.
    Replace(RecordFilterExpressionConfig),
}

/// `None` and a missing parameter keep the saved view. `null` or an empty string clears it.
///
/// Any other value is a filter config (`filter_expression` / `filter_groups`) or a bare expression.
/// A value this parser cannot apply is refused, so the caller does not silently export a wider set.
pub fn working_filter(raw: Option<&str>) -> Result<WorkingFilter, ApiError> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(WorkingFilter::Saved);
    };
    if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
        return Ok(WorkingFilter::Cleared);
    }
    let value: Value =
        serde_json::from_str(raw).map_err(|_| ApiError::BadRequest("filter must be JSON".to_string()))?;
    if value.is_null() {
        return Ok(WorkingFilter::Cleared);
    }
    let expression = if value.get("filter_expression").is_some() || value.get("filter_groups").is_some() {
        let config = value.as_object().ok_or_else(invalid_filter)?;
        if !config
            .keys()
            .all(|key| matches!(key.as_str(), "filter_expression" | "filter_groups"))
        {
            return Err(invalid_filter());
        }
        record_filter_expression_from_config(&value)?
    } else {
        parse_filter_node(&value, 0, &mut 0)?
    };
    Ok(expression.map_or(WorkingFilter::Cleared, WorkingFilter::Replace))
}

fn invalid_filter() -> ApiError {
    ApiError::BadRequest("filter cannot be applied".to_string())
}

type FilterObject = serde_json::Map<String, Value>;

/// Saved configs may contain both representations. The expression carries the root logic.
pub fn record_filter_expression_from_config(config: &Value) -> Result<Option<RecordFilterExpressionConfig>, ApiError> {
    let groups = config
        .get("filter_groups")
        .map(|value| {
            let groups = value.as_array().ok_or_else(invalid_filter)?;
            if groups.len() > 5 {
                return Err(invalid_filter());
            }
            let mut children = Vec::new();
            let mut leaves = 0;
            for group in groups {
                let object = group.as_object().ok_or_else(invalid_filter)?;
                if !object.contains_key("filters") {
                    return Err(invalid_filter());
                }
                if let Some(expression) = parse_filter_node(group, 1, &mut leaves)? {
                    children.push(expression);
                }
            }
            Ok(filter_group(RecordFilterLogic::All, children))
        })
        .transpose()?
        .flatten();
    config
        .get("filter_expression")
        .map_or_else(|| Ok(groups), |expression| parse_filter_node(expression, 0, &mut 0))
}

fn filter_group(
    logic: RecordFilterLogic,
    children: Vec<RecordFilterExpressionConfig>,
) -> Option<RecordFilterExpressionConfig> {
    (!children.is_empty()).then_some(RecordFilterExpressionConfig::Group { logic, children })
}

fn check_filter_keys(object: &FilterObject, allowed: &[&str]) -> Result<(), ApiError> {
    if object
        .keys()
        .all(|key| matches!(key.as_str(), "enabled" | "disabled") || allowed.contains(&key.as_str()))
    {
        Ok(())
    } else {
        Err(invalid_filter())
    }
}

fn disabled_filter(object: &FilterObject) -> Result<bool, ApiError> {
    let flag = |key| {
        object
            .get(key)
            .map(|v| v.as_bool().ok_or_else(invalid_filter))
            .transpose()
    };
    Ok(flag("disabled")?.unwrap_or(false) || !flag("enabled")?.unwrap_or(true))
}

/// Only intentionally disabled nodes yield no predicate. Every active child must parse.
fn parse_filter_node(
    value: &Value,
    depth: usize,
    leaves: &mut usize,
) -> Result<Option<RecordFilterExpressionConfig>, ApiError> {
    if depth > 4 {
        return Err(invalid_filter());
    }
    let object = value.as_object().ok_or_else(invalid_filter)?;
    if disabled_filter(object)? {
        return Ok(None);
    }
    if let Some(filter) = object.get("filter") {
        check_filter_keys(object, &["filter"])?;
        return parse_filter_condition(filter.as_object().ok_or_else(invalid_filter)?, leaves);
    }
    if object.contains_key("field") {
        return parse_filter_condition(object, leaves);
    }
    let key = ["children", "expressions", "filters"]
        .into_iter()
        .find(|key| object.contains_key(*key))
        .ok_or_else(invalid_filter)?;
    check_filter_keys(object, &["logic", key])?;
    let logic = match object.get("logic").map(Value::as_str) {
        None | Some(Some("all" | "and")) => RecordFilterLogic::All,
        Some(Some("any" | "or")) => RecordFilterLogic::Any,
        _ => return Err(invalid_filter()),
    };
    let nodes = object.get(key).and_then(Value::as_array).ok_or_else(invalid_filter)?;
    let bound = if key == "filters" { 5 } else { 10 };
    if nodes.is_empty() || nodes.len() > bound {
        return Err(invalid_filter());
    }
    let mut children = Vec::new();
    for node in nodes {
        let child = if key == "filters" {
            parse_filter_condition(node.as_object().ok_or_else(invalid_filter)?, leaves)?
        } else {
            parse_filter_node(node, depth + 1, leaves)?
        };
        if let Some(child) = child {
            children.push(child);
        }
    }
    Ok(filter_group(logic, children))
}

fn parse_filter_condition(
    filter: &FilterObject,
    leaves: &mut usize,
) -> Result<Option<RecordFilterExpressionConfig>, ApiError> {
    check_filter_keys(filter, &["field", "operator", "value"])?;
    if disabled_filter(filter)? {
        return Ok(None);
    }
    *leaves += 1;
    if *leaves > 20 {
        return Err(invalid_filter());
    }
    let field = filter
        .get("field")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|field| !field.is_empty())
        .ok_or_else(invalid_filter)?;
    let op = match filter.get("operator").map(Value::as_str) {
        None => "contains".to_string(),
        Some(Some("equals")) => "eq".to_string(),
        Some(Some(raw)) => normalize_filter_op(raw)?,
        Some(None) => return Err(invalid_filter()),
    };
    let value = if op == "not_empty" {
        None
    } else {
        Some(
            filter
                .get("value")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(invalid_filter)?
                .to_string(),
        )
    };
    Ok(Some(RecordFilterExpressionConfig::Condition(RecordFilterConfig {
        field: field.to_string(),
        op,
        value,
    })))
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

/// Appends the filter expression as SQL. A condition on a field `guard` marks read-denied is
/// refused (`field_read_denied`): its match count would reveal the hidden value.
pub fn append_record_filter_expression_sql(
    fields: &[FormField],
    guard: QueryReadGuard<'_>,
    filter_expression: Option<&RecordFilterExpressionConfig>,
    where_parts: &mut Vec<String>,
    values: &mut Vec<sea_orm::Value>,
    next_idx: &mut usize,
) -> Result<(), ApiError> {
    if let Some(expression) = filter_expression
        && let Some(condition) = record_filter_expression_sql(fields, guard, expression, values, next_idx, &mut 0)?
    {
        where_parts.push(condition);
    }
    Ok(())
}

fn record_filter_expression_sql(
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
            if op != "not_empty" && filter_value.is_none() {
                return Err(ApiError::BadRequest(
                    "filter_value is required when filter_field is set".to_string(),
                ));
            }
            let kind = indexed_value_kind(&field.field_type)
                .ok_or_else(|| ApiError::BadRequest("filter_field is not queryable".to_string()))?;
            let alias = format!("filter_idx_{}", *alias_idx);
            *alias_idx += 1;
            let field_key_idx = *next_idx;
            values.push(field.key.clone().into());
            *next_idx += 1;
            let value_idx = *next_idx;
            let condition = filter_condition_sql(kind, &op, &alias, value_idx)?;
            if let Some(filter_value) = filter_value {
                values.push(filter_value.into());
                *next_idx += 1;
            }
            Ok(Some(format!(
                "EXISTS (SELECT 1 FROM form_record_field_index {alias} WHERE {alias}.record_id = form_records.id AND {alias}.form_id = form_records.form_id AND {alias}.field_key = ${field_key_idx} AND {condition})"
            )))
        }
        RecordFilterExpressionConfig::Group { logic, children } => {
            let child_conditions = children
                .iter()
                .map(|child| record_filter_expression_sql(fields, guard, child, values, next_idx, alias_idx))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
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
        (QueryKind::Text, "contains") => Ok(format!("strpos(lower({alias}.value_text), lower(${value_idx})) > 0")),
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

    #[test]
    fn filters_and_sorts_on_read_denied_fields_are_refused() {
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
                &fields,
                guard,
                expression.as_ref(),
                &mut where_parts,
                &mut values,
                &mut next_idx,
            )
            .is_err()
        );
        assert!(where_parts.is_empty());
        assert!(record_sort_sql(Some("salary:asc"), &fields, guard, 2).is_err());
        assert!(record_sort_sql(Some("title:asc"), &fields, guard, 2).is_err());
        assert!(record_sort_sql(Some("name:asc"), &fields, guard, 2).is_ok());
    }

    #[test]
    fn parses_nested_filter_expression_and_appends_sql() {
        let expression = record_filter_expression_from_config(&json!({
            "filter_expression": {
                "logic": "any",
                "children": [
                    {"field": "status", "operator": "equals", "value": "open"},
                    {"field": "quantity", "operator": "gt", "value": "2"},
                    {"field": "hidden", "operator": "equals", "value": "ignored", "disabled": true}
                ]
            }
        }))
        .unwrap();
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
            &fields,
            open_guard(&no_denied),
            expression.as_ref(),
            &mut where_parts,
            &mut values,
            &mut next_idx,
        )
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
            assert!(
                record_filter_expression_from_config(&config).unwrap().is_none(),
                "{config}"
            );
        }
    }

    #[test]
    fn builds_sql_for_a_single_filter_group_without_panicking() {
        let expression = record_filter_expression_from_config(&json!({
            "filter_groups": [{
                "logic": "any",
                "filters": [{"field": "status", "operator": "equals", "value": "open"}]
            }]
        }))
        .unwrap();
        let fields = vec![test_field("status", "Status", "text")];
        let mut where_parts = Vec::new();
        let mut values = Vec::new();
        let mut next_idx = 1;
        let no_denied = BTreeSet::new();

        append_record_filter_expression_sql(
            &fields,
            open_guard(&no_denied),
            expression.as_ref(),
            &mut where_parts,
            &mut values,
            &mut next_idx,
        )
        .unwrap();

        assert_eq!(where_parts.len(), 1);
        assert!(where_parts[0].contains("filter_idx_0.value_text = $2"));
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn builds_query_filter_expression_from_request_params() {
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
            &fields,
            open_guard(&no_denied),
            expression.as_ref(),
            &mut where_parts,
            &mut values,
            &mut next_idx,
        )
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
