//! Multi round-trip requests: the three flows that answer `input_required`, and the approval
//! outcome of a held write.
//!
//! * R1 [`confirm`]: confirmation of a destructive tool (form elicitation);
//! * R2 [`fields`]: missing required fields of `form_records.create` (form elicitation);
//! * R3 [`secret`]: entry of secret form fields on a Sylvode page (URL elicitation);
//! * [`approval`]: a write the API held for a workspace admin's approval.
//!
//! A flow is available only when the client declared the elicitation mode it needs on this very
//! request, the request is modern, and `[mcp] input_required` is on. Every flow runs after the policy
//! chain of `call_registry_tool`, so nobody is asked about a call the policy refuses.

pub mod approval;
mod confirm;
mod fields;
mod secret;
pub mod state;

use crate::client::SylvodeClient;
use crate::era::{ClientCaps, Era};
use crate::notes::RequestNotes;
use crate::oauth::DelegatedGrant;
use crate::protocol::{CallToolParams, CallToolResult, InputRequired, JsonRpcError, ToolOutcome};
use crate::sealed::KeyRing;
use crate::settings::Settings;
use serde_json::{Map, Value, json};
use state::{Binding, Checked, Reason, Verified};
use std::sync::Arc;

/// `inputResponses` bounds: keys, key length, serialised size.
const MAX_RESPONSE_KEYS: usize = 16;
const MAX_RESPONSE_KEY_LEN: usize = 64;
const MAX_RESPONSES_BYTES: usize = 64 * 1024;

/// What the client sent and declared for one `tools/call`, and the settings that apply to it.
pub struct CallContext<'a> {
    pub caps: ClientCaps,
    pub modern: bool,
    pub settings: Arc<Settings>,
    responses: Option<Map<String, Value>>,
    request_state: Option<String>,
    pub notes: &'a RequestNotes,
}

impl<'a> CallContext<'a> {
    /// The context of a caller outside the MCP protocol (CLI, tests): no capability, no state.
    pub fn plain(notes: &'a RequestNotes) -> Self {
        Self {
            caps: ClientCaps::default(),
            modern: false,
            settings: crate::settings::current(),
            responses: None,
            request_state: None,
            notes,
        }
    }

    /// The context of one request. The legacy era carries no MRTR fields: they are ignored. A modern
    /// `inputResponses` outside its bounds is `-32602`.
    pub fn for_request(era: &Era, params: &CallToolParams, notes: &'a RequestNotes) -> Result<Self, JsonRpcError> {
        let mut context = Self::plain(notes);
        if !era.is_modern() {
            return Ok(context);
        }
        context.modern = true;
        context.caps = era.caps();
        context.request_state.clone_from(&params.request_state);
        context.responses = match &params.input_responses {
            None | Some(Value::Null) => None,
            Some(Value::Object(map)) => {
                let too_big = map.len() > MAX_RESPONSE_KEYS
                    || map.keys().any(|key| key.len() > MAX_RESPONSE_KEY_LEN)
                    || serde_json::to_vec(map).map_or(usize::MAX, |bytes| bytes.len()) > MAX_RESPONSES_BYTES;
                if too_big {
                    return Err(JsonRpcError::invalid_params("inputResponses is outside its bounds"));
                }
                Some(map.clone())
            }
            Some(_) => return Err(JsonRpcError::invalid_params("inputResponses must be an object")),
        };
        Ok(context)
    }

    pub(crate) fn ring(&self) -> Option<&KeyRing> {
        self.settings.ring.as_ref()
    }

    /// Whether a form elicitation may be answered.
    pub fn form_available(&self) -> bool {
        self.modern && self.settings.input_required && self.caps.elicitation_form && self.ring().is_some()
    }

    /// Whether a URL elicitation may be answered.
    pub fn url_available(&self) -> bool {
        self.modern && self.settings.input_required && self.caps.elicitation_url && self.ring().is_some()
    }

    fn answer(&self, key: &str) -> Answer {
        let Some(response) = self.responses.as_ref().and_then(|map| map.get(key)) else {
            return Answer::Missing;
        };
        match response.get("action").and_then(Value::as_str) {
            Some("accept") => Answer::Accept(response.get("content").cloned().unwrap_or(Value::Null)),
            Some("decline") => Answer::Decline,
            Some("cancel") => Answer::Cancel,
            _ => Answer::Malformed,
        }
    }
}

/// One `inputResponses` entry.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Answer {
    Accept(Value),
    Decline,
    Cancel,
    Malformed,
    Missing,
}

/// What a flow needs to know about the caller.
pub struct Env<'a> {
    pub client: &'a SylvodeClient,
    pub grant: Option<&'a DelegatedGrant>,
    pub principal: &'a tokio::sync::OnceCell<String>,
}

impl Env<'_> {
    pub(crate) async fn principal(&self) -> Result<&str, JsonRpcError> {
        self.principal
            .get_or_try_init(|| crate::principal::resolve(self.client, self.grant))
            .await
            .map(String::as_str)
            .map_err(|_| JsonRpcError::internal_error("Could not identify the caller"))
    }
}

