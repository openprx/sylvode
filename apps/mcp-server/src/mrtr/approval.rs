//! A write the API held for a workspace admin's approval (`202 approval_required`): what the bot's
//! client is told.
//!
//! The write is never repeated from here. The first answer is, in order, a URL elicitation to the
//! review page (a client that can open pages), a task (a client that declared the tasks extension,
//! see `tasks_ext`), or a plain "NOT APPLIED YET" result. The retry of the URL elicitation reads
//! the draft and reports the replay result once the admin approved it.

use super::state::Verified;
use super::{CallContext, Env, Flow, Outcome, Reason, url_request};
use crate::client::PendingApproval;
use crate::protocol::{CallToolResult, ToolContent, ToolOutcome};
use crate::sealed::now_ms;
use crate::timefmt::parse_rfc3339_ms;
use serde_json::{Value, json};

const KEY: &str = "sv_approval";
const DEFAULT_TTL_MS: u64 = 72 * 3_600_000;
const MIN_TTL_MS: u64 = 60_000;
const MAX_TTL_MS: u64 = 720 * 3_600_000;

/// A review path the API sent, accepted only in the shape of a console link.
fn safe_review_path(path: &str) -> bool {
    path.starts_with("/workspace/")
        && path.len() <= 300
        && !path.contains("//")
        && !path.contains("..")
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '?' | '=' | '&' | '.'))
}

fn review_url(ctx: &CallContext<'_>, review_path: &str) -> Option<String> {
    let public_url = ctx.settings.public_url.as_deref()?;
    safe_review_path(review_path).then(|| format!("{}{review_path}", public_url.trim_end_matches('/')))
}

fn ttl_until(expires_at: Option<&str>) -> u64 {
    expires_at.and_then(parse_rfc3339_ms).map_or(DEFAULT_TTL_MS, |at| {
        at.saturating_sub(now_ms()).clamp(MIN_TTL_MS, MAX_TTL_MS)
    })
}

/// Structured metadata extracted from a held-write `CallToolResult` (`202 approval_required`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldWriteInfo {
    pub draft_id: Option<String>,
    pub draft_ids: Vec<String>,
    pub status: String,
    pub expires_at: Option<String>,
    pub review_path: Option<String>,
    pub message: String,
}

/// Extracts held-write approval metadata when a `CallToolResult` represents a write held for
/// workspace-admin approval (`202 approval_required`).
pub fn held_write_from_result(result: &CallToolResult) -> Option<HeldWriteInfo> {
    let message = result
        .content
        .iter()
        .find_map(|c| match c {
            ToolContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or("")
        .to_string();

    if let Some(structured) = &result.structured_content {
        if let Some(approval) = structured.get("approval").and_then(Value::as_object) {
            let draft_id = approval.get("draft_id").and_then(Value::as_str).map(str::to_owned);
            let draft_ids = draft_id.iter().cloned().collect();
            let status = approval
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending")
                .to_owned();
            let expires_at = approval.get("expires_at").and_then(Value::as_str).map(str::to_owned);
            let review_path = approval
                .get("review_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            return Some(HeldWriteInfo {
                draft_id,
                draft_ids,
                status,
                expires_at,
                review_path,
                message,
            });
        }
        if let Some(approvals) = structured.get("approvals").and_then(Value::as_array) {
            let draft_ids: Vec<String> = approvals.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            if !draft_ids.is_empty() {
                return Some(HeldWriteInfo {
                    draft_id: draft_ids.first().cloned(),
                    draft_ids,
                    status: "pending".to_owned(),
                    expires_at: None,
                    review_path: None,
                    message,
                });
            }
        }
    }

    if !message.starts_with("NOT APPLIED YET:") {
        return None;
    }

    let mut draft_ids = Vec::new();
    if let Some(after_draft) = message.split("(draft ").nth(1) {
        let id = after_draft
            .split([',', ')'])
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(id) = id {
            draft_ids.push(id.to_owned());
        }
    } else if let Some(after_drafts) = message.split("(drafts ").nth(1)
        && let Some(list) = after_drafts.split(')').next()
    {
        for id in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            draft_ids.push(id.to_owned());
        }
    }

    Some(HeldWriteInfo {
        draft_id: draft_ids.first().cloned(),
        draft_ids,
        status: "pending".to_owned(),
        expires_at: None,
        review_path: None,
        message,
    })
}

