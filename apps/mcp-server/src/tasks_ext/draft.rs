//! The task source of the extension: a draft of the API. A draft waits for a person (a proposal for
//! the console to approve) or is a write the API held for approval; its status is the task's.

use super::POLL_INTERVAL_MS;
use super::handle::Opened;
use crate::mrtr::approval::replay_result;
use crate::protocol::{CallToolResult, ToolContent};
use crate::timefmt::{format_rfc3339_ms, parse_rfc3339_ms};
use serde_json::{Value, json};
use uuid::Uuid;

/// How long the handle of a draft tool lives, and the ttl a draft task reports.
pub const DRAFT_TOOL_TTL_MS: u64 = 604_800_000;

/// The parts of a draft read the task needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftView {
    pub id: Uuid,
    pub status: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub expires_ms: Option<u64>,
    pub comment: Option<String>,
    pub result: Option<Value>,
    /// The `data` object as the API sent it.
    pub raw: Value,
}

/// The view in an API answer (`{"data": {...}}`).
pub fn parse(response: &Value) -> Option<DraftView> {
    let data = response.get("data")?;
    let id = Uuid::parse_str(data.get("id")?.as_str()?).ok()?;
    let status = data.get("status")?.as_str()?.to_string();
    let created_ms = data
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .unwrap_or_else(crate::sealed::now_ms);
    let reviewed_ms = data
        .pointer("/review/at")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms);
    Some(DraftView {
        id,
        status,
        created_ms,
        updated_ms: reviewed_ms.unwrap_or(created_ms),
        expires_ms: data
            .get("expires_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms),
        comment: data
            .pointer("/review/comment")
            .and_then(Value::as_str)
            .map(crate::server::sanitize_for_error),
        result: data.get("result").filter(|result| !result.is_null()).cloned(),
        raw: data.clone(),
    })
}

/// The task status, its message and, for a finished task, the tool result it carries.
pub struct Mapped {
    pub status: &'static str,
    pub message: String,
    pub result: Option<CallToolResult>,
}

fn refused(message: &str) -> CallToolResult {
    CallToolResult::error(message)
}

/// Draft status to task state (the table of the design, 4.3).
pub fn map(opened: &Opened, view: &DraftView) -> Mapped {
    let completed = |message: &str, result: Option<CallToolResult>| Mapped {
        status: "completed",
        message: message.to_string(),
        result,
    };
    match view.status.as_str() {
        "approved" if opened.held => view.result.as_ref().map_or_else(
            || Mapped {
                status: "working",
                message: "Approved; applying.".to_string(),
                result: None,
            },
            |result| completed("Approved and applied.", Some(replay_result(result))),
        ),
        "approved" => {
            let mut result = CallToolResult::success(serde_json::to_string_pretty(&view.raw).unwrap_or_default());
            result.structured_content = Some(view.raw.clone());
            completed("Approved.", Some(result))
        }
        "rejected" => completed(
            "Rejected.",
            Some(refused(&format!(
                "Draft rejected: {}",
                view.comment.as_deref().unwrap_or("no comment")
            ))),
        ),
        "superseded" => completed("Superseded.", Some(refused("Draft superseded by a newer draft"))),
        "failed" => {
            let result = match (&view.result, opened.held) {
                (Some(result), true) => {
                    let mut replay = replay_result(result);
                    replay.is_error = Some(true);
                    Some(replay)
                }
                _ => Some(refused("The draft failed and was not applied.")),
            };
            completed("Failed.", result)
        }
        "expired" => completed(
            "Expired.",
            Some(refused("The approval request expired unreviewed; nothing was changed.")),
        ),
        "cancelled" => Mapped {
            status: "cancelled",
            message: "Withdrawn by the requester.".to_string(),
            result: None,
        },
        _ => Mapped {
            status: "working",
            message: format!("Waiting for a person to review draft {} in Sylvode.", opened.draft_id),
            result: None,
        },
    }
}

/// The ttl a task reports: the draft tool's fixed week, or the span of a held write's approval.
pub fn ttl_ms(opened: &Opened, view: &DraftView) -> u64 {
    if opened.held {
        view.expires_ms.map_or_else(
            || opened.expires_ms.saturating_sub(opened.created_ms),
            |expires| expires.saturating_sub(view.created_ms),
        )
    } else {
        DRAFT_TOOL_TTL_MS
    }
}

