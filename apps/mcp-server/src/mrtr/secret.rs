//! R3: secret form fields are entered by a person on the record page in Sylvode (URL elicitation),
//! never through the assistant: the spec forbids asking for secrets in form mode, and a value typed
//! into the client would pass through the model and the client's logs.
//!
//! `secret_entry` on `form_records.create` / `form_records.update` names the secret fields the
//! person fills in. The capability is checked before any write. The first call saves the record
//! without those fields and answers with the URL; the retry never writes: it reads the record's
//! secret markers (set or not) and answers `complete` once all are set.

use super::state::Verified;
use super::{Answer, CallContext, Env, Flow, Gate, Outcome, Proceed, Reason, refused, state, url_request};
use crate::protocol::{CallToolResult, JsonRpcError, ToolOutcome};
use serde_json::{Map, Value, json};
use uuid::Uuid;

const KEY: &str = "sv_secret";
const MAX_KEYS: usize = 5;
const UNAVAILABLE: &str = "secret_entry needs a client that can open a Sylvode page; create the record without it and ask a \
person to enter the secret fields on the record page.";

/// What the first call decided, carried to the answer after the write.
#[derive(Debug, Clone)]
pub(super) struct Plan {
    keys: Vec<String>,
    labels: Vec<String>,
    /// Known before the write for an update; read from the created record otherwise.
    record_id: Option<String>,
    project_id: Option<String>,
}

pub(super) fn applies(name: &str) -> bool {
    matches!(name, "form_records.create" | "form_records.update")
}

fn entry_keys(args: &Value) -> Option<Vec<String>> {
    let items = args.get("secret_entry")?.as_array()?;
    if items.is_empty() || items.len() > MAX_KEYS {
        return None;
    }
    let mut keys = Vec::new();
    for item in items {
        let key = item.as_str().filter(|key| !key.is_empty() && key.len() <= 64)?;
        if !keys.iter().any(|known: &String| known == key) {
            keys.push(key.to_string());
        }
    }
    Some(keys)
}

/// The caller's arguments without `secret_entry`.
fn stripped(args: &Value) -> Value {
    let mut copy = args.clone();
    if let Some(object) = copy.as_object_mut() {
        object.remove("secret_entry");
    }
    copy
}

fn has_content(args: &Value) -> bool {
    let title_or_source = ["title", "source"]
        .iter()
        .any(|key| args.get(key).is_some_and(|value| !value.is_null()));
    let values = args
        .get("values")
        .and_then(Value::as_object)
        .is_some_and(|map| !map.is_empty());
    title_or_source || values
}

/// The page address of a record: built from `[server] public_url` and ids the API returned.
fn record_url(public_url: &str, workspace: &str, project: &str, record: &str) -> Option<String> {
    for id in [workspace, project, record] {
        Uuid::parse_str(id).ok()?;
    }
    Some(format!(
        "{}/workspace/{workspace}/projects/{project}/forms/records/{record}",
        public_url.trim_end_matches('/')
    ))
}