/// The text of a held write for a client that cannot be asked or told anything richer.
fn not_applied(ctx: &CallContext<'_>, draft_id: &str, expires_at: Option<&str>, review_path: &str) -> ToolOutcome {
    let expires = expires_at.map_or_else(String::new, |at| format!(", expires {at}"));
    let mut result = CallToolResult::success(format!(
        "NOT APPLIED YET: held for approval (draft {draft_id}{expires}). Do not repeat the call; a workspace admin \
         reviews it in Sylvode. Read sylvode://drafts/{draft_id} for the outcome."
    ));
    if ctx.modern {
        result.structured_content = Some(json!({
            "approval": {
                "draft_id": draft_id,
                "status": "pending",
                "expires_at": expires_at,
                "review_path": review_path,
            }
        }));
    }
    ToolOutcome::Complete(result)
}

async fn ask_review(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    name: &str,
    original: &Value,
    data: Value,
    url: &str,
    ttl_ms: u64,
) -> Outcome {
    let message = format!("A workspace admin must approve this {name} in Sylvode before it is applied.");
    super::ask(
        ctx,
        env,
        name,
        original,
        Flow {
            reason: Reason::Approval,
            key: KEY,
            mode: "url",
            request: url_request(&message, url),
            data,
            ttl_ms,
        },
    )
    .await
}

/// A call that had more than one write held: all are reported, none is shown as applied.
pub fn several(ctx: &CallContext<'_>, held: &[PendingApproval]) -> ToolOutcome {
    let ids = held
        .iter()
        .map(|pending| pending.draft_id.to_string())
        .collect::<Vec<_>>();
    ctx.notes.set("approval", ids.join(","));
    let mut result = CallToolResult::success(format!(
        "NOT APPLIED YET: {} writes held for approval (drafts {}). Do not repeat the call; a workspace admin \
         reviews them in Sylvode. Read sylvode://drafts/<id> for each outcome.",
        ids.len(),
        ids.join(", ")
    ));
    if ctx.modern {
        result.structured_content = Some(json!({ "approvals": ids }));
    }
    ToolOutcome::Complete(result)
}

/// The answer to a call whose write the API held.
pub async fn outcome(
    ctx: &CallContext<'_>,
    env: &Env<'_>,
    name: &str,
    original: &Value,
    pending: &PendingApproval,
) -> Outcome {
    let draft_id = pending.draft_id.to_string();
    ctx.notes.set("approval", draft_id.clone());
    if ctx.url_available()
        && let Some(url) = review_url(ctx, &pending.review_path)
    {
        let data = json!({
            "draft_id": draft_id,
            "review_path": pending.review_path,
            "expires_at": pending.expires_at,
        });
        let ttl = ttl_until(pending.expires_at.as_deref());
        return ask_review(ctx, env, name, original, data, &url, ttl).await;
    }
    if let Some(seed) = crate::tasks_ext::held_write_seed(ctx, env, name, pending).await {
        return Ok(ToolOutcome::Task(Box::new(seed)));
    }
    Ok(not_applied(
        ctx,
        &draft_id,
        pending.expires_at.as_deref(),
        &pending.review_path,
    ))
}

/// The replay result an admin's approval produced, as a tool result.
pub(crate) fn replay_result(result: &Value) -> CallToolResult {
    let status = result.get("status").and_then(Value::as_u64).unwrap_or(0);
    let text = match result.get("body") {
        Some(Value::String(text)) => text.clone(),
        Some(body) => serde_json::to_string_pretty(body).unwrap_or_default(),
        None => String::new(),
    };
    CallToolResult {
        content: vec![ToolContent::text(text)],
        is_error: (status >= 400 || status == 0).then_some(true),
        structured_content: None,
    }
}