/// The `DetailedTask` object of `task_id`, with the result of a task that completed.
pub fn detailed(task_id: &str, opened: &Opened, view: &DraftView) -> Value {
    let mapped = map(opened, view);
    let mut task = json!({
        "taskId": task_id,
        "status": mapped.status,
        "statusMessage": mapped.message,
        "createdAt": format_rfc3339_ms(view.created_ms),
        "lastUpdatedAt": format_rfc3339_ms(view.updated_ms),
        "ttlMs": ttl_ms(opened, view),
        "pollIntervalMs": POLL_INTERVAL_MS,
    });
    if let (Some(result), Some(fields)) = (&mapped.result, task.as_object_mut())
        && let Ok(value) = serde_json::to_value(result)
    {
        fields.insert("result".to_string(), value);
    }
    task
}

/// The first text of a tool result, for tests and logs of the result classes.
pub fn text_of(result: &CallToolResult) -> &str {
    match result.content.first() {
        Some(ToolContent::Text { text }) => text,
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(held: bool) -> Opened {
        Opened {
            draft_id: Uuid::from_u128(9),
            tool: "x.y".to_string(),
            created_ms: 0,
            expires_ms: 1,
            held,
        }
    }

    fn view(status: &str, result: Option<&Value>) -> DraftView {
        parse(&json!({"data": {
            "id": Uuid::from_u128(9), "status": status, "created_at": "2026-12-01T10:30:00Z",
            "review": {"comment": "no thanks", "at": "2026-12-01T10:35:00Z"},
            "expires_at": "2026-12-04T10:30:00Z", "result": result
        }}))
        .expect("view")
    }

    #[test]
    fn the_status_table() {
        let draft = opened(false);
        assert_eq!(map(&draft, &view("pending", None)).status, "working");
        let approved = map(&draft, &view("approved", None));
        assert_eq!(
            (approved.status, approved.result.map(|r| r.is_error)),
            ("completed", Some(None))
        );
        let rejected = map(&draft, &view("rejected", None));
        assert_eq!(rejected.status, "completed");
        let result = rejected.result.expect("result");
        assert_eq!(result.is_error, Some(true));
        assert!(text_of(&result).contains("no thanks"));
        for status in ["superseded", "failed", "expired"] {
            let mapped = map(&draft, &view(status, None));
            assert_eq!(mapped.status, "completed", "{status}");
            assert_eq!(mapped.result.and_then(|r| r.is_error), Some(true), "{status}");
        }
        assert_eq!(map(&draft, &view("cancelled", None)).status, "cancelled");
    }

    #[test]
    fn a_held_write_completes_with_the_replay_result_and_waits_for_it() {
        let held = opened(true);
        let waiting = map(&held, &view("approved", None));
        assert_eq!(waiting.status, "working");
        assert_eq!(waiting.message, "Approved; applying.");
        let done = map(
            &held,
            &view("approved", Some(&json!({"status": 200, "body": {"ok": true}}))),
        );
        assert_eq!(done.status, "completed");
        assert_eq!(done.result.as_ref().and_then(|r| r.is_error), None);
        let failed = map(
            &held,
            &view("approved", Some(&json!({"status": 409, "body": "conflict"}))),
        );
        assert_eq!(failed.result.and_then(|r| r.is_error), Some(true));
        assert_eq!(ttl_ms(&held, &view("pending", None)), 259_200_000);
        assert_eq!(ttl_ms(&opened(false), &view("pending", None)), DRAFT_TOOL_TTL_MS);
    }

    #[test]
    fn the_detailed_task_carries_times_and_the_result() {
        let task = detailed("T", &opened(false), &view("approved", None));
        assert_eq!(task["status"], "completed");
        assert_eq!(task["createdAt"], "2026-12-01T10:30:00Z");
        assert_eq!(task["lastUpdatedAt"], "2026-12-01T10:35:00Z");
        assert_eq!(task["pollIntervalMs"], 5_000);
        assert_eq!(task["result"]["structuredContent"]["status"], "approved");
        assert!(
            detailed("T", &opened(false), &view("pending", None))
                .get("result")
                .is_none()
        );
    }
}
