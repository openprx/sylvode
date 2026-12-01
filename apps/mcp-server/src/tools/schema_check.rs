//! Validation of tool arguments against a tool's `inputSchema`.
//!
//! `sylvode_read` and `sylvode_write` call a registry tool on behalf of a model that has only
//! read the tool's schema. The tool bodies deserialize their own arguments, but a misspelled or
//! out-of-range argument should be refused with the schema's own words before any request is
//! made, and an argument the schema does not declare must never travel further. This checker
//! implements exactly the JSON Schema keywords the registry uses ([`SUPPORTED_KEYWORDS`]).
//!
//! It fails closed: a schema that uses a keyword outside the list, or a `pattern` outside
//! [`KNOWN_PATTERNS`], makes validation fail instead of passing silently, and a test walks every
//! schema of the registry, the task tools and the entry tools to prove none does.
//!
//! The dialect is JSON Schema 2020-12, the default of MCP when a schema carries no `$schema`: a root
//! `$schema` is accepted only when it names that dialect. `$ref`, `$defs`, `$id`, `$anchor` and
//! `$dynamicRef` are outside the keyword list, so a schema using them fails closed; nothing here ever
//! dereferences a reference. Validation has a budget (value depth, schema depth, node checks) so that
//! a hostile value or schema cannot make it expensive.

use serde_json::{Map, Value};
use std::cell::Cell;
use uuid::Uuid;

/// The only `$schema` value a root may carry.
pub const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";
/// Deepest value validation walks.
pub const MAX_VALUE_DEPTH: u32 = 64;
/// Deepest schema nesting validation follows.
pub const MAX_SCHEMA_DEPTH: u32 = 32;
/// Most node checks one validation makes; every `oneOf` / `anyOf` branch counts.
pub const MAX_NODE_CHECKS: u32 = 50_000;
const TOO_COMPLEX: &str = "the arguments or the schema are too complex to check";

/// How far one validation has gone.
#[derive(Clone, Copy)]
struct Depth {
    schema: u32,
    value: u32,
}

/// The shared node counter of one validation.
struct Walk {
    nodes: Cell<u32>,
}

/// Every keyword a schema may use: the constraints implemented below, then the annotations
/// (`description`, `default`, `title`) that constrain nothing.
pub const SUPPORTED_KEYWORDS: &[&str] = &[
    "type",
    "required",
    "properties",
    "additionalProperties",
    "enum",
    "const",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "items",
    "pattern",
    "format",
    "oneOf",
    "anyOf",
    "not",
    "description",
    "default",
    "title",
];

/// The `format` values with a check.
pub const SUPPORTED_FORMATS: &[&str] = &["uuid", "email", "uri", "date", "date-time"];

/// The check that implements one `pattern`.
pub type PatternCheck = fn(&str) -> bool;

/// The `pattern` values the registry uses, each with the check that implements it.
pub const KNOWN_PATTERNS: &[(&str, PatternCheck)] = &[
    (
        r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$",
        is_lower_uuid,
    ),
    (
        r"^(PROP-)?[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$",
        is_proposal_id,
    ),
    (r"^[A-Za-z0-9]+-[0-9]+$", is_work_item_identifier),
    (r"^[a-z_]+(\.[a-z_]+)+$", is_dotted_tool_name),
];

fn is_email(text: &str) -> bool {
    text.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && !text.chars().any(|c| c.is_whitespace() || c.is_control())
            && text.matches('@').count() == 1
    })
}

fn is_uri(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && !rest.is_empty()
            && !text.chars().any(|c| c.is_whitespace() || c.is_control())
    })
}

fn is_date(text: &str) -> bool {
    let parts = text.split('-').collect::<Vec<_>>();
    matches!(parts.as_slice(), [year, month, day]
        if year.len() == 4 && month.len() == 2 && day.len() == 2
            && parts.iter().all(|part| part.chars().all(|c| c.is_ascii_digit()))
            && matches!(month.parse::<u32>(), Ok(1..=12))
            && matches!(day.parse::<u32>(), Ok(1..=31)))
}

