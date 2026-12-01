//! R1: the person confirms a destructive tool before it runs (form elicitation).
//!
//! The prompt is a human-in-the-loop aid on the client's screen, not an authorisation control: the
//! project agent policy and the API stay the authority, and the prompt is only issued after the
//! policy chain passed.

use super::{Answer, CallContext, Env, Flow, Gate, Proceed, Reason, form_request, refused, state};
use crate::protocol::JsonRpcError;
use crate::tools::catalog::{self, CONFIRM_TOOLS};
use serde_json::{Value, json};

const KEY: &str = "sv_confirm";
const NOT_CONFIRMED: &str = "The deletion was not confirmed; nothing was changed.";
const MAX_ID_LEN: usize = 64;

/// Whether the tool asks for a confirmation.
pub fn applies(name: &str) -> bool {
    CONFIRM_TOOLS.contains(&name)
}

/// The prompt text: the catalogue summary of the tool and the ids it was called with, sanitised.
fn message(name: &str, args: &Value) -> String {
    let summary = catalog::meta(name).map_or(name, |entry| entry.summary);
    let mut targets = Vec::new();
    if let Some(properties) = crate::tools::entry::registry_definition(name)
        .and_then(|definition| definition.input_schema.get("properties"))
        .and_then(Value::as_object)
    {
        for key in properties.keys() {
            if !(key.ends_with("_id") || key == "identifier") {
                continue;
            }
            if let Some(value) = args.get(key).and_then(Value::as_str) {
                let clean = crate::server::sanitize_for_error(value);
                targets.push(format!("{key}={}", clean.chars().take(MAX_ID_LEN).collect::<String>()));
            }
        }
    }
    if targets.is_empty() {
        format!("{summary}? This cannot be undone.")
    } else {
        format!("{summary} ({})? This cannot be undone.", targets.join(", "))
    }
}

/// The first answer: ask for the confirmation.
pub(super) async fn prompt(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    name: &str,
    args: &Value,
) -> Result<crate::protocol::ToolOutcome, JsonRpcError> {
    let schema = json!({
        "type": "object",
        "properties": { "confirm": { "type": "boolean", "title": "Delete permanently" } },
        "required": ["confirm"]
    });
    super::ask(
        ctx,
        env,
        name,
        args,
        Flow {
            reason: Reason::Confirm,
            key: KEY,
            mode: "form",
            request: form_request(&message(name, args), &schema),
            data: Value::Null,
            ttl_ms: state::TTL_CONFIRM_MS,
        },
    )
    .await
}

/// The retry of a valid confirm state.
pub(super) async fn retry(ctx: &CallContext<'_>, env: &Env<'_>, name: &str, args: Value) -> Result<Gate, JsonRpcError> {
    match ctx.answer(KEY) {
        Answer::Accept(content) => match content.get("confirm").and_then(Value::as_bool) {
            Some(true) => Ok(Gate::Proceed(Box::new(Proceed {
                arguments: args,
                plan: None,
                merged: Vec::new(),
            }))),
            Some(false) => Ok(Gate::Done(refused(NOT_CONFIRMED))),
            None => prompt(ctx, env, name, &args).await.map(Gate::Done),
        },
        Answer::Decline | Answer::Cancel => Ok(Gate::Done(refused(NOT_CONFIRMED))),
        Answer::Malformed | Answer::Missing => prompt(ctx, env, name, &args).await.map(Gate::Done),
    }
}
