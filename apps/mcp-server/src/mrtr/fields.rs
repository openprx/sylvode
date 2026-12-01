//! R2: a `form_records.create` the API refused because required fields are missing is answered with
//! a form elicitation for exactly those fields, and retried with the answers merged in.
//!
//! Nothing is written before the retry: the API refused the first call, so no record exists and no
//! duplicate is possible.

use super::state::Verified;
use super::{Answer, CallContext, Env, Flow, Gate, Outcome, Proceed, Reason, form_request, refused, state};
use crate::protocol::{CallToolResult, JsonRpcError, ToolOutcome};
use crate::tools::schema_check;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

pub const TOOL: &str = "form_records.create";
const KEY: &str = "sv_fields";
const MAX_FIELDS: usize = 10;
const MAX_TEXT: usize = 200;
const REFUSAL_MARKER: &str = "validation failed: ";

/// The keys of a coded `validation_failed` refusal whose every item is `required`, or `None` when
/// the text is anything else (another code, a truncated list, no list at all).
fn missing_required(text: &str) -> Option<Vec<String>> {
    let items = text.split_once(REFUSAL_MARKER)?.1.lines().next()?;
    let mut keys = Vec::new();
    for item in items.split(", ") {
        let (key, code) = item.trim().split_once(" (")?;
        if code.trim_end_matches(')') != "required" || key.is_empty() || key.len() > 64 {
            return None;
        }
        if !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return None;
        }
        if !keys.iter().any(|known| known == key) {
            keys.push(key.to_string());
        }
    }
    (!keys.is_empty()).then_some(keys)
}

fn cut(text: &str) -> String {
    crate::server::sanitize_for_error(text).chars().take(MAX_TEXT).collect()
}

/// One elicitable field: the property of the flat schema, the label, and whether the value goes to
/// the API as a decimal string.
struct Elicitable {
    property: Value,
    label: String,
    decimal_string: bool,
}

/// The elicitation primitive of one form field, or `None` when its type cannot be asked for in a
/// form (json, relation, blobs, multi choice, secret, formula, amount and everything else).
fn elicitable(field: &Value) -> Option<(String, Elicitable)> {
    let key = field.get("key")?.as_str()?.to_string();
    let kind = field.get("type").and_then(Value::as_str).unwrap_or("text");
    let label = cut(field.get("label").and_then(Value::as_str).unwrap_or(&key));
    let mut property = Map::new();
    let mut decimal_string = false;
    match kind {
        "text" | "textarea" | "phone" => {
            property.insert("type".into(), json!("string"));
            if let Some(max) = field
                .get("max_length")
                .and_then(Value::as_u64)
                .filter(|max| (1..=100_000).contains(max))
            {
                property.insert("maxLength".into(), json!(max));
            }
        }
        "email" => {
            property.insert("type".into(), json!("string"));
            property.insert("format".into(), json!("email"));
        }
        "url" => {
            property.insert("type".into(), json!("string"));
            property.insert("format".into(), json!("uri"));
        }
        "number" => {
            property.insert("type".into(), json!("number"));
            decimal_string = true;
        }
        "integer" => {
            property.insert("type".into(), json!("integer"));
        }
        "boolean" => {
            property.insert("type".into(), json!("boolean"));
        }
        "date" => {
            property.insert("type".into(), json!("string"));
            property.insert("format".into(), json!("date"));
        }
        "datetime" => {
            property.insert("type".into(), json!("string"));
            property.insert("format".into(), json!("date-time"));
        }
        "single_select" => {
            let options = field
                .get("options")
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter(|option| option.is_string())
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .filter(|options| !options.is_empty() && options.len() <= 100)?;
            property.insert("type".into(), json!("string"));
            property.insert("enum".into(), Value::Array(options));
        }
        _ => return None,
    }
    property.insert("title".into(), json!(label));
    if let Some(help) = field
        .get("help")
        .or_else(|| field.get("description"))
        .and_then(Value::as_str)
    {
        property.insert("description".into(), json!(cut(help)));
    }
    Some((
        key,
        Elicitable {
            property: Value::Object(property),
            label,
            decimal_string,
        },
    ))
}

