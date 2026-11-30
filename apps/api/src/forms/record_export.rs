use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use crate::error::ApiError;

const DEFAULT_EXPORT_RECORD_LIMIT: i64 = 5_000;
const MAX_EXPORT_RECORD_LIMIT: i64 = 50_000;
/// A selection names records explicitly. A larger selection is the view query, not a longer id list.
pub const MAX_EXPORT_RECORD_IDS: usize = 1000;
/// The synchronous export returns at most this many rows unless the caller raises `limit`.
pub const SYNC_EXPORT_RECORD_LIMIT: i64 = DEFAULT_EXPORT_RECORD_LIMIT;
/// Admission bound for `POST .../records/export-jobs`. A valid body names at most
/// [`MAX_EXPORT_RECORD_IDS`] ids; anything larger is refused before the handler reads it.
pub const EXPORT_JOB_BODY_LIMIT: usize = 128 * 1024;

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ExportRecordsQuery {
    pub view_id: Option<Uuid>,
    pub columns: Option<String>,
    pub format: Option<String>,
    pub scope: Option<String>,
    pub include_archived: Option<bool>,
    pub limit: Option<i64>,
    /// Comma-separated record ids. Absent means every record the working view returns.
    /// Present and empty (or only separators) is an explicit empty selection: zero rows.
    pub record_ids: Option<String>,
    /// `en` or `zh`. Chooses the title header and date, boolean and name formatting.
    pub locale: Option<String>,
    /// Working filter JSON. Absent keeps the saved view's filter. `null` clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ExportColumnResponse {
    pub key: String,
    pub label: String,
    /// The field holds numbers, so a cell that is a plain number is written as is (a leading
    /// `-` is a sign there, not a formula). Export-only: not part of the response body.
    #[serde(skip)]
    pub numeric: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ExportRecordRowResponse {
    pub record_id: Uuid,
    pub title: String,
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ExportRecordsResponse {
    pub form_id: Uuid,
    pub format: String,
    pub file_name: String,
    pub export_policy: ExportRecordsPolicyResponse,
    pub columns: Vec<ExportColumnResponse>,
    pub rows: Vec<ExportRecordRowResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csv: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ExportRecordsPolicyResponse {
    pub scope: String,
    pub view_id: Option<Uuid>,
    pub include_archived: bool,
    pub row_limit: i64,
    pub row_count: usize,
    pub truncated: bool,
}

/// Serde uses the default only for an omitted property. A JSON null is an explicit selection.
#[derive(Debug, Default, Deserialize, Serialize, Clone)]
#[serde(untagged)]
pub enum JobRecordIds {
    #[default]
    #[serde(skip)]
    Absent,
    Null,
    Selected(Vec<Uuid>),
}

impl JobRecordIds {
    const fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    fn normalized(self) -> Result<Option<Vec<Uuid>>, ApiError> {
        match self {
            Self::Absent => Ok(None),
            Self::Null => Ok(Some(Vec::new())),
            Self::Selected(ids) => normalize_export_record_ids(ids).map(Some),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct CreateExportJobRequest {
    pub view_id: Option<Uuid>,
    pub columns: Option<Vec<String>>,
    pub format: Option<String>,
    pub scope: Option<String>,
    pub include_archived: Option<bool>,
    pub limit: Option<i64>,
    /// Explicit records. Absent means the view query. An empty list is zero rows, not the view.
    /// At most [`MAX_EXPORT_RECORD_IDS`] distinct ids; a longer list is refused at admission.
    #[serde(default, skip_serializing_if = "JobRecordIds::is_absent")]
    pub record_ids: JobRecordIds,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// Working filter JSON. Absent keeps the saved view's filter. `null` clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
}

pub fn export_columns_from_config(config: &Value) -> Vec<String> {
    config
        .get("columns")
        .and_then(Value::as_array)
        .map(|columns| {
            columns
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

pub fn export_display_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(items) => items
            .iter()
            .map(export_display_value)
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(object) => {
            for key in ["display", "title", "label", "name", "decimal", "value"] {
                if let Some(value) = object.get(key) {
                    let display = export_display_value(value);
                    if !display.is_empty() {
                        if key == "decimal"
                            && let Some(currency) = object.get("currency").and_then(Value::as_str)
                        {
                            return format!("{display} {currency}");
                        }
                        return display;
                    }
                }
            }
            serde_json::to_string(value).unwrap_or_default()
        }
    }
}

pub fn build_records_csv(columns: &[ExportColumnResponse], rows: &[ExportRecordRowResponse]) -> String {
    build_records_csv_localized(columns, rows, "Title")
}

/// CSV with a UTF-8 BOM so Excel reads the file as UTF-8, and a title header in `locale`.
pub fn build_records_csv_localized(
    columns: &[ExportColumnResponse],
    rows: &[ExportRecordRowResponse],
    title_header: &str,
) -> String {
    let mut csv = String::from("\u{FEFF}");
    let mut header = vec![(false, title_header.to_string())];
    header.extend(columns.iter().map(|column| (false, column.label.clone())));
    csv.push_str(&csv_line(&header));
    for row in rows {
        let mut values = vec![(false, row.title.clone())];
        values.extend(
            columns
                .iter()
                .map(|column| (column.numeric, row.values.get(&column.key).cloned().unwrap_or_default())),
        );
        csv.push_str(&csv_line(&values));
    }
    csv
}

pub fn export_records_format(format: Option<&str>) -> Result<&'static str, ApiError> {
    match format.unwrap_or("csv").trim().to_ascii_lowercase().as_str() {
        "" | "csv" => Ok("csv"),
        "json" => Ok("json"),
        other => Err(ApiError::BadRequest(format!("unsupported export format: {other}"))),
    }
}

pub fn export_records_scope(scope: Option<&str>) -> Result<&'static str, ApiError> {
    match scope.unwrap_or("view").trim().to_ascii_lowercase().as_str() {
        "" | "view" => Ok("view"),
        "all" | "all_accessible" => Ok("all_accessible"),
        other => Err(ApiError::BadRequest(format!("unsupported export scope: {other}"))),
    }
}

pub fn export_records_include_archived(include_archived: bool, can_include_archived: bool) -> Result<bool, ApiError> {
    if include_archived && !can_include_archived {
        return Err(ApiError::Forbidden(
            "only form admins can export archived records".to_string(),
        ));
    }
    Ok(include_archived)
}

/// `zh` when the tag starts with `zh`, otherwise `en`.
pub fn export_locale(raw: Option<&str>) -> &'static str {
    let primary = raw
        .unwrap_or("")
        .trim()
        .split(['-', '_', ','])
        .next()
        .unwrap_or("")
        .trim();
    if primary.eq_ignore_ascii_case("zh") { "zh" } else { "en" }
}

pub fn export_title_header(locale: &str) -> &'static str {
    if locale == "zh" { "标题" } else { "Title" }
}

/// Distinct ids, in first-seen order.
///
/// Absence (`None`) is the only whole-view signal. A present value, including a blank or
/// separator-only string, is an explicit selection: an empty one is zero rows. Parsing stops at
/// the first distinct id past [`MAX_EXPORT_RECORD_IDS`]. A value that is not a uuid is refused,
/// without naming any id.
pub fn export_record_ids(raw: Option<&str>) -> Result<Option<Vec<Uuid>>, ApiError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let id = Uuid::parse_str(part)
            .map_err(|_| ApiError::BadRequest("record_ids must be a list of uuids".to_string()))?;
        if seen.insert(id) {
            if ids.len() >= MAX_EXPORT_RECORD_IDS {
                return Err(ApiError::BadRequest(format!(
                    "record_ids cannot exceed {MAX_EXPORT_RECORD_IDS}"
                )));
            }
            ids.push(id);
        }
    }
    Ok(Some(ids))
}

/// Canonical id list: first-seen order, duplicates dropped. Stops at the first distinct id past
/// [`MAX_EXPORT_RECORD_IDS`] and does not keep scanning.
pub fn normalize_export_record_ids(ids: Vec<Uuid>) -> Result<Vec<Uuid>, ApiError> {
    let mut distinct = Vec::new();
    let mut seen = BTreeSet::new();
    for id in ids {
        if seen.insert(id) {
            if distinct.len() >= MAX_EXPORT_RECORD_IDS {
                return Err(ApiError::BadRequest(format!(
                    "record_ids cannot exceed {MAX_EXPORT_RECORD_IDS}"
                )));
            }
            distinct.push(id);
        }
    }
    Ok(distinct)
}

/// Keeps `projection` order. `requested` of `None` is the whole projection. A present list may
/// only narrow it: keys outside the projection are dropped.
pub fn intersect_export_keys(projection: &[String], requested: Option<&[String]>) -> Vec<String> {
    let Some(requested) = requested else {
        return projection.to_vec();
    };
    let wanted: BTreeSet<&str> = requested.iter().map(String::as_str).collect();
    projection
        .iter()
        .filter(|key| wanted.contains(key.as_str()))
        .cloned()
        .collect()
}

/// The id predicate added to the view and read-scope WHERE. It never replaces that clause.
pub fn export_id_sql(requested: Option<&[Uuid]>, placeholder: usize) -> Option<String> {
    match requested {
        None => None,
        Some([]) => Some("FALSE".to_string()),
        Some(_) => Some(format!("form_records.id = ANY(${placeholder}::uuid[])")),
    }
}

/// Ids from `requested` that the scope query already returned, in request order.
///
/// An id the caller cannot read is absent from `in_scope` and therefore from the result.
/// Nothing in the result names an omitted id.
pub fn export_ids_in_scope(requested: Option<&[Uuid]>, in_scope: &[Uuid]) -> Vec<Uuid> {
    let Some(requested) = requested else {
        return in_scope.to_vec();
    };
    let allowed: BTreeSet<Uuid> = in_scope.iter().copied().collect();
    let mut seen = BTreeSet::new();
    requested
        .iter()
        .copied()
        .filter(|id| allowed.contains(id) && seen.insert(*id))
        .collect()
}

pub fn export_columns_for_reader(
    columns: Vec<ExportColumnResponse>,
    denied: &BTreeSet<String>,
) -> Vec<ExportColumnResponse> {
    columns
        .into_iter()
        .filter(|column| !denied.contains(&column.key))
        .collect()
}

/// Drops rows the scope did not return and values of fields the reader may not see.
pub fn export_rows_for_reader(
    rows: Vec<ExportRecordRowResponse>,
    allowed_ids: &[Uuid],
    columns: &[ExportColumnResponse],
) -> Vec<ExportRecordRowResponse> {
    let allowed: BTreeSet<Uuid> = allowed_ids.iter().copied().collect();
    let keys: BTreeSet<&str> = columns.iter().map(|column| column.key.as_str()).collect();
    rows.into_iter()
        .filter(|row| allowed.contains(&row.record_id))
        .map(|mut row| {
            row.values.retain(|key, _| keys.contains(key.as_str()));
            row
        })
        .collect()
}

/// One cell, formatted the way the record list shows it: dates, amounts, option lists,
/// relation titles and people's names. Field labels stay the labels stored on the form.
pub fn export_field_text(field_type: &str, value: &Value, locale: &str) -> String {
    match field_type {
        "date" => format_date_value(value, locale).unwrap_or_else(|| export_display_value(value)),
        "datetime" => format_datetime_value(value, locale).unwrap_or_else(|| export_display_value(value)),
        "boolean" => format_bool_value(value, locale).unwrap_or_else(|| export_display_value(value)),
        "relation" | "child_table" => relation_text(value),
        "member" => member_text(value),
        "address" => super::types::commerce::address_text(value),
        _ => export_display_value(value),
    }
}

pub fn export_records_limit(limit: Option<i64>) -> Result<i64, ApiError> {
    let limit = limit.unwrap_or(DEFAULT_EXPORT_RECORD_LIMIT);
    if !(1..=MAX_EXPORT_RECORD_LIMIT).contains(&limit) {
        return Err(ApiError::BadRequest(format!(
            "export limit must be between 1 and {MAX_EXPORT_RECORD_LIMIT}"
        )));
    }
    Ok(limit)
}

pub fn create_export_job_input(req: &CreateExportJobRequest) -> Result<Value, ApiError> {
    export_records_format(req.format.as_deref())?;
    export_records_scope(req.scope.as_deref())?;
    export_records_limit(req.limit)?;
    if let Some(columns) = req.columns.as_ref() {
        if columns.len() > 100 {
            return Err(ApiError::BadRequest("export job columns cannot exceed 100".to_string()));
        }
        if columns.iter().any(|column| column.trim().is_empty()) {
            return Err(ApiError::BadRequest(
                "export job columns cannot include blank values".to_string(),
            ));
        }
    }
    crate::forms::record_query::working_filter(req.filter.as_deref())?;
    let mut stored = req.clone();
    stored.record_ids = stored
        .record_ids
        .normalized()?
        .map_or(JobRecordIds::Absent, JobRecordIds::Selected);
    serde_json::to_value(&stored).map_err(|_| ApiError::Internal)
}

pub fn export_records_query_from_job(req: CreateExportJobRequest) -> Result<ExportRecordsQuery, ApiError> {
    let format = export_records_format(req.format.as_deref())?.to_string();
    let scope = export_records_scope(req.scope.as_deref())?.to_string();
    let limit = export_records_limit(req.limit)?;
    let columns = req.columns.map(|columns| {
        columns
            .into_iter()
            .map(|column| column.trim().to_string())
            .filter(|column| !column.is_empty())
            .collect::<Vec<_>>()
            .join(",")
    });
    let record_ids = req
        .record_ids
        .normalized()?
        .map(|ids| ids.iter().map(ToString::to_string).collect::<Vec<_>>().join(","));
    Ok(ExportRecordsQuery {
        view_id: req.view_id,
        columns,
        format: Some(format),
        scope: Some(scope),
        include_archived: req.include_archived,
        limit: Some(limit),
        record_ids,
        locale: req.locale,
        filter: req.filter,
    })
}

fn format_bool_value(value: &Value, locale: &str) -> Option<String> {
    let flag = match value {
        Value::Bool(flag) => *flag,
        Value::String(text) if text == "true" || text == "false" => text == "true",
        _ => return None,
    };
    Some(match (locale == "zh", flag) {
        (true, true) => "是".to_string(),
        (true, false) => "否".to_string(),
        (false, true) => "Yes".to_string(),
        (false, false) => "No".to_string(),
    })
}

fn relation_text(value: &Value) -> String {
    match value {
        Value::Array(items) => items
            .iter()
            .map(relation_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(object) if object.contains_key("record_id") => ["title", "display"]
            .into_iter()
            .find_map(|key| {
                object
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
            .unwrap_or_default()
            .to_string(),
        other => export_display_value(other),
    }
}

fn member_text(value: &Value) -> String {
    match value {
        Value::Array(items) => items
            .iter()
            .map(member_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(object) => ["name", "display", "email"]
            .into_iter()
            .find_map(|key| {
                object
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            })
            .unwrap_or_default()
            .to_string(),
        other => export_display_value(other),
    }
}

fn format_date_value(value: &Value, locale: &str) -> Option<String> {
    let text = value.as_str()?.trim();
    let (year, month, day) = ymd_prefix(text)?;
    Some(format_ymd(year, month, day, locale))
}

fn format_datetime_value(value: &Value, locale: &str) -> Option<String> {
    let text = value.as_str()?.trim();
    let (year, month, day) = ymd_prefix(text)?;
    let date = format_ymd(year, month, day, locale);
    let rest = text.get(10..)?.trim_start_matches(['T', ' ']);
    let hour: u32 = rest.get(0..2)?.parse().ok()?;
    if rest.as_bytes().get(2).copied() != Some(b':') {
        return None;
    }
    let minute: u32 = rest.get(3..5)?.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(if locale == "zh" {
        format!("{date} {hour:02}:{minute:02}")
    } else {
        let suffix = if hour < 12 { "AM" } else { "PM" };
        let hour12 = match hour % 12 {
            0 => 12,
            value => value,
        };
        format!("{date}, {hour12}:{minute:02} {suffix}")
    })
}

fn ymd_prefix(text: &str) -> Option<(i32, u32, u32)> {
    if text.len() < 10 || text.as_bytes().get(4).copied() != Some(b'-') || text.as_bytes().get(7).copied() != Some(b'-')
    {
        return None;
    }
    let year: i32 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(5..7)?.parse().ok()?;
    let day: u32 = text.get(8..10)?.parse().ok()?;
    valid_ymd(year, month, day).then_some((year, month, day))
}

fn valid_ymd(year: i32, month: u32, day: u32) -> bool {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let length = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=length).contains(&day)
}

const EXPORT_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn format_ymd(year: i32, month: u32, day: u32, locale: &str) -> String {
    if locale == "zh" {
        return format!("{year}年{month}月{day}日");
    }
    let name = EXPORT_MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("");
    format!("{name} {day}, {year}")
}

fn csv_line(cells: &[(bool, String)]) -> String {
    let mut line = cells
        .iter()
        .map(|(numeric, value)| csv_escape(value, *numeric))
        .collect::<Vec<_>>()
        .join(",");
    line.push('\n');
    line
}

/// Whether `value` is a plain number, optionally followed by a three-letter uppercase currency
/// code as the amount display produces (`-12.30 CNY`). Nothing else passes, so a numeric column
/// cannot be used to smuggle a formula.
fn is_plain_number(value: &str) -> bool {
    let number = match value.split_once(' ') {
        Some((number, code)) if code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()) => number,
        Some(_) => return false,
        None => value,
    };
    let unsigned = number.strip_prefix('-').unwrap_or(number);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int_part, frac_part)) => (int_part, Some(frac_part)),
        None => (mantissa, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    digits(int_part)
        && frac_part.is_none_or(digits)
        && exponent.is_none_or(|exp| digits(exp.strip_prefix(['+', '-']).unwrap_or(exp)))
}

/// Quotes a CSV cell and neutralises spreadsheet formulas.
///
/// A cell that starts with `=`, `+`, `-`, `@`, tab or carriage return is evaluated as a formula by
/// Excel, Sheets and `LibreOffice`, so it gets a leading `'` before quoting. The one exception is a
/// cell of a `numeric` column that is a plain number (see [`is_plain_number`]): its leading `-`
/// is a sign, and prefixing it would turn a number into text. Every text cell is neutralised, so
/// a text field holding `-5` exports as `'-5`.
fn csv_escape(value: &str, numeric: bool) -> String {
    let formula_start = value.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let value = if formula_start && !(numeric && is_plain_number(value)) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if value.contains('"') || value.contains(',') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CreateExportJobRequest, ExportColumnResponse, ExportRecordRowResponse, build_records_csv,
        create_export_job_input, csv_escape, export_columns_from_config, export_display_value, export_field_text,
        export_locale, export_record_ids, export_records_format, export_records_include_archived, export_records_limit,
        export_records_query_from_job, export_records_scope, export_title_header, intersect_export_keys,
        is_plain_number, normalize_export_record_ids,
    };
    use serde_json::json;
    use std::collections::BTreeMap;
    use uuid::Uuid;

    #[test]
    fn extracts_export_columns_from_view_config() {
        assert_eq!(
            export_columns_from_config(&json!({"columns": ["dish", "qty", "", 42, "status"]})),
            vec!["dish", "qty", "status"]
        );
    }

    #[test]
    fn renders_export_display_values_for_common_business_shapes() {
        assert_eq!(
            export_display_value(&json!({"decimal": "12.30", "currency": "CNY"})),
            "12.30 CNY"
        );
        assert_eq!(export_display_value(&json!({"display": "张三"})), "张三");
        assert_eq!(export_display_value(&json!(["a", "b"])), "a, b");
        assert_eq!(export_field_text("date", &json!("2026-11-20"), "en"), "Nov 20, 2026");
        assert_eq!(export_field_text("date", &json!("2026-11-20"), "zh"), "2026年11月20日");
        assert_eq!(
            export_field_text("datetime", &json!("2026-11-20T09:30"), "en"),
            "Nov 20, 2026, 9:30 AM"
        );
        assert_eq!(export_field_text("boolean", &json!(true), "zh"), "是");
        assert_eq!(
            export_field_text("relation", &json!({"record_id": "r1", "title": "Harbor Market"}), "en"),
            "Harbor Market"
        );
        assert_eq!(
            export_field_text("member", &json!({"user_id": "u1", "name": "Ada Lovelace"}), "en"),
            "Ada Lovelace"
        );
        assert_eq!(
            export_field_text("amount", &json!({"decimal": "12.30", "currency": "CNY"}), "en"),
            "12.30 CNY"
        );
        assert_eq!(
            export_field_text("multi_select", &json!(["fragile", "cold"]), "en"),
            "fragile, cold"
        );
    }

    #[test]
    fn builds_csv_with_escaped_cells() {
        let columns = vec![
            ExportColumnResponse {
                key: "dish".to_string(),
                label: "菜品".to_string(),
                numeric: false,
            },
            ExportColumnResponse {
                key: "note".to_string(),
                label: "备注".to_string(),
                numeric: false,
            },
        ];
        let mut values = BTreeMap::new();
        values.insert("dish".to_string(), "米饭,大".to_string());
        values.insert("note".to_string(), "第一行\n第二行 \"加急\"".to_string());
        let rows = vec![ExportRecordRowResponse {
            record_id: uuid::Uuid::nil(),
            title: "订单 1".to_string(),
            values,
        }];

        let csv = build_records_csv(&columns, &rows);
        assert_eq!(
            csv,
            "\u{FEFF}Title,菜品,备注\n订单 1,\"米饭,大\",\"第一行\n第二行 \"\"加急\"\"\"\n"
        );
    }

    #[test]
    fn neutralises_every_formula_trigger() {
        for trigger in ['=', '+', '-', '@', '\t', '\r'] {
            let cell = format!("{trigger}1+1");
            let out = csv_escape(&cell, false);
            let expected = if trigger == '\r' {
                format!("\"'{cell}\"")
            } else {
                format!("'{cell}")
            };
            assert_eq!(out, expected, "trigger {trigger:?}");
        }
        assert_eq!(csv_escape("plain", false), "plain");
        assert_eq!(csv_escape("a=b", false), "a=b");
        assert_eq!(csv_escape("", false), "");
        assert_eq!(csv_escape("1-2", false), "1-2");
    }

    #[test]
    fn neutralisation_keeps_quoting_correct() {
        assert_eq!(
            csv_escape("=HYPERLINK(\"http://x\",\"y\")", false),
            "\"'=HYPERLINK(\"\"http://x\"\",\"\"y\"\")\""
        );
        assert_eq!(csv_escape("@a,b", false), "\"'@a,b\"");
        assert_eq!(csv_escape("-x\ny", false), "\"'-x\ny\"");
    }

    #[test]
    fn numeric_cells_keep_their_sign_but_only_when_plain_numbers() {
        for ok in ["-5", "-5.25", "-0.5", "-1e-7", "-1E+9", "-12.30 CNY", "7", "3.5"] {
            assert_eq!(csv_escape(ok, true), ok, "{ok}");
            assert!(is_plain_number(ok), "{ok}");
        }
        // the same text in a text column is neutralised
        assert_eq!(csv_escape("-5", false), "'-5");
        for bad in [
            "-5+cmd", "=1+1", "-5 cny", "-5 CNYX", "-", "-.5", "-5.", "-1e", "-5 CNY ", "+5", "-5\t", "- 5",
        ] {
            assert!(!is_plain_number(bad), "{bad}");
        }
        assert_eq!(csv_escape("=1+1", true), "'=1+1");
        assert_eq!(csv_escape("+5", true), "'+5");
        assert_eq!(csv_escape("-5+cmd|' /C calc'!A0", true), "'-5+cmd|' /C calc'!A0");
    }

    #[test]
    fn build_csv_neutralises_headers_titles_and_text_but_not_numbers() {
        let columns = vec![
            ExportColumnResponse {
                key: "qty".to_string(),
                label: "=Qty".to_string(),
                numeric: true,
            },
            ExportColumnResponse {
                key: "note".to_string(),
                label: "Note".to_string(),
                numeric: false,
            },
        ];
        let mut values = BTreeMap::new();
        values.insert("qty".to_string(), "-5".to_string());
        values.insert("note".to_string(), "-5".to_string());
        let rows = vec![ExportRecordRowResponse {
            record_id: uuid::Uuid::nil(),
            title: "@t".to_string(),
            values,
        }];
        assert_eq!(
            build_records_csv(&columns, &rows),
            "\u{FEFF}Title,'=Qty,Note\n'@t,-5,'-5\n"
        );
    }

    #[test]
    fn parses_export_record_formats() {
        assert_eq!(export_records_format(None).unwrap(), "csv");
        assert_eq!(export_records_format(Some("")).unwrap(), "csv");
        assert_eq!(export_records_format(Some("JSON")).unwrap(), "json");
        assert!(export_records_format(Some("xml")).is_err());
    }

    #[test]
    fn validates_export_job_input() {
        assert!(
            create_export_job_input(&CreateExportJobRequest {
                view_id: Some(Uuid::new_v4()),
                columns: Some(vec!["dish".to_string(), "qty".to_string()]),
                format: Some("json".to_string()),
                scope: Some("view".to_string()),
                include_archived: None,
                limit: Some(1000),
                record_ids: super::JobRecordIds::Absent,
                locale: None,
                filter: None,
            })
            .is_ok()
        );
        assert!(
            create_export_job_input(&CreateExportJobRequest {
                view_id: None,
                columns: Some(vec!["dish".to_string(), " ".to_string()]),
                format: Some("csv".to_string()),
                scope: None,
                include_archived: None,
                limit: None,
                record_ids: super::JobRecordIds::Absent,
                locale: None,
                filter: None,
            })
            .is_err()
        );
        assert!(
            create_export_job_input(&CreateExportJobRequest {
                view_id: None,
                columns: None,
                format: Some("xml".to_string()),
                scope: None,
                include_archived: None,
                limit: None,
                record_ids: super::JobRecordIds::Absent,
                locale: None,
                filter: None,
            })
            .is_err()
        );
        assert!(
            create_export_job_input(&CreateExportJobRequest {
                view_id: None,
                columns: None,
                format: Some("csv".to_string()),
                scope: Some("everything".to_string()),
                include_archived: None,
                limit: None,
                record_ids: super::JobRecordIds::Absent,
                locale: None,
                filter: None,
            })
            .is_err()
        );

        let query = export_records_query_from_job(CreateExportJobRequest {
            view_id: None,
            columns: Some(vec![" dish ".to_string(), "qty".to_string()]),
            format: None,
            scope: Some("all_accessible".to_string()),
            include_archived: Some(false),
            limit: Some(250),
            record_ids: super::JobRecordIds::Absent,
            locale: Some("zh".to_string()),
            filter: None,
        })
        .unwrap();
        assert_eq!(query.columns.as_deref(), Some("dish,qty"));
        assert_eq!(query.format.as_deref(), Some("csv"));
        assert_eq!(query.scope.as_deref(), Some("all_accessible"));
        assert_eq!(query.include_archived, Some(false));
        assert_eq!(query.limit, Some(250));
        assert_eq!(query.record_ids, None);
        assert_eq!(query.locale.as_deref(), Some("zh"));

        let empty = export_records_query_from_job(CreateExportJobRequest {
            view_id: None,
            columns: None,
            format: None,
            scope: None,
            include_archived: None,
            limit: None,
            record_ids: super::JobRecordIds::Selected(Vec::new()),
            locale: None,
            filter: None,
        })
        .unwrap();
        assert_eq!(empty.record_ids.as_deref(), Some(""));
        assert_eq!(
            export_record_ids(empty.record_ids.as_deref()).unwrap(),
            Some(Vec::new())
        );

        let id = Uuid::from_u128(7);
        let stored = create_export_job_input(&CreateExportJobRequest {
            view_id: None,
            columns: None,
            format: Some("csv".to_string()),
            scope: None,
            include_archived: None,
            limit: None,
            record_ids: super::JobRecordIds::Selected(vec![id, id]),
            locale: None,
            filter: None,
        })
        .unwrap();
        assert_eq!(stored["record_ids"], serde_json::json!([id]));
    }

    #[test]
    fn record_id_absence_is_the_only_whole_view_signal() {
        assert_eq!(export_record_ids(None).unwrap(), None);
        assert_eq!(export_record_ids(Some("")).unwrap(), Some(Vec::new()));
        assert_eq!(export_record_ids(Some(",,")).unwrap(), Some(Vec::new()));
        let readable = Uuid::new_v4();
        let hidden = Uuid::new_v4();
        let parsed = export_record_ids(Some(&format!("{readable},{hidden},{readable}")))
            .unwrap()
            .unwrap();
        assert_eq!(parsed, vec![readable, hidden]);
        assert!(export_record_ids(Some("not-a-uuid")).is_err());
        let mut too_many = Vec::new();
        for index in 0u32..=1000 {
            too_many.push(Uuid::from_u128(u128::from(index) + 1));
        }
        assert!(normalize_export_record_ids(too_many).is_err());
        assert_eq!(
            intersect_export_keys(
                &["name".to_string(), "qty".to_string(), "note".to_string()],
                Some(&["note".to_string(), "extra".to_string(), "name".to_string()])
            ),
            vec!["name".to_string(), "note".to_string()]
        );
        assert_eq!(export_locale(Some("zh-CN")), "zh");
        assert_eq!(export_title_header("zh"), "标题");
    }

    #[test]
    fn validates_export_policy_options() {
        assert_eq!(export_records_scope(None).unwrap(), "view");
        assert_eq!(export_records_scope(Some("all")).unwrap(), "all_accessible");
        assert_eq!(export_records_limit(None).unwrap(), 5000);
        assert_eq!(export_records_limit(Some(50_000)).unwrap(), 50_000);
        assert!(export_records_limit(Some(0)).is_err());
        assert!(export_records_limit(Some(50_001)).is_err());
        assert!(export_records_include_archived(true, false).is_err());
        assert!(export_records_include_archived(true, true).unwrap());
        assert!(!export_records_include_archived(false, false).unwrap());
    }
}
