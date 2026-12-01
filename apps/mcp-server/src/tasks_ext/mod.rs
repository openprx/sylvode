//! The tasks extension `io.modelcontextprotocol/tasks` (SEP-2663).
//!
//! The only SV operations that continue after the call are drafts that wait for a person: the three
//! draft tools, and any write the API held for approval. They become tasks for a client that
//! declared the extension; every other operation finishes inside its request and stays a plain
//! result. A task never enters `input_required` (a draft waits for a console reviewer, not for the
//! calling client), `tasks/update` is acknowledged, and `tasks/cancel` withdraws the draft for real.
//!
//! The task handle is sealed ([`handle`]) and the task state is the status of the draft ([`draft`]),
//! read from the API as the caller on every `tasks/*` call: nothing about a task is kept here.

pub mod draft;
pub mod handle;

use crate::client::{ApiErrorClass, PendingApproval, api_error_status, classify_api_error};
use crate::era::{ClientCaps, TASKS_EXTENSION};
use crate::mrtr::{CallContext, Env};
use crate::notes::RequestNotes;
use crate::protocol::{JsonRpcError, ToolOutcome};
use crate::sealed::now_ms;
use crate::settings::Settings;
use crate::timefmt::{format_rfc3339_ms, parse_rfc3339_ms};
use handle::{MAX_TASK_ID_LEN, Opened};
use serde_json::{Value, json};
use uuid::Uuid;

/// The poll interval a task answer asks for.
pub const POLL_INTERVAL_MS: u64 = 5_000;
/// The tools whose draft waits for a person: the proposals of the low-code surface.
pub const DRAFT_TOOLS: [&str; 3] = ["layouts.create_draft", "forms.create_schema_draft", "packages.upload"];
/// How long the handle of a held write stays valid after the draft's expiry, so a final `expired`
/// state stays readable.
const HELD_GRACE_MS: u64 = 86_400_000;
/// The expiry assumed for a held write whose draft names none.
const DEFAULT_HELD_TTL_MS: u64 = 72 * 3_600_000;
const MAX_INPUT_RESPONSE_KEYS: usize = 16;

/// What `tools/call` answers with when the tool's work continues as a task: the fields of a
/// `CreateTaskResult` except the decoration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSeed {
    /// The sealed handle (`svt1.…`).
    pub task_id: String,
    pub status_message: String,
    pub created_at: String,
    pub ttl_ms: u64,
}

impl TaskSeed {
    /// The `CreateTaskResult` object (before the modern decoration).
    pub fn to_value(&self) -> Value {
        json!({
            "resultType": "task",
            "taskId": self.task_id,
            "status": "working",
            "statusMessage": self.status_message,
            "createdAt": self.created_at,
            "lastUpdatedAt": self.created_at,
            "ttlMs": self.ttl_ms,
            "pollIntervalMs": POLL_INTERVAL_MS,
        })
    }
}

/// Whether this request may be answered with a task: modern, the extension declared on this request
/// and a configured key ring (a handle must outlive the process).
fn task_available(ctx: &CallContext<'_>) -> bool {
    ctx.modern && ctx.caps.tasks && ctx.settings.tasks_enabled()
}

fn waiting_message(draft_id: Uuid) -> String {
    format!("Waiting for a person to review draft {draft_id} in Sylvode.")
}

/// Turns the result of a draft tool into a task when the client declared the extension; every other
/// outcome is returned as it is.
pub async fn maybe_task(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    tool: &str,
    outcome: ToolOutcome,
) -> Result<ToolOutcome, JsonRpcError> {
    let ToolOutcome::Complete(result) = &outcome else {
        return Ok(outcome);
    };
    if !DRAFT_TOOLS.contains(&tool) || result.is_error == Some(true) || !task_available(ctx) {
        return Ok(outcome);
    }
    let created: Value = crate::mrtr::first_text(result)
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    let data = created.get("data").unwrap_or(&Value::Null);
    let draft_id = data
        .get("id")
        .or_else(|| data.pointer("/draft/id"))
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    let pending = data
        .get("status")
        .or_else(|| data.pointer("/draft/status"))
        .and_then(Value::as_str)
        == Some("pending");
    let (Some(draft_id), true) = (draft_id, pending) else {
        return Ok(outcome);
    };
    let created_ms = data
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .unwrap_or_else(now_ms);
    let opened = Opened {
        draft_id,
        tool: tool.to_string(),
        created_ms,
        expires_ms: created_ms.saturating_add(draft::DRAFT_TOOL_TTL_MS),
        held: false,
    };
    Ok(seed(ctx, env, &opened)
        .await
        .map_or(outcome, |seed| ToolOutcome::Task(Box::new(seed))))
}

/// The task a held write continues as, for a client that declared the extension.
pub async fn held_write_seed(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    tool: &str,
    pending: &PendingApproval,
) -> Option<TaskSeed> {
    if !task_available(ctx) {
        return None;
    }
    let created_ms = now_ms();
    let expires = pending
        .expires_at
        .as_deref()
        .and_then(parse_rfc3339_ms)
        .unwrap_or_else(|| created_ms.saturating_add(DEFAULT_HELD_TTL_MS));
    let opened = Opened {
        draft_id: pending.draft_id,
        tool: tool.to_string(),
        created_ms,
        expires_ms: expires.saturating_add(HELD_GRACE_MS),
        held: true,
    };
    let mut seed = seed(ctx, env, &opened).await?;
    seed.ttl_ms = expires.saturating_sub(created_ms);
    Some(seed)
}