fn is_date_time(text: &str) -> bool {
    text.split_once(['T', 't']).is_some_and(|(date, time)| {
        is_date(date) && crate::timefmt::parse_rfc3339_ms(&format!("{date}T{time}")).is_some()
    }) || text.split_once(['T', 't']).is_some_and(|(date, time)| {
        is_date(date)
            && time.len() >= 9
            && time.contains(':')
            && (time.ends_with(['Z', 'z']) || time.contains(['+', '-']))
    })
}

fn is_lower_uuid(text: &str) -> bool {
    is_uuid_shape(text, |c| matches!(c, '0'..='9' | 'a'..='f'))
}

fn is_proposal_id(text: &str) -> bool {
    let rest = text.strip_prefix("PROP-").unwrap_or(text);
    is_uuid_shape(rest, |c| c.is_ascii_hexdigit())
}

fn is_uuid_shape(text: &str, digit: impl Fn(char) -> bool) -> bool {
    let groups = text.split('-').collect::<Vec<_>>();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, length)| group.len() == length && group.chars().all(&digit))
}

fn is_work_item_identifier(text: &str) -> bool {
    text.split_once('-').is_some_and(|(key, number)| {
        !key.is_empty()
            && key.chars().all(|c| c.is_ascii_alphanumeric())
            && !number.is_empty()
            && number.chars().all(|c| c.is_ascii_digit())
    })
}

fn is_dotted_tool_name(text: &str) -> bool {
    let segments = text.split('.').collect::<Vec<_>>();
    segments.len() >= 2
        && segments
            .iter()
            .all(|segment| !segment.is_empty() && segment.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
}

/// Keywords used by `schema` (and every schema nested in it) that are not implemented, and
/// `pattern` values that have no check. Empty for a schema this module can enforce completely.
pub fn unsupported(schema: &Value) -> Vec<String> {
    let mut found = Vec::new();
    collect_unsupported(schema, "", &mut found);
    found
}

fn collect_unsupported(schema: &Value, path: &str, found: &mut Vec<String>) {
    let Some(object) = schema.as_object() else {
        found.push(format!("{path}: a schema must be an object"));
        return;
    };
    for (keyword, value) in object {
        if keyword == "$schema" && path.is_empty() {
            if value.as_str() != Some(DIALECT) {
                found.push(format!("/$schema: only {DIALECT} is supported"));
            }
            continue;
        }
        if !SUPPORTED_KEYWORDS.contains(&keyword.as_str()) {
            found.push(format!("{path}/{keyword}: unsupported keyword"));
            continue;
        }
        match keyword.as_str() {
            "pattern" => {
                if !value
                    .as_str()
                    .is_some_and(|pattern| KNOWN_PATTERNS.iter().any(|(known, _)| *known == pattern))
                {
                    found.push(format!("{path}/pattern: unsupported pattern {value}"));
                }
            }
            "format" => {
                if !value.as_str().is_some_and(|format| SUPPORTED_FORMATS.contains(&format)) {
                    found.push(format!("{path}/format: unsupported format {value}"));
                }
            }
            "properties" => match value.as_object() {
                Some(properties) => {
                    for (name, property) in properties {
                        collect_unsupported(property, &format!("{path}/properties/{name}"), found);
                    }
                }
                None => found.push(format!("{path}/properties: must be an object")),
            },
            "items" | "not" => collect_unsupported(value, &format!("{path}/{keyword}"), found),
            "additionalProperties" => {
                if value.is_object() {
                    collect_unsupported(value, &format!("{path}/additionalProperties"), found);
                } else if !value.is_boolean() {
                    found.push(format!("{path}/additionalProperties: must be a boolean or a schema"));
                }
            }
            "oneOf" | "anyOf" => match value.as_array() {
                Some(branches) => {
                    for (index, branch) in branches.iter().enumerate() {
                        collect_unsupported(branch, &format!("{path}/{keyword}/{index}"), found);
                    }
                }
                None => found.push(format!("{path}/{keyword}: must be an array of schemas")),
            },
            "required" => {
                if !value.as_array().is_some_and(|names| names.iter().all(Value::is_string)) {
                    found.push(format!("{path}/required: must be an array of names"));
                }
            }
            "type" => {
                let known = |name: &Value| {
                    name.as_str().is_some_and(|name| {
                        matches!(
                            name,
                            "object" | "array" | "string" | "boolean" | "null" | "integer" | "number"
                        )
                    })
                };
                let valid = match value {
                    Value::Array(names) => names.iter().all(known),
                    other => known(other),
                };
                if !valid {
                    found.push(format!("{path}/type: unknown type {value}"));
                }
            }
            "enum" => {
                if !value.is_array() {
                    found.push(format!("{path}/enum: must be an array"));
                }
            }
            "minLength" | "maxLength" | "minItems" | "maxItems" => {
                if value.as_u64().is_none() {
                    found.push(format!("{path}/{keyword}: must be a non-negative integer"));
                }
            }
            "minimum" | "maximum" if !value.is_number() => {
                found.push(format!("{path}/{keyword}: must be a number"));
            }
            _ => {}
        }
    }
}

/// Checks `value` against `schema`; the error names the first violation with its location.
pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    if let Some(problem) = unsupported(schema).into_iter().next() {
        return Err(format!("the tool's schema cannot be enforced ({problem})"));
    }
    let walk = Walk { nodes: Cell::new(0) };
    check(schema, value, "arguments", &walk, Depth { schema: 0, value: 0 })
}