/// The fields of `form_id`, as the caller sees them.
pub(super) async fn read_fields(env: &Env<'_>, form_id: &str) -> Option<Vec<Value>> {
    let form = env.client.get_form(form_id).await.ok()?;
    let data = form.get("data")?;
    data.pointer("/schema/fields")
        .or_else(|| data.get("fields"))
        .and_then(Value::as_array)
        .cloned()
}

/// The flat schema for `keys`, with the elicitable description of each; `None` when any key is
/// missing from the form or cannot be elicited.
fn build(keys: &[String], fields: &[Value]) -> Option<(Value, Vec<(String, Elicitable)>)> {
    if keys.is_empty() || keys.len() > MAX_FIELDS {
        return None;
    }
    let mut properties = Map::new();
    let mut asked = Vec::new();
    for key in keys {
        let field = fields
            .iter()
            .find(|field| field.get("key").and_then(Value::as_str) == Some(key))?;
        let (key, description) = elicitable(field)?;
        properties.insert(key.clone(), description.property.clone());
        asked.push((key, description));
    }
    let schema = json!({ "type": "object", "properties": properties, "required": keys });
    Some((schema, asked))
}

fn labels(asked: &[(String, Elicitable)]) -> String {
    asked
        .iter()
        .map(|(_, e)| e.label.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

async fn ask_for(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    original: &Value,
    keys: &[String],
    carried: &Map<String, Value>,
    schema: &Value,
    asked: &[(String, Elicitable)],
) -> Outcome {
    let message = format!("More information is needed to create the record: {}.", labels(asked));
    super::ask(
        ctx,
        env,
        TOOL,
        original,
        Flow {
            reason: Reason::Fields,
            key: KEY,
            mode: "form",
            request: form_request(&message, schema),
            data: json!({ "keys": keys, "values": carried }),
            ttl_ms: state::TTL_FIELDS_MS,
        },
    )
    .await
}

/// After the tool ran and the API refused the create: ask for the missing fields when that is the
/// whole reason. Otherwise the refusal is the answer, as without this flow.
pub(super) async fn after(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    original: &Value,
    executed: &Value,
    result: CallToolResult,
) -> Outcome {
    let Some(keys) = super::first_text(&result).and_then(missing_required) else {
        return Ok(ToolOutcome::Complete(result));
    };
    let supplied = executed.get("values").and_then(Value::as_object);
    if keys
        .iter()
        .any(|key| supplied.is_some_and(|values| values.get(key).is_some_and(|value| !value.is_null())))
    {
        return Ok(ToolOutcome::Complete(result));
    }
    let Some(form_id) = executed.get("form_id").and_then(Value::as_str) else {
        return Ok(ToolOutcome::Complete(result));
    };
    let Some(fields) = read_fields(env, form_id).await else {
        return Ok(ToolOutcome::Complete(result));
    };
    let Some((schema, asked)) = build(&keys, &fields) else {
        return Ok(ToolOutcome::Complete(result));
    };
    // What earlier rounds of this call supplied travels in the sealed state: the client sends only
    // the latest answers back.
    let first_round = original.get("values").and_then(Value::as_object);
    let carried = supplied
        .map(|values| {
            values
                .iter()
                .filter(|(key, _)| !first_round.is_some_and(|first| first.contains_key(*key)))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<Map<_, _>>()
        })
        .unwrap_or_default();
    // A state too large to seal leaves the refusal as the answer, as without this flow.
    ask_for(ctx, env, original, &keys, &carried, &schema, &asked)
        .await
        .or(Ok(ToolOutcome::Complete(result)))
}

/// The retry of a valid fields state.
pub(super) async fn retry(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    args: Value,
    verified: &Verified,
) -> Result<Gate, JsonRpcError> {
    let keys = verified
        .data
        .get("keys")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter_map(|key| key.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let carried = verified
        .data
        .get("values")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let proceed_unchanged = |args: Value| {
        Ok(Gate::Proceed(Box::new(Proceed {
            arguments: args,
            plan: None,
            merged: Vec::new(),
        })))
    };
    let Some(form_id) = args.get("form_id").and_then(Value::as_str) else {
        return proceed_unchanged(args);
    };
    let Some(fields) = read_fields(env, form_id).await else {
        return proceed_unchanged(args);
    };
    let Some((schema, asked)) = build(&keys, &fields) else {
        return proceed_unchanged(args);
    };
    match ctx.answer(KEY) {
        Answer::Accept(content) => {
            let mut strict = schema.clone();
            if let Some(fields) = strict.as_object_mut() {
                fields.insert("additionalProperties".into(), json!(false));
            }
            if schema_check::validate(&strict, &content).is_err() {
                return ask_for(ctx, env, &args, &keys, &carried, &schema, &asked)
                    .await
                    .map(Gate::Done);
            }
            let mut merged_args = args;
            let mut applied = Vec::new();
            let mut values = merged_args
                .get("values")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let decimal: BTreeSet<&str> = asked
                .iter()
                .filter(|(_, e)| e.decimal_string)
                .map(|(key, _)| key.as_str())
                .collect();
            let answers = content.as_object().cloned().unwrap_or_default();
            for (key, value) in carried.iter().chain(answers.iter()) {
                // The caller's own values win; an answer never overrides what the call already says.
                if values.get(key).is_some_and(|existing| !existing.is_null()) {
                    continue;
                }
                let value = match (value, decimal.contains(key.as_str())) {
                    (Value::Number(number), true) => Value::String(number.to_string()),
                    _ => value.clone(),
                };
                values.insert(key.clone(), value);
                if answers.contains_key(key) {
                    applied.push(key.clone());
                }
            }
            if let Some(object) = merged_args.as_object_mut() {
                object.insert("values".into(), Value::Object(values));
            }
            Ok(Gate::Proceed(Box::new(Proceed {
                arguments: merged_args,
                plan: None,
                merged: applied,
            })))
        }
        Answer::Decline | Answer::Cancel => Ok(Gate::Done(refused(&format!(
            "The record was not created: the person did not provide {}.",
            labels(&asked)
        )))),
        Answer::Malformed | Answer::Missing => ask_for(ctx, env, &args, &keys, &carried, &schema, &asked)
            .await
            .map(Gate::Done),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pure_required_refusal_is_read() {
        let text = "Error: API error 400 from /api/v1/forms/x/records: validation failed: company (required), phone (required)";
        assert_eq!(
            missing_required(text),
            Some(vec!["company".to_string(), "phone".to_string()])
        );
        assert_eq!(
            missing_required("validation failed: company (required), n (type)"),
            None
        );
        assert_eq!(missing_required("Error: boom"), None);
        assert_eq!(missing_required("validation failed: "), None);
        assert_eq!(missing_required("validation failed: a b (required)"), None);
    }

    #[test]
    fn field_types_map_to_primitives() {
        let check = |field: Value| elicitable(&field).map(|(_, e)| e.property);
        assert_eq!(
            check(json!({"key": "a", "type": "text", "label": "A"})).and_then(|p| p.get("type").cloned()),
            Some(json!("string"))
        );
        assert_eq!(
            check(json!({"key": "a", "type": "email"})).and_then(|p| p.get("format").cloned()),
            Some(json!("email"))
        );
        assert_eq!(
            check(json!({"key": "a", "type": "integer"})).and_then(|p| p.get("type").cloned()),
            Some(json!("integer"))
        );
        assert_eq!(
            check(json!({"key": "a", "type": "date"})).and_then(|p| p.get("format").cloned()),
            Some(json!("date"))
        );
        assert_eq!(
            check(json!({"key": "a", "type": "single_select", "options": ["x", "y"]}))
                .and_then(|p| p.get("enum").cloned()),
            Some(json!(["x", "y"]))
        );
        for kind in [
            "secret",
            "multi_select",
            "amount",
            "formula",
            "relation",
            "attachment",
            "child_table",
            "image",
        ] {
            assert!(check(json!({"key": "a", "type": kind})).is_none(), "{kind}");
        }
        assert!(check(json!({"key": "a", "type": "single_select"})).is_none());
    }

    #[test]
    fn at_most_ten_fields_are_asked() {
        let fields = (0..11)
            .map(|i| json!({"key": format!("f{i}"), "type": "text"}))
            .collect::<Vec<_>>();
        let keys = (0..11).map(|i| format!("f{i}")).collect::<Vec<_>>();
        assert!(build(&keys, &fields).is_none());
        assert!(build(&keys[..10], &fields).is_some());
        assert!(build(&["missing".to_string()], &fields).is_none());
    }
}
