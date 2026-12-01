//! The tasks extension `io.modelcontextprotocol/tasks`.

use serde_json::{Value, json};

/// The poll interval a task answer asks for.
pub const POLL_INTERVAL_MS: u64 = 5_000;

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

use crate::client::PendingApproval;
use crate::mrtr::{CallContext, Env};

/// The task a held write continues as, for a client that declared the extension. Round 2.
pub async fn held_write_seed(
    _ctx: &CallContext<'_>,
    _env: &Env<'_>,
    _tool: &str,
    _pending: &PendingApproval,
) -> Option<TaskSeed> {
    None
}

use crate::protocol::ToolOutcome;

/// Turns the result of a draft tool into a task when the client declared the extension. Round 2.
pub async fn maybe_task(
    _ctx: &CallContext<'_>,
    _env: &Env<'_>,
    _tool: &str,
    outcome: ToolOutcome,
) -> Result<ToolOutcome, crate::protocol::JsonRpcError> {
    Ok(outcome)
}