fn joined_labels(data: &Value) -> String {
    data.get("labels")
        .and_then(Value::as_array)
        .map(|labels| labels.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        .unwrap_or_default()
}

async fn prompt(ctx: &CallContext<'_>, env: &Env<'_>, name: &str, original: &Value, data: &Value) -> Outcome {
    let public_url = ctx.settings.public_url.as_deref().unwrap_or_default();
    let text = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
    let Some(url) = record_url(public_url, text("workspace_id"), text("project_id"), text("record_id")) else {
        return Ok(ToolOutcome::Complete(CallToolResult::error(
            "The record was saved, but its page address could not be determined; ask a person to enter the secret \
             fields on the record page.",
        )));
    };
    let message = format!(
        "Enter {} for record {} in Sylvode. The value does not pass through this assistant.",
        joined_labels(data),
        text("record_id")
    );
    super::ask(
        ctx,
        env,
        name,
        original,
        Flow {
            reason: Reason::Secret,
            key: KEY,
            mode: "url",
            request: url_request(&message, &url),
            data: data.clone(),
            ttl_ms: state::TTL_SECRET_MS,
        },
    )
    .await
}

async fn plan_data(env: &Env<'_>, plan: &Plan) -> Result<Value, JsonRpcError> {
    let workspace = env
        .client
        .workspace()
        .await
        .map_err(|_| JsonRpcError::internal_error("Could not determine the workspace"))?;
    Ok(json!({
        "workspace_id": workspace,
        "project_id": plan.project_id,
        "record_id": plan.record_id,
        "keys": plan.keys,
        "labels": plan.labels,
    }))
}

/// The preconditions of the first call, before any write.
pub(super) async fn first(ctx: &CallContext<'_>, env: &Env<'_>, name: &str, args: Value) -> Result<Gate, JsonRpcError> {
    if !ctx.modern || !ctx.settings.input_required {
        return Ok(Gate::Done(refused(UNAVAILABLE)));
    }
    if !ctx.caps.elicitation_url {
        return Err(JsonRpcError::missing_client_capability(
            &json!({ "elicitation": { "url": {} } }),
        ));
    }
    if ctx.ring().is_none() || ctx.settings.public_url.is_none() {
        return Ok(Gate::Done(refused(UNAVAILABLE)));
    }
    let Some(keys) = entry_keys(&args) else {
        return Ok(Gate::Done(refused(
            "secret_entry must list 1 to 5 distinct secret field keys of the form",
        )));
    };
    let creating = name == "form_records.create";
    if creating
        && args
            .get("idempotency_key")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Ok(Gate::Done(refused(
            "secret_entry on form_records.create needs an idempotency_key, so a retry can never create a second record",
        )));
    }
    let values = args.get("values").and_then(Value::as_object);
    if let Some(key) = keys
        .iter()
        .find(|key| values.is_some_and(|values| values.get(*key).is_some_and(|value| !value.is_null())))
    {
        return Ok(Gate::Done(refused(&format!(
            "'{}' is in secret_entry and in values; give a value or ask for entry, not both",
            crate::server::sanitize_for_error(key)
        ))));
    }
    // The form: named by the call for a create, by the record for an update.
    let mut record_id = None;
    let mut project_id = None;
    let form_id = if creating {
        args.get("form_id").and_then(Value::as_str).map(str::to_string)
    } else {
        let Some(record) = args.get("record_id").and_then(Value::as_str) else {
            return Ok(Gate::Done(refused("form_records.update needs a record_id")));
        };
        record_id = Some(record.to_string());
        match env.client.get_form_record(record).await {
            Ok(read) => {
                project_id = read
                    .pointer("/data/project_id")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                read.pointer("/data/form_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }
            Err(error) => return Ok(Gate::Done(refused(&error))),
        }
    };
    let fields = match &form_id {
        Some(form_id) => super::fields::read_fields(env, form_id).await,
        None => None,
    };
    let Some(fields) = fields else {
        return Ok(Gate::Done(refused("the form of this record could not be read")));
    };
    let mut labels = Vec::new();
    for key in &keys {
        let field = fields
            .iter()
            .find(|field| field.get("key").and_then(Value::as_str) == Some(key));
        let is_secret = field.is_some_and(|field| field.get("type").and_then(Value::as_str) == Some("secret"));
        if !is_secret {
            return Ok(Gate::Done(refused(&format!(
                "'{}' is not a secret field of this form",
                crate::server::sanitize_for_error(key)
            ))));
        }
        labels.push(
            field
                .and_then(|field| field.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(key)
                .chars()
                .take(64)
                .collect::<String>(),
        );
    }
    let plan = Plan {
        keys,
        labels,
        record_id,
        project_id,
    };
    let mut executed = stripped(&args);
    if creating && let Some(object) = executed.as_object_mut() {
        object.insert("deferred_secret_fields".to_owned(), json!(plan.keys));
    }
    if !creating && !has_content(&executed) {
        // Nothing to save besides the secrets: skip the empty write and ask at once.
        let data = plan_data(env, &plan).await?;
        return prompt(ctx, env, name, &args, &data).await.map(Gate::Done);
    }
    Ok(Gate::Proceed(Box::new(Proceed {
        arguments: executed,
        plan: Some(plan),
        merged: Vec::new(),
    })))
}

/// After the write: answer with the URL for the saved record.
pub(super) async fn after(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    name: &str,
    original: &Value,
    plan: &Plan,
    result: CallToolResult,
) -> Outcome {
    if result.is_error == Some(true) {
        return Ok(ToolOutcome::Complete(result));
    }
    let saved: Value = super::first_text(&result)
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    let mut plan = plan.clone();
    if plan.record_id.is_none() {
        plan.record_id = saved.pointer("/data/id").and_then(Value::as_str).map(str::to_string);
    }
    if plan.project_id.is_none() {
        plan.project_id = saved
            .pointer("/data/project_id")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    if plan.project_id.is_none()
        && let Some(record) = plan.record_id.as_deref()
        && let Ok(read) = env.client.get_form_record(record).await
    {
        plan.project_id = read
            .pointer("/data/project_id")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    let data = plan_data(env, &plan).await?;
    prompt(ctx, env, name, original, &data).await
}

/// The retry of a secret state: never writes; reads the markers.
pub(super) async fn retry(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    name: &str,
    args: &Value,
    verified: &Verified,
) -> Outcome {
    let data = &verified.data;
    let Some(record_id) = data.get("record_id").and_then(Value::as_str) else {
        return Err(super::invalid_state());
    };
    let keys = data
        .get("keys")
        .and_then(Value::as_array)
        .map(|keys| keys.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    let record = match env.client.get_form_record(record_id).await {
        Ok(record) => record,
        Err(error) => return Ok(ToolOutcome::Complete(CallToolResult::error(error))),
    };
    let markers = record
        .pointer("/data/secrets")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    let all_set = !keys.is_empty()
        && keys.iter().all(|key| {
            markers
                .get(*key)
                .and_then(|marker| marker.get("set"))
                .and_then(Value::as_bool)
                == Some(true)
        });
    if all_set {
        let text = serde_json::to_string_pretty(&record).unwrap_or_default();
        return Ok(ToolOutcome::Complete(CallToolResult::success(text)));
    }
    if matches!(ctx.answer(KEY), Answer::Decline | Answer::Cancel) {
        return Ok(refused(&format!(
            "The record was saved; {} were not entered.",
            joined_labels(data)
        )));
    }
    // No new prompt for a client that can no longer be asked (capability dropped, switch off).
    if !ctx.url_available() {
        return Ok(refused(&format!(
            "The record was saved; {} not entered yet.",
            joined_labels(data)
        )));
    }
    prompt(ctx, env, name, args, data).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_keys_are_bounded_and_distinct() {
        assert_eq!(
            entry_keys(&json!({"secret_entry": ["a", "a", "b"]})),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(entry_keys(&json!({"secret_entry": []})), None);
        assert_eq!(
            entry_keys(&json!({"secret_entry": ["a", "b", "c", "d", "e", "f"]})),
            None
        );
        assert_eq!(entry_keys(&json!({"secret_entry": [""]})), None);
        assert_eq!(entry_keys(&json!({"secret_entry": [1]})), None);
        assert_eq!(entry_keys(&json!({})), None);
    }

    #[test]
    fn the_url_is_built_from_the_public_url_and_uuids_only() {
        let id = |n: u128| Uuid::from_u128(n).to_string();
        let url = record_url("https://sv.example/", &id(1), &id(2), &id(3)).expect("url");
        assert_eq!(
            url,
            format!(
                "https://sv.example/workspace/{}/projects/{}/forms/records/{}",
                id(1),
                id(2),
                id(3)
            )
        );
        assert!(record_url("https://sv.example", "x/../y", &id(2), &id(3)).is_none());
        assert!(record_url("https://sv.example", &id(1), &id(2), "3?x=1").is_none());
    }

    #[test]
    fn an_update_with_nothing_to_save_has_no_content() {
        assert!(!has_content(&json!({"record_id": "r"})));
        assert!(!has_content(&json!({"record_id": "r", "values": {}})));
        assert!(has_content(&json!({"record_id": "r", "values": {"a": 1}})));
        assert!(has_content(&json!({"record_id": "r", "title": "t"})));
    }
}