/// The retry of an approval state: reads the draft, never repeats the write.
pub async fn retry(ctx: &CallContext<'_>, env: &Env<'_>, name: &str, original: &Value, verified: &Verified) -> Outcome {
    let Some(draft_id) = verified.data.get("draft_id").and_then(Value::as_str) else {
        return Err(super::invalid_state());
    };
    ctx.notes.set("approval", draft_id);
    let draft = match env.client.get_draft(draft_id).await {
        Ok(draft) => draft,
        Err(error) => return Ok(ToolOutcome::Complete(CallToolResult::error(error))),
    };
    let data = draft.get("data").unwrap_or(&Value::Null);
    let status = data.get("status").and_then(Value::as_str).unwrap_or_default();
    let result = data.get("result").filter(|result| !result.is_null());
    let comment = data
        .pointer("/review/comment")
        .and_then(Value::as_str)
        .map(crate::server::sanitize_for_error)
        .unwrap_or_default();
    match (status, result) {
        ("approved", Some(result)) => Ok(ToolOutcome::Complete(replay_result(result))),
        ("pending" | "approved", _) => {
            let review_path = verified
                .data
                .get("review_path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let expires_at = verified.data.get("expires_at").and_then(Value::as_str);
            if ctx.url_available()
                && let Some(url) = review_url(ctx, review_path)
            {
                return ask_review(
                    ctx,
                    env,
                    name,
                    original,
                    verified.data.clone(),
                    &url,
                    ttl_until(expires_at),
                )
                .await;
            }
            Ok(not_applied(ctx, draft_id, expires_at, review_path))
        }
        ("rejected", _) => Ok(super::refused(&format!(
            "The write was rejected by a workspace admin{}. Nothing was changed.",
            if comment.is_empty() {
                String::new()
            } else {
                format!(": {comment}")
            }
        ))),
        ("expired", _) => Ok(super::refused(
            "The approval request expired unreviewed; nothing was changed.",
        )),
        ("cancelled", _) => Ok(super::refused("The write was withdrawn; nothing was changed.")),
        ("failed", result) => Ok(ToolOutcome::Complete(result.map_or_else(
            || CallToolResult::error("The approved write failed."),
            |result| {
                let mut replay = replay_result(result);
                replay.is_error = Some(true);
                replay
            },
        ))),
        _ => Ok(super::refused("The approval request ended in an unknown state.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_paths_are_accepted_only_in_the_shape_of_a_console_link() {
        let id = uuid::Uuid::from_u128(7);
        assert!(safe_review_path(&format!(
            "/workspace/{id}/projects/{id}/settings/drafts?draft={id}"
        )));
        for bad in [
            "https://evil.example/x",
            "//evil.example",
            "/other/x",
            "/workspace/a/../b",
            "/workspace/a b",
            "/workspace/a\nb",
            "/workspace//x",
        ] {
            assert!(!safe_review_path(bad), "{bad}");
        }
    }

    #[test]
    fn the_replay_result_is_an_error_from_status_400() {
        assert_eq!(replay_result(&json!({"status": 200, "body": {"a": 1}})).is_error, None);
        assert_eq!(
            replay_result(&json!({"status": 404, "body": "gone"})).is_error,
            Some(true)
        );
        assert_eq!(replay_result(&json!({"body": "x"})).is_error, Some(true));
    }

    #[test]
    fn the_ttl_follows_the_expiry_and_is_clamped() {
        assert_eq!(ttl_until(None), DEFAULT_TTL_MS);
        assert_eq!(ttl_until(Some("1970-01-02T00:00:00Z")), MIN_TTL_MS);
        assert_eq!(ttl_until(Some("2999-01-01T00:00:00Z")), MAX_TTL_MS);
    }
}