fn check(schema: &Value, value: &Value, at: &str, walk: &Walk, depth: Depth) -> Result<(), String> {
    let nodes = walk.nodes.get().saturating_add(1);
    walk.nodes.set(nodes);
    if nodes > MAX_NODE_CHECKS || depth.schema > MAX_SCHEMA_DEPTH || depth.value > MAX_VALUE_DEPTH {
        return Err(format!("{at}: {TOO_COMPLEX}"));
    }
    // A combinator swallows the failure of a branch; once the budget is gone the honest answer is
    // "too complex", not "no branch matched".
    check_node(schema, value, at, walk, depth).map_err(|error| {
        if walk.nodes.get() > MAX_NODE_CHECKS {
            format!("{at}: {TOO_COMPLEX}")
        } else {
            error
        }
    })
}

fn check_node(schema: &Value, value: &Value, at: &str, walk: &Walk, depth: Depth) -> Result<(), String> {
    let Some(schema) = schema.as_object() else {
        return Ok(());
    };
    if let Some(expected) = schema.get("type") {
        check_type(expected, value, at)?;
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array)
        && !options.contains(value)
    {
        return Err(format!("{at} must be one of {}", join_values(options)));
    }
    if let Some(expected) = schema.get("const")
        && expected != value
    {
        return Err(format!("{at} must be {expected}"));
    }
    check_number(schema, value, at)?;
    check_string(schema, value, at)?;
    check_array(schema, value, at, walk, depth)?;
    if let Some(object) = value.as_object() {
        check_object(schema, object, at, walk, depth)?;
    }
    check_combinators(schema, value, at, walk, depth)
}

/// The depth of a child: one level deeper in the schema and in the value.
const fn deeper(depth: Depth) -> Depth {
    Depth {
        schema: depth.schema + 1,
        value: depth.value + 1,
    }
}

/// The depth of a combinator branch: deeper in the schema, same place in the value.
const fn branch(depth: Depth) -> Depth {
    Depth {
        schema: depth.schema + 1,
        value: depth.value,
    }
}

fn join_values(values: &[Value]) -> String {
    values.iter().map(Value::to_string).collect::<Vec<_>>().join(", ")
}

fn check_type(expected: &Value, value: &Value, at: &str) -> Result<(), String> {
    let matches = |name: &str| match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        _ => false,
    };
    let allowed = match expected {
        Value::String(name) => vec![name.as_str()],
        Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if allowed.iter().any(|name| matches(name)) {
        Ok(())
    } else {
        Err(format!("{at} must be of type {}", allowed.join(" or ")))
    }
}

fn check_number(schema: &Map<String, Value>, value: &Value, at: &str) -> Result<(), String> {
    let Some(number) = value.as_f64().filter(|_| value.is_number()) else {
        return Ok(());
    };
    if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
        && number < minimum
    {
        return Err(format!("{at} must be at least {minimum}"));
    }
    if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
        && number > maximum
    {
        return Err(format!("{at} must be at most {maximum}"));
    }
    Ok(())
}