/// What a gate decided before the tool runs.
pub enum Gate {
    /// Run the tool with these arguments.
    Proceed(Box<Proceed>),
    /// Answer now; the tool does not run.
    Done(ToolOutcome),
}

pub struct Proceed {
    /// The arguments to execute with: the caller's, minus `secret_entry`, plus merged answers.
    pub arguments: Value,
    plan: Option<secret::Plan>,
    merged: Vec<String>,
}

type Outcome = Result<ToolOutcome, JsonRpcError>;

/// A failed `requestState`: `-32602`, one message whatever the reason.
fn invalid_state() -> JsonRpcError {
    let mut error = JsonRpcError::invalid_params("Invalid requestState");
    error.data = Some(json!({ "reason": "invalid" }));
    error
}

enum Presented {
    None,
    Valid(Verified),
    /// Opened and bound, but past its expiry.
    Expired(Verified),
}

/// Opens the presented `requestState`, when there is one.
async fn presented_state(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    tool: &str,
    args: &Value,
) -> Result<Presented, JsonRpcError> {
    let Some(presented) = ctx.request_state.as_deref() else {
        return Ok(Presented::None);
    };
    let Some(ring) = ctx.ring() else {
        ctx.notes.set("rs_check", "invalid");
        return Err(invalid_state());
    };
    let principal = env.principal().await?;
    match state::check(
        ring,
        &Binding {
            principal,
            tool,
            arguments: args,
        },
        presented,
    ) {
        Checked::Valid(verified) => Ok(Presented::Valid(verified)),
        Checked::Expired(verified) => Ok(Presented::Expired(verified)),
        Checked::Invalid(code) => {
            ctx.notes.set("rs_check", code);
            Err(invalid_state())
        }
    }
}

/// Seals a continuation and builds the `input_required` outcome.
async fn ask(ctx: &CallContext<'_>, env: &Env<'_>, tool: &str, args: &Value, flow: Flow) -> Outcome {
    let ring = ctx
        .ring()
        .ok_or_else(|| JsonRpcError::internal_error("Could not seal the request state"))?;
    let principal = env.principal().await?;
    let request_state = state::issue(
        ring,
        &Binding {
            principal,
            tool,
            arguments: args,
        },
        flow.reason,
        flow.data,
        flow.ttl_ms,
    )
    .ok_or_else(|| JsonRpcError::internal_error("Could not seal the request state"))?;
    ctx.notes.set("elicit", format!("{}:{}", flow.key, flow.mode));
    let mut requests = Map::new();
    requests.insert(flow.key.to_string(), flow.request);
    Ok(ToolOutcome::InputRequired(InputRequired {
        input_requests: requests,
        request_state: Some(request_state),
    }))
}

/// One continuation to send.
struct Flow {
    reason: Reason,
    key: &'static str,
    mode: &'static str,
    request: Value,
    data: Value,
    ttl_ms: u64,
}

/// An `elicitation/create` request in form mode.
fn form_request(message: &str, schema: &Value) -> Value {
    json!({
        "method": "elicitation/create",
        "params": { "mode": "form", "message": message, "requestedSchema": schema }
    })
}

/// An `elicitation/create` request in URL mode.
fn url_request(message: &str, url: &str) -> Value {
    json!({
        "method": "elicitation/create",
        "params": {
            "mode": "url",
            "elicitationId": uuid::Uuid::new_v4().to_string(),
            "message": message,
            "url": url
        }
    })
}

/// A finished, failed answer.
fn refused(message: &str) -> ToolOutcome {
    ToolOutcome::Complete(CallToolResult::error(message))
}

/// The MRTR step before a registry tool runs (after the policy chain).
pub async fn before_execute(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    name: &str,
    args: Value,
) -> Result<Gate, JsonRpcError> {
    let has_secret_entry = secret::applies(name) && args.get("secret_entry").is_some_and(|value| !value.is_null());
    let presented = presented_state(ctx, env, name, &args).await?;
    let (verified, expired) = match presented {
        Presented::Valid(verified) => (Some(verified), false),
        Presented::Expired(verified) => (Some(verified), true),
        Presented::None => (None, false),
    };
    if let Some(verified) = verified {
        match verified.reason {
            // These two never write: they are answered from a read, whatever the state's age.
            Reason::Approval => return approval::retry(ctx, env, name, &args, &verified).await.map(Gate::Done),
            Reason::Secret if has_secret_entry => {
                return secret::retry(ctx, env, name, &args, &verified).await.map(Gate::Done);
            }
            // An expired confirmation or fields state is asked for again, as a first call.
            Reason::Confirm if !expired && confirm::applies(name) && ctx.form_available() => {
                return confirm::retry(ctx, env, name, args).await;
            }
            Reason::Fields if !expired && name == fields::TOOL && ctx.form_available() => {
                return fields::retry(ctx, env, args, &verified).await;
            }
            _ => {}
        }
    }
    if has_secret_entry {
        return secret::first(ctx, env, name, args).await;
    }
    if confirm::applies(name) && ctx.form_available() {
        return confirm::prompt(ctx, env, name, &args).await.map(Gate::Done);
    }
    Ok(Gate::Proceed(Box::new(Proceed {
        arguments: args,
        plan: None,
        merged: Vec::new(),
    })))
}