async fn seed(ctx: &CallContext<'_>, env: &Env<'_>, opened: &Opened) -> Option<TaskSeed> {
    let ring = ctx.ring()?;
    let principal = env.principal().await.ok()?;
    let task_id = handle::seal(ring, principal, opened)?;
    Some(TaskSeed {
        task_id,
        status_message: waiting_message(opened.draft_id),
        created_at: format_rfc3339_ms(opened.created_ms),
        ttl_ms: draft::DRAFT_TOOL_TTL_MS,
    })
}

fn task_not_found(task_id: &Value) -> JsonRpcError {
    let mut error = JsonRpcError::invalid_params("Task not found");
    let echoed = task_id
        .as_str()
        .map_or_else(String::new, |text| text.chars().take(MAX_TASK_ID_LEN).collect());
    error.data = Some(json!({ "taskId": echoed }));
    error
}

/// One `tasks/get`, `tasks/update` or `tasks/cancel`.
///
/// Order: the method exists for this server and era, the client declared the extension, the handle
/// opens for this principal, then the draft is read as the caller. Every handle failure is the same
/// "Task not found".
pub async fn handle(
    env: &Env<'_>,
    settings: &Settings,
    caps: ClientCaps,
    notes: &RequestNotes,
    method: &str,
    params: Option<&Value>,
) -> Result<Value, JsonRpcError> {
    if !settings.tasks_enabled() {
        return Err(JsonRpcError::method_not_found(format!("Unknown method: {method}")));
    }
    if !caps.tasks {
        return Err(JsonRpcError::missing_client_capability(
            &json!({ "extensions": { TASKS_EXTENSION: {} } }),
        ));
    }
    let task_id = params
        .and_then(|params| params.get("taskId"))
        .cloned()
        .unwrap_or(Value::Null);
    let (Some(text), Some(ring)) = (task_id.as_str(), settings.ring.as_ref()) else {
        return Err(task_not_found(&task_id));
    };
    let principal = env.principal().await?;
    let Some(opened) = handle::open(ring, principal, text) else {
        return Err(task_not_found(&task_id));
    };
    let view = read_draft(env, &opened, &task_id).await?;
    match method {
        "tasks/get" => Ok(draft::detailed(text, &opened, &view)),
        "tasks/update" => {
            let responses = params.and_then(|params| params.get("inputResponses"));
            let valid = responses.is_none_or(|responses| {
                responses
                    .as_object()
                    .is_some_and(|map| map.len() <= MAX_INPUT_RESPONSE_KEYS)
            });
            if valid {
                Ok(json!({}))
            } else {
                Err(JsonRpcError::invalid_params(
                    "inputResponses must be an object of at most 16 keys",
                ))
            }
        }
        _ => cancel(env, notes, &opened, &view).await,
    }
}

async fn read_draft(env: &Env<'_>, opened: &Opened, task_id: &Value) -> Result<draft::DraftView, JsonRpcError> {
    match env.client.get_draft(&opened.draft_id.to_string()).await {
        Ok(answer) => draft::parse(&answer).ok_or_else(|| JsonRpcError::internal_error("The draft could not be read")),
        Err(error) => match classify_api_error(&error) {
            ApiErrorClass::NotFound | ApiErrorClass::Forbidden => Err(task_not_found(task_id)),
            _ => Err(JsonRpcError::internal_error("The draft could not be read")),
        },
    }
}

/// `tasks/cancel`: withdraw the draft. Every outcome answers `{}`: the server must acknowledge, and
/// the task may end in another state when the work finished first.
async fn cancel(
    env: &Env<'_>,
    notes: &RequestNotes,
    opened: &Opened,
    view: &draft::DraftView,
) -> Result<Value, JsonRpcError> {
    let outcome = match view.status.as_str() {
        "cancelled" => "already_cancelled",
        "pending" => match env.client.withdraw_draft(&opened.draft_id.to_string()).await {
            Ok(_) => "cancelled",
            Err(error) if api_error_status(&error) == Some(409) => "too_late",
            Err(_) => return Err(JsonRpcError::internal_error("The task could not be cancelled")),
        },
        _ => "too_late",
    };
    notes.set("outcome", outcome);
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_seed_is_a_create_task_result() {
        let seed = TaskSeed {
            task_id: "svt1.k.x".to_string(),
            status_message: "waiting".to_string(),
            created_at: "2026-12-01T10:30:00Z".to_string(),
            ttl_ms: 1,
        };
        let value = seed.to_value();
        assert_eq!(value["resultType"], "task");
        assert_eq!(value["status"], "working");
        assert_eq!(value["pollIntervalMs"], 5_000);
        assert_eq!(value["lastUpdatedAt"], value["createdAt"]);
    }

    #[test]
    fn the_draft_tools_are_registry_tools() {
        for tool in DRAFT_TOOLS {
            assert!(crate::tools::entry::registry_definition(tool).is_some(), "{tool}");
        }
    }
}