fn check_string(schema: &Map<String, Value>, value: &Value, at: &str) -> Result<(), String> {
    let Some(text) = value.as_str() else {
        return Ok(());
    };
    let length = text.chars().count() as u64;
    if let Some(minimum) = schema.get("minLength").and_then(Value::as_u64)
        && length < minimum
    {
        return Err(format!("{at} must have at least {minimum} characters"));
    }
    if let Some(maximum) = schema.get("maxLength").and_then(Value::as_u64)
        && length > maximum
    {
        return Err(format!("{at} must have at most {maximum} characters"));
    }
    if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
        let accepted = KNOWN_PATTERNS
            .iter()
            .find(|(known, _)| *known == pattern)
            .is_some_and(|(_, matches)| matches(text));
        if !accepted {
            return Err(format!("{at} has the wrong format"));
        }
    }
    // The canonical 8-4-4-4-12 form only: the braced, urn and simple spellings denote the same id
    // but the policy chain refuses them, so the checker must not accept what the chain refuses.
    match schema.get("format").and_then(Value::as_str) {
        Some("uuid") if text.len() != 36 || Uuid::parse_str(text).is_err() => {
            return Err(format!("{at} must be a UUID"));
        }
        Some("email") if !is_email(text) => return Err(format!("{at} must be an email address")),
        Some("uri") if !is_uri(text) => return Err(format!("{at} must be a URI")),
        Some("date") if !is_date(text) => return Err(format!("{at} must be a date (YYYY-MM-DD)")),
        Some("date-time") if !is_date_time(text) => {
            return Err(format!("{at} must be a date and time (RFC 3339)"));
        }
        _ => {}
    }
    Ok(())
}

fn check_array(schema: &Map<String, Value>, value: &Value, at: &str, walk: &Walk, depth: Depth) -> Result<(), String> {
    let Some(items) = value.as_array() else {
        return Ok(());
    };
    let length = items.len() as u64;
    if let Some(minimum) = schema.get("minItems").and_then(Value::as_u64)
        && length < minimum
    {
        return Err(format!("{at} must have at least {minimum} items"));
    }
    if let Some(maximum) = schema.get("maxItems").and_then(Value::as_u64)
        && length > maximum
    {
        return Err(format!("{at} must have at most {maximum} items"));
    }
    if let Some(item_schema) = schema.get("items") {
        for (index, item) in items.iter().enumerate() {
            check(item_schema, item, &format!("{at}[{index}]"), walk, deeper(depth))?;
        }
    }
    Ok(())
}

fn check_object(
    schema: &Map<String, Value>,
    object: &Map<String, Value>,
    at: &str,
    walk: &Walk,
    depth: Depth,
) -> Result<(), String> {
    let properties = schema.get("properties").and_then(Value::as_object);
    for name in schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        // Keep null-as-absent for legacy shapes unless the property explicitly declares null.
        let accepts_null = properties
            .and_then(|props| props.get(name))
            .and_then(|property| property.get("type"))
            .is_some_and(|ty| ty == "null" || ty.as_array().is_some_and(|types| types.iter().any(|v| v == "null")));
        if object.get(name).is_none_or(|value| value.is_null() && !accepts_null) {
            return Err(format!("{at}.{name} is required"));
        }
    }
    let required = |name: &str| {
        schema
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|names| names.iter().any(|candidate| candidate.as_str() == Some(name)))
    };
    for (name, value) in object {
        let declared = properties.and_then(|properties| properties.get(name));
        match (declared, schema.get("additionalProperties")) {
            // An optional argument sent as null is "not given", as the tools have always read it.
            (Some(_), _) if value.is_null() && !required(name) => {}
            (Some(property), _) => check(property, value, &format!("{at}.{name}"), walk, deeper(depth))?,
            (None, Some(Value::Bool(false))) => return Err(format!("{at}.{name} is not an argument of this tool")),
            (None, Some(extra @ Value::Object(_))) => {
                check(extra, value, &format!("{at}.{name}"), walk, deeper(depth))?;
            }
            (None, _) => {}
        }
    }
    Ok(())
}