/// The MRTR step after a registry tool ran: R3 asks for the secret entry, R2 asks for missing fields.
/// `original` is the caller's arguments, which a state binds to.
pub async fn after_execute(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    name: &str,
    original: &Value,
    executed: &Value,
    proceed: Proceed,
    result: CallToolResult,
) -> Outcome {
    if !proceed.merged.is_empty() {
        ctx.notes.set("fields", proceed.merged.join(","));
    }
    if let Some(plan) = proceed.plan {
        return secret::after(ctx, env, name, original, &plan, result).await;
    }
    if name == fields::TOOL && result.is_error == Some(true) && ctx.form_available() {
        return fields::after(ctx, env, original, executed, result).await;
    }
    Ok(ToolOutcome::Complete(result))
}

/// The first text block of a result, when there is one.
pub(crate) fn first_text(result: &CallToolResult) -> Option<&str> {
    result.content.first().and_then(|block| match block {
        crate::protocol::ToolContent::Text { text } => Some(text.as_str()),
        _ => None,
    })
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::era::META_CLIENT_CAPABILITIES;

    fn era(caps: &Value) -> Era {
        Era::Modern {
            version: crate::era::MODERN_VERSION,
            client_info: None,
            client_capabilities: caps.clone(),
        }
    }

    fn params(responses: Option<Value>) -> CallToolParams {
        CallToolParams {
            name: "x.y".to_string(),
            arguments: None,
            input_responses: responses,
            request_state: Some("svs1.k.x".to_string()),
        }
    }

    #[test]
    fn the_legacy_era_ignores_mrtr_fields() {
        let notes = RequestNotes::default();
        let context = CallContext::for_request(&Era::Legacy, &params(Some(json!({"a": {}}))), &notes).expect("ctx");
        assert!(!context.modern && context.request_state.is_none() && context.responses.is_none());
        assert!(!context.form_available() && !context.url_available());
    }

    #[test]
    fn availability_follows_the_declared_capability_and_the_switch() {
        let notes = RequestNotes::default();
        let both = json!({"elicitation": {"form": {}, "url": {}}});
        let context = CallContext::for_request(&era(&both), &params(None), &notes).expect("ctx");
        assert!(context.form_available() && context.url_available());
        let none = CallContext::for_request(&era(&json!({})), &params(None), &notes).expect("ctx");
        assert!(!none.form_available() && !none.url_available());
        let form_only =
            CallContext::for_request(&era(&json!({"elicitation": {}})), &params(None), &notes).expect("ctx");
        assert!(form_only.form_available() && !form_only.url_available());
        let mut off = CallContext::for_request(&era(&both), &params(None), &notes).expect("ctx");
        off.settings = Arc::new(Settings {
            input_required: false,
            public_url: None,
            ring: KeyRing::ephemeral().ok(),
        });
        assert!(!off.form_available() && !off.url_available());
        let _ = META_CLIENT_CAPABILITIES;
    }

    #[test]
    fn input_responses_bounds_are_enforced() {
        let notes = RequestNotes::default();
        let caps = json!({});
        let check = |responses: Value| CallContext::for_request(&era(&caps), &params(Some(responses)), &notes).err();
        assert!(check(json!({"a": {"action": "accept"}})).is_none());
        assert_eq!(check(json!([])).map(|error| error.code), Some(-32602));
        let many = (0..17).map(|i| (format!("k{i}"), json!({}))).collect::<Map<_, _>>();
        assert_eq!(check(Value::Object(many)).map(|error| error.code), Some(-32602));
        let long_key = json!({ "k".repeat(65): {} });
        assert_eq!(check(long_key).map(|error| error.code), Some(-32602));
        let big = json!({"a": {"content": "x".repeat(70_000)}});
        assert_eq!(check(big).map(|error| error.code), Some(-32602));
    }

    #[test]
    fn answers_are_read_by_action() {
        let notes = RequestNotes::default();
        let caps = json!({});
        let responses = json!({
            "a": {"action": "accept", "content": {"confirm": true}},
            "b": {"action": "decline"},
            "c": {"action": "cancel"},
            "d": {"action": "maybe"},
            "e": "accept"
        });
        let context = CallContext::for_request(&era(&caps), &params(Some(responses)), &notes).expect("ctx");
        assert_eq!(context.answer("a"), Answer::Accept(json!({"confirm": true})));
        assert_eq!(context.answer("b"), Answer::Decline);
        assert_eq!(context.answer("c"), Answer::Cancel);
        assert_eq!(context.answer("d"), Answer::Malformed);
        assert_eq!(context.answer("e"), Answer::Malformed);
        assert_eq!(context.answer("z"), Answer::Missing);
    }
}
