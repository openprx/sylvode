//! Outlet checks at schema save (contract C2 §4.1; DESIGN-SECRET-FIELD §3.1, §7).
//!
//! A field type declares per outlet whether its value may flow there ([`OutletRule`]). A schema
//! member that would send a field's value to an outlet the type refuses is itself refused, at the
//! referencing member, with `outlet_rejected`. The outlets checked here are the condition sources
//! (`conditional.*`), formula arguments, the title template, a signature's `reason_field` (its
//! text is copied into the audit entry, so the `Log` outlet decides) and a plugin rule's `deps`
//! and a field's own `default` (checked in `plan.rs` next to the parsing of those members).

use serde_json::{Map, Value};

use super::report::{SchemaIssue, SchemaIssues};
use crate::{
    error::ApiError,
    forms::{
        read_policy::is_placeholder_key,
        schema::{FormField, parse_fields},
        types::{Outlet, OutletRule, field_type},
    },
};

/// Code of a schema member that names a field at an outlet the field's type refuses.
pub const OUTLET_REJECTED: &str = "outlet_rejected";

/// Deepest `conditions` nesting read from a condition (deeper members are ignored, never followed).
const MAX_CONDITION_DEPTH: usize = 8;

/// Whether the type of `field` refuses `outlet`.
fn refuses(field: &FormField, outlet: Outlet) -> bool {
    field_type(&field.field_type).is_some_and(|ty| ty.outlet(outlet) == OutletRule::Reject)
}

fn field_by_key<'a>(fields: &'a [FormField], key: &str) -> Option<&'a FormField> {
    let key = key.trim();
    fields.iter().find(|field| field.key == key)
}

fn rejected(path: String, detail: &str) -> SchemaIssue {
    SchemaIssue::new(path, OUTLET_REJECTED, detail)
}

/// The issue of `outlet` when `key` names a field of `fields` whose type refuses it.
pub(super) fn reject_reference(
    fields: &[FormField],
    key: &str,
    outlet: Outlet,
    path: String,
    detail: &str,
) -> Option<SchemaIssue> {
    field_by_key(fields, key)
        .filter(|field| refuses(field, outlet))
        .map(|_| rejected(path, detail))
}

/// Checks the references one schema's fields make to other fields: condition sources, formula
/// arguments and signature reason fields. `objects` holds each field's raw object and its index.
pub(super) fn check_references(
    fields: &[FormField],
    objects: &[(usize, Map<String, Value>)],
    issues: &mut SchemaIssues,
) {
    for (index, object) in objects {
        let base = format!("/fields/{index}");
        if let Some(conditional) = object.get("conditional").and_then(Value::as_object) {
            for member in ["hidden_when", "read_only_when"] {
                if let Some(condition) = conditional.get(member) {
                    check_condition(
                        fields,
                        condition,
                        &format!("{base}/conditional/{member}"),
                        0,
                        &mut issues.errors,
                    );
                }
            }
        }
        if let Some(args) = object
            .get("formula")
            .and_then(Value::as_object)
            .and_then(|formula| formula.get("args"))
            .and_then(Value::as_array)
        {
            for (position, arg) in args.iter().enumerate() {
                let (key, path) = match arg {
                    Value::String(key) => (key.as_str(), format!("{base}/formula/args/{position}")),
                    Value::Object(arg) => match arg.get("field").and_then(Value::as_str) {
                        Some(key) => (key, format!("{base}/formula/args/{position}/field")),
                        None => continue,
                    },
                    _ => continue,
                };
                issues.errors.extend(reject_reference(
                    fields,
                    key,
                    Outlet::Formula,
                    path,
                    "a formula argument names a field that cannot feed a formula",
                ));
            }
        }
        if let Some(reason) = object
            .get("signature")
            .and_then(Value::as_object)
            .and_then(|signature| signature.get("reason_field"))
            .and_then(Value::as_str)
            && field_by_key(fields, reason).is_some_and(|field| {
                field_type(&field.field_type).is_some_and(|ty| ty.outlet(Outlet::Log) != OutletRule::Value)
            })
        {
            issues.errors.push(rejected(
                format!("{base}/signature/reason_field"),
                "the signature reason field names a field whose value cannot be copied into the audit entry",
            ));
        }
    }
}

/// A condition is a leaf `{"field", ...}` or a group `{"conditions": [...], "logic"}`.
fn check_condition(fields: &[FormField], condition: &Value, path: &str, depth: usize, errors: &mut Vec<SchemaIssue>) {
    let Some(object) = condition.as_object() else {
        return;
    };
    if let Some(children) = object.get("conditions").and_then(Value::as_array) {
        if depth >= MAX_CONDITION_DEPTH {
            return;
        }
        for (position, child) in children.iter().enumerate() {
            check_condition(
                fields,
                child,
                &format!("{path}/conditions/{position}"),
                depth + 1,
                errors,
            );
        }
        return;
    }
    if let Some(key) = object.get("field").and_then(Value::as_str) {
        errors.extend(reject_reference(
            fields,
            key,
            Outlet::ConditionSource,
            format!("{path}/field"),
            "a condition names a field that cannot be a condition source",
        ));
    }
}

/// Every `{key}` placeholder of a title template other than `{id}`, in order.
fn template_keys(template: &str) -> Vec<&str> {
    let mut keys = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = rest.get(open + 1..).unwrap_or_default();
        match after.find('}') {
            Some(end) => {
                let key = after.get(..end).unwrap_or_default();
                if is_placeholder_key(key) {
                    if key != "id" {
                        keys.push(key);
                    }
                    rest = after.get(end + 1..).unwrap_or_default();
                } else {
                    rest = after;
                }
            }
            None => break,
        }
    }
    keys
}

/// The issues of a title template against the fields of the schema it renders: a placeholder
/// naming a field whose type refuses `TitleTemplate` is refused at `/title_template`.
fn title_template_issues(template: &str, fields: &[FormField]) -> Vec<SchemaIssue> {
    template_keys(template)
        .into_iter()
        .filter_map(|key| {
            reject_reference(
                fields,
                key,
                Outlet::TitleTemplate,
                "/title_template".to_string(),
                "the title template names a field that cannot appear in a title",
            )
        })
        .take(1)
        .collect()
}

/// Refuses a form save whose title template names a field that cannot appear in titles. A schema
/// that does not parse is left to the schema check.
pub fn ensure_title_template(template: &str, schema: &Value) -> Result<(), ApiError> {
    let Ok(fields) = parse_fields(schema) else {
        return Ok(());
    };
    if template_keys(template).into_iter().any(|k| {
        fields.iter().any(|f| f.key == k && f.field_type == "relation")
            || schema["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|f| f["key"] == k && f.pointer("/lookup/mode").is_some_and(|m| m == "live"))
    }) {
        return Err(crate::forms::relation_v2::refused("title_template_relation"));
    }
    let errors = title_template_issues(template, &fields);
    if errors.is_empty() {
        return Ok(());
    }
    Err(SchemaIssues {
        errors,
        warnings: Vec::new(),
    }
    .into_api_error())
}