fn check_combinators(
    schema: &Map<String, Value>,
    value: &Value,
    at: &str,
    walk: &Walk,
    depth: Depth,
) -> Result<(), String> {
    if let Some(branches) = schema.get("oneOf").and_then(Value::as_array) {
        let passing = branches
            .iter()
            .filter(|candidate| check(candidate, value, at, walk, branch(depth)).is_ok())
            .count();
        if passing != 1 {
            return Err(format!("{at} must match exactly one of the allowed argument shapes"));
        }
    }
    if let Some(branches) = schema.get("anyOf").and_then(Value::as_array)
        && !branches
            .iter()
            .any(|candidate| check(candidate, value, at, walk, branch(depth)).is_ok())
    {
        return Err(format!("{at} must match one of the allowed argument shapes"));
    }
    if let Some(inner) = schema.get("not")
        && check(inner, value, at, walk, branch(depth)).is_ok()
    {
        return Err(format!("{at} must not match the excluded argument shape"));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    fn accepts(schema: &Value, value: &Value) -> bool {
        validate(schema, value).is_ok()
    }

    #[test]
    fn types_required_and_additional_properties() {
        let schema = json!({
            "type": "object", "additionalProperties": false, "required": ["id"],
            "properties": { "id": { "type": "string" }, "n": { "type": "integer", "minimum": 1, "maximum": 5 } }
        });
        assert!(accepts(&schema, &json!({ "id": "x", "n": 3 })));
        assert!(
            accepts(&schema, &json!({ "id": "x", "n": null })),
            "an optional null is not given"
        );
        assert!(!accepts(&schema, &json!({ "n": 3 })), "required");
        assert!(!accepts(&schema, &json!({ "id": null })), "a required null is missing");
        assert!(!accepts(&schema, &json!({ "id": "x", "extra": 1 })), "additional");
        assert!(!accepts(&schema, &json!({ "id": 1 })), "type");
        assert!(!accepts(&schema, &json!({ "id": "x", "n": 6 })), "maximum");
        assert!(!accepts(&schema, &json!({ "id": "x", "n": 1.5 })), "integer");
        assert!(!accepts(&schema, &json!([])), "object");
    }

    #[test]
    fn strings_arrays_enums_constants_and_formats() {
        let schema = json!({
            "type": "object",
            "properties": {
                "s": { "type": "string", "minLength": 2, "maxLength": 3 },
                "a": { "type": "array", "minItems": 1, "maxItems": 2, "items": { "type": "string", "enum": ["x", "y"] } },
                "c": { "const": true },
                "u": { "type": "string", "format": "uuid" },
                "p": { "type": "string", "pattern": "^[A-Za-z0-9]+-[0-9]+$" }
            }
        });
        assert!(accepts(
            &schema,
            &json!({ "s": "ab", "a": ["x"], "c": true, "p": "PRX-42" })
        ));
        assert!(!accepts(&schema, &json!({ "s": "a" })));
        assert!(!accepts(&schema, &json!({ "s": "abcd" })));
        assert!(!accepts(&schema, &json!({ "a": [] })));
        assert!(!accepts(&schema, &json!({ "a": ["x", "y", "x"] })));
        assert!(!accepts(&schema, &json!({ "a": ["z"] })));
        assert!(!accepts(&schema, &json!({ "c": false })));
        assert!(!accepts(&schema, &json!({ "u": "not-a-uuid" })));
        assert!(accepts(
            &schema,
            &json!({ "u": "11111111-1111-4111-8111-111111111111" })
        ));
        assert!(!accepts(&schema, &json!({ "p": "PRX42" })));
        assert!(!accepts(&schema, &json!({ "p": "../x-1" })));
    }

    #[test]
    fn one_of_any_of_and_not() {
        let schema = json!({
            "type": "object",
            "oneOf": [
                { "required": ["a"], "not": { "required": ["b"] } },
                { "required": ["b"], "not": { "required": ["a"] } }
            ],
            "anyOf": [{ "required": ["a"] }, { "required": ["b"] }]
        });
        assert!(accepts(&schema, &json!({ "a": 1 })));
        assert!(accepts(&schema, &json!({ "b": 1 })));
        assert!(!accepts(&schema, &json!({ "a": 1, "b": 1 })));
        assert!(!accepts(&schema, &json!({})));
    }

    #[test]
    fn the_dialect_is_2020_12_and_references_are_refused() {
        assert!(unsupported(&json!({ "$schema": DIALECT, "type": "object" })).is_empty());
        assert!(!unsupported(&json!({ "$schema": "http://json-schema.org/draft-07/schema#" })).is_empty());
        assert!(
            !unsupported(&json!({ "type": "object", "properties": { "a": { "$schema": DIALECT } } })).is_empty(),
            "$schema is for the root only"
        );
        for keyword in [
            "$ref",
            "$defs",
            "$id",
            "$anchor",
            "$dynamicRef",
            "$dynamicAnchor",
            "definitions",
        ] {
            let schema = json!({ "type": "object", "properties": { "a": { keyword: "x" } } });
            assert!(!unsupported(&schema).is_empty(), "{keyword}");
        }
        // Array-form `items` is the draft-07 tuple syntax, not a 2020-12 schema.
        assert!(!unsupported(&json!({ "type": "array", "items": [{ "type": "string" }] })).is_empty());
    }

    #[test]
    fn no_schema_of_the_surface_uses_a_reference_or_a_foreign_dialect() {
        fn walk(value: &Value, at: &str, problems: &mut Vec<String>) {
            match value {
                Value::Object(map) => {
                    for (key, child) in map {
                        if matches!(
                            key.as_str(),
                            "$ref" | "$defs" | "$id" | "$anchor" | "$dynamicRef" | "definitions"
                        ) || (key == "$schema" && child.as_str() != Some(DIALECT))
                        {
                            problems.push(format!("{at}/{key}"));
                        }
                        walk(child, &format!("{at}/{key}"), problems);
                    }
                }
                Value::Array(items) => {
                    for (index, child) in items.iter().enumerate() {
                        walk(child, &format!("{at}/{index}"), problems);
                    }
                }
                _ => {}
            }
        }
        let mut problems = Vec::new();
        for tool in crate::tools::get_all_tool_definitions()
            .into_iter()
            .chain(crate::tools::entry::definitions())
        {
            walk(&tool.input_schema, &tool.name, &mut problems);
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// `depth` nested single-property objects, as a schema and as a value that satisfies it.
    fn nested(depth: usize) -> (Value, Value) {
        let mut schema = json!({ "type": "string" });
        let mut value = json!("x");
        for _ in 0..depth {
            schema = json!({ "type": "object", "properties": { "a": schema } });
            value = json!({ "a": value });
        }
        (schema, value)
    }

    #[test]
    fn deep_schemas_exceed_the_budget() {
        let (schema, value) = nested(20);
        assert!(validate(&schema, &value).is_ok());
        let (schema, value) = nested(40);
        let err = validate(&schema, &value).expect_err("schema depth");
        assert!(err.contains("too complex"), "{err}");
    }

    #[test]
    fn many_branches_exceed_the_node_budget() {
        let mut branches = vec![json!({ "type": "string" }); 59];
        branches.push(json!({ "type": "object" }));
        let schema = json!({ "type": "array", "items": { "anyOf": branches } });
        let small = Value::Array((0..10).map(|_| json!({})).collect());
        assert!(validate(&schema, &small).is_ok());
        let large = Value::Array((0..1_000).map(|_| json!({})).collect());
        let err = validate(&schema, &large).expect_err("node budget");
        assert!(err.contains("too complex"), "{err}");
    }

    #[test]
    fn the_string_formats_are_checked() {
        let accepts_format =
            |format: &str, text: &str| validate(&json!({ "type": "string", "format": format }), &json!(text)).is_ok();
        assert!(accepts_format("email", "a@b.example"));
        assert!(!accepts_format("email", "a@b"));
        assert!(!accepts_format("email", "a b@c.example"));
        assert!(accepts_format("uri", "https://x.example/p"));
        assert!(!accepts_format("uri", "no scheme"));
        assert!(accepts_format("date", "2026-12-01"));
        assert!(!accepts_format("date", "2026-13-01"));
        assert!(!accepts_format("date", "12/01/2026"));
        assert!(accepts_format("date-time", "2026-12-01T10:30:00Z"));
        assert!(accepts_format("date-time", "2026-12-01T10:30:00+02:00"));
        assert!(!accepts_format("date-time", "2026-12-01"));
        assert!(!accepts_format("date-time", "tomorrow"));
    }

    #[test]
    fn an_unsupported_keyword_or_pattern_fails_closed() {
        for schema in [
            json!({ "type": "object", "patternProperties": {} }),
            json!({ "type": "object", "properties": { "a": { "type": "string", "pattern": "^x$" } } }),
            json!({ "type": "string", "format": "ipv4" }),
            json!({ "type": "object", "properties": { "a": { "$ref": "#/x" } } }),
            json!({ "allOf": [] }),
        ] {
            assert!(!unsupported(&schema).is_empty(), "{schema}");
            assert!(validate(&schema, &json!({})).is_err(), "{schema}");
        }
    }

    /// A `uuid` format is the canonical 8-4-4-4-12 form, like the policy chain reads it: the braced,
    /// `urn:` and 32 digit spellings denote the same id but are refused by the chain, so the checker
    /// refuses them too instead of disagreeing with it.
    #[test]
    fn a_uuid_format_is_the_canonical_hyphenated_form() {
        let schema = json!({ "type": "string", "format": "uuid" });
        for good in [
            "11111111-1111-4111-8111-111111111111",
            "AAAAAAAA-1111-4111-8111-111111111111",
        ] {
            assert!(accepts(&schema, &json!(good)), "{good}");
        }
        for bad in [
            "{11111111-1111-4111-8111-111111111111}",
            "urn:uuid:11111111-1111-4111-8111-111111111111",
            "11111111111141118111111111111111",
            " 11111111-1111-4111-8111-111111111111",
            "11111111-1111-4111-8111-11111111111",
        ] {
            assert!(!accepts(&schema, &json!(bad)), "{bad}");
        }
    }

    /// A schema whose keyword values are malformed is not enforceable: `properties` that is not an
    /// object would otherwise be skipped, leaving an open schema where a closed one was meant.
    #[test]
    fn malformed_keyword_values_are_unsupported() {
        for schema in [
            json!({ "type": "object", "properties": [] }),
            json!({ "type": "object", "properties": { "a": 1 } }),
            json!({ "type": "object", "required": "a" }),
            json!({ "type": "object", "required": [1] }),
            json!({ "type": "nonsense" }),
            json!({ "type": ["string", 5] }),
            json!({ "type": "object", "additionalProperties": "no" }),
            json!({ "enum": "a" }),
            json!({ "type": "string", "minLength": "1" }),
            json!({ "type": "array", "items": [] }),
            json!({ "oneOf": {} }),
            json!({ "oneOf": [1] }),
        ] {
            assert!(!unsupported(&schema).is_empty(), "{schema}");
            assert!(validate(&schema, &json!({})).is_err(), "{schema}");
        }
        for schema in [
            json!({ "type": ["object", "null"], "properties": {}, "required": [], "additionalProperties": true }),
            json!({ "type": "string", "minLength": 1, "maxLength": 3, "enum": ["a"] }),
        ] {
            assert!(unsupported(&schema).is_empty(), "{schema}");
        }
    }

    #[test]
    fn the_known_patterns_match_their_regular_expressions() {
        let lower = KNOWN_PATTERNS[0].1;
        assert!(lower("11111111-1111-4111-8111-111111111111"));
        assert!(!lower("11111111-1111-4111-8111-11111111111G"));
        assert!(!lower("AAAAAAAA-1111-4111-8111-111111111111"));
        assert!(!lower("11111111-1111-4111-8111-1111111111111"));
        let proposal = KNOWN_PATTERNS[1].1;
        assert!(proposal("PROP-AAAAAAAA-1111-4111-8111-111111111111"));
        assert!(proposal("aaaaaaaa-1111-4111-8111-111111111111"));
        assert!(!proposal("PROP-PROP-aaaaaaaa-1111-4111-8111-111111111111"));
        let identifier = KNOWN_PATTERNS[2].1;
        assert!(identifier("PRX-42") && identifier("a1-0"));
        assert!(!identifier("PRX-") && !identifier("-1") && !identifier("PRX-4-2") && !identifier("PR_X-1"));
        let dotted = KNOWN_PATTERNS[3].1;
        assert!(dotted("work_items.update") && dotted("a.b.c"));
        assert!(!dotted("sylvode_read") && !dotted("a..b") && !dotted(".a") && !dotted("a.B") && !dotted("a.b-c"));
    }
}
