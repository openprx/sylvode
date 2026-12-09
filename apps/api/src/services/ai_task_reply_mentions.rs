//! Explicit mentions on a task reply.
//!
//! A reply does not parse `@name` out of the summary or the failure reason. The caller passes user
//! ids. Those ids are accepted only when [`mentions::can_read_item_now`] is true: an active
//! account, a seat in the item's workspace, and the item's read rule. That is the same audience
//! `comments.create` stores and notifies. An id that is unknown, disabled, or not allowed to read
//! the item is one refusal, with no hint which id failed or why. The comment and its inbox
//! notifications commit with the task ending. Dispatch of a mentioned bot runs after that commit,
//! the same way a comment does, and a dispatch failure leaves the ending in place.

use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::Serialize;
use uuid::Uuid;

use crate::{
    error::ApiError,
    services::{
        ai_task_service::{
            CreateAiTaskInput, DispatchOrigin, DispatchOutcome, bot_cannot_read_project, dispatch_ai_task,
            dispatch_ai_task_caused_by, runner_bot_block,
        },
        issues::IssueRef,
        mentions::{self, Mention},
        notifications::{self, NewNotification},
    },
};

pub use crate::services::mentions::MENTION_REFUSED;

/// Most ids a reply may name. Distinct, and tighter than a normal comment.
pub const MAX_REPLY_MENTIONS: usize = 10;

const MENTION_CAP: &str = "a reply can mention at most 10 people";

/// A comment's mentions, dispatched after the comment and its inbox rows have committed.
///
/// `cause_task` is the task whose reply this comment is. Dispatch chains off it even though that
/// task has already left the active set.
#[derive(Debug, Clone)]
pub struct MentionDispatch {
    pub issue: IssueRef,
    pub actor_id: Uuid,
    pub comment_id: Uuid,
    pub body: String,
    pub told: Vec<Uuid>,
    pub cause_task: Option<Uuid>,
}

/// `ids` with duplicates removed, in first-seen order. The cap counts distinct ids.
///
/// # Errors
/// More than [`MAX_REPLY_MENTIONS`] distinct ids were sent. The message does not repeat any id.
pub fn bounded_distinct(ids: &[Uuid]) -> Result<Vec<Uuid>, ApiError> {
    let mut distinct = Vec::with_capacity(ids.len().min(MAX_REPLY_MENTIONS));
    for id in ids {
        if distinct.contains(id) {
            continue;
        }
        if distinct.len() == MAX_REPLY_MENTIONS {
            return Err(ApiError::BadRequest(MENTION_CAP.to_string()));
        }
        distinct.push(*id);
    }
    Ok(distinct)
}

/// The people `explicit` names who may read `project_id`, in that order.
///
/// # Errors
/// Any id that [`mentions::can_read_item_now`] rejects gets [`MENTION_REFUSED`], so the answer is
/// not an oracle. Disabled accounts, foreign credentials and missing project read are the same.
pub async fn resolve_explicit<C: ConnectionTrait>(
    db: &C,
    workspace_id: Uuid,
    project_id: Uuid,
    explicit: &[Uuid],
) -> Result<Vec<Mention>, ApiError> {
    if explicit.is_empty() {
        return Ok(Vec::new());
    }
    let members = mentions::who_may_read_item(db, workspace_id, project_id, explicit).await?;
    let mut resolved = Vec::with_capacity(explicit.len());
    for id in explicit {
        let Some(member) = members.iter().find(|member| member.id == *id) else {
            return Err(ApiError::BadRequest(MENTION_REFUSED.to_string()));
        };
        resolved.push(Mention {
            id: member.id,
            label: member.name.trim().to_string(),
        });
    }
    Ok(resolved)
}

/// Writes the inbox rows for `resolved` and returns who was told, plus the dispatch to run after
/// commit. The author is not told. An empty `told` has nothing to dispatch.
///
/// # Errors
/// A database failure, or a delegated caller naming a bot.
pub async fn notify_resolved<C: ConnectionTrait>(
    db: &C,
    issue: &IssueRef,
    actor_id: Uuid,
    comment_id: Uuid,
    body: &str,
    resolved: &[Mention],
    cause_task: Option<Uuid>,
) -> Result<(Vec<Uuid>, Option<MentionDispatch>), ApiError> {
    let told: Vec<Uuid> = mentions::ids(resolved)
        .into_iter()
        .filter(|id| *id != actor_id)
        .collect();
    crate::oauth::delegated::refuse_agent_dispatch(db, &told).await?;
    if told.is_empty() {
        return Ok((told, None));
    }
    let actor_name = mentions::actor_display_name(db, actor_id).await?;
    notify(db, issue, comment_id, &actor_name, &told).await?;
    Ok((
        told.clone(),
        Some(MentionDispatch {
            issue: *issue,
            actor_id,
            comment_id,
            body: body.to_string(),
            told,
            cause_task,
        }),
    ))
}

/// Inbox rows for people a comment told. Shared by task replies and ordinary comments.
///
/// # Errors
/// A database failure.
pub async fn notify<C: ConnectionTrait>(
    db: &C,
    issue: &IssueRef,
    comment_id: Uuid,
    actor_name: &str,
    told: &[Uuid],
) -> Result<(), ApiError> {
    let link = format!(
        "/workspace/{}/projects/{}/issues/{}",
        issue.workspace_id, issue.project_id, issue.id
    );
    for user_id in told {
        notifications::create(
            db,
            NewNotification {
                user_id: *user_id,
                workspace_id: Some(issue.workspace_id),
                kind: notifications::MENTIONED,
                title_key: "notification.mentionedTitle",
                content: mentions::notification_content(actor_name),
                link: Some(link.clone()),
                related_issue_id: Some(issue.id),
                related_comment_id: Some(comment_id),
                related_project_id: None,
                payload: serde_json::json!({}),
            },
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn mentioned_bot_ids<C: ConnectionTrait>(
    db: &C,
    told: &[Uuid],
    workspace_id: Uuid,
) -> Result<Vec<Uuid>, ApiError> {
    let mut bot_ids = Vec::new();
    for id in told {
        let is_bot = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                r"
                    SELECT 1
                    FROM users u
                    INNER JOIN workspace_members wm ON wm.user_id = u.id
                    WHERE u.id = $1 AND u.entity_type = 'bot' AND wm.workspace_id = $2
                ",
                vec![(*id).into(), workspace_id.into()],
            ))
            .await?
            .is_some();
        if is_bot {
            bot_ids.push(*id);
        }
    }
    Ok(bot_ids)
}

#[derive(FromQueryResult)]
struct TypeRow {
    type_key: Option<String>,
}

/// Per-bot task dispatch outcome for a comment or task-reply mention.
///
/// Project-read and runner-connection permission skips are omitted so project scope is never
/// revealed as an oracle to callers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MentionTaskDispatch {
    pub bot_id: Uuid,
    /// `"queued"`, `"duplicate"`, or `"refused"`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

/// Outcome of dispatching bot mentions after a comment commits.
#[derive(Debug, Default)]
pub struct MentionDispatchResult {
    /// Bots handled by task dispatch (including chain-refused ones so webhooks do not start a
    /// second task for them).
    pub task_bots: Vec<Uuid>,
    /// Per-bot structured dispatch outcomes (`queued` with `task_id`, `duplicate`, or `refused`).
    pub mention_tasks: Vec<MentionTaskDispatch>,
    /// Non-fatal caller-facing warnings (currently only chain-guard refusals; permission blocks
    /// stay silent so project scope is not leaked).
    pub warnings: Vec<String>,
}

/// Queues a task for each mentioned bot. The comment and the inbox rows are already committed.
///
/// A runner this project has not enabled, or a bot that cannot read the project, keeps the stored
/// mention and starts no task. A chain refusal does the same, records a caller-facing warning, and
/// keeps the bot listed so the comment webhook does not start a second task. A reply passes
/// `cause_task` so the chain is the task that just ended.
///
/// # Errors
/// A database failure. The comment stays committed, as it does for an ordinary comment.
pub async fn dispatch_mentions<C: ConnectionTrait>(
    db: &C,
    pending: &MentionDispatch,
) -> Result<MentionDispatchResult, ApiError> {
    let MentionDispatch {
        issue,
        actor_id,
        comment_id,
        body,
        told,
        cause_task,
    } = pending;
    let project_type = TypeRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT type_key FROM projects WHERE id = $1",
        vec![issue.project_id.into()],
    ))
    .one(db)
    .await?
    .and_then(|row| row.type_key)
    .unwrap_or_default();
    let bots = mentioned_bot_ids(db, told, issue.workspace_id).await?;
    let mut result = MentionDispatchResult::default();
    for bot_id in bots {
        if let Some(block) = runner_bot_block(db, issue.project_id, bot_id).await? {
            tracing::info!(%comment_id, %bot_id, reason = block.code(), "mention queued no task");
            continue;
        }
        if bot_cannot_read_project(db, issue.project_id, bot_id).await? {
            tracing::info!(%comment_id, %bot_id, reason = "project_not_readable", "mention queued no task");
            continue;
        }
        // Listed before the outcome, including a chain refusal: the webhook must not start a
        // second task for a bot the chain rules already refused.
        result.task_bots.push(bot_id);
        let input = CreateAiTaskInput {
            origin: DispatchOrigin::Request,
            project_id: issue.project_id,
            ai_participant_id: bot_id,
            actor_id: Some(*actor_id),
            task_type: "comment_requested".to_string(),
            reference_type: Some("comment".to_string()),
            reference_id: Some(*comment_id),
            priority: 10,
            payload: serde_json::json!({
                "issue_id": issue.id.to_string(),
                "comment_id": comment_id.to_string(),
                "project_id": issue.project_id.to_string(),
                "project_type": project_type,
                "bot_id": bot_id.to_string(),
                "trigger": "comment.created",
                "comment": {
                    "id": comment_id.to_string(),
                    "body": body,
                },
            }),
            idempotency_key: Some(format!("comment_requested:{comment_id}:{bot_id}")),
            max_attempts: 3,
        };
        let outcome = match cause_task {
            Some(cause) => dispatch_ai_task_caused_by(db, input, *cause).await?,
            None => dispatch_ai_task(db, input).await?,
        };
        match outcome {
            DispatchOutcome::Created(task) => {
                result.mention_tasks.push(MentionTaskDispatch {
                    bot_id,
                    status: "queued",
                    task_id: Some(task.id),
                    reason: None,
                });
            }
            DispatchOutcome::Duplicate => {
                result.mention_tasks.push(MentionTaskDispatch {
                    bot_id,
                    status: "duplicate",
                    task_id: None,
                    reason: None,
                });
            }
            DispatchOutcome::ChainRefused(refusal) => {
                tracing::info!(%comment_id, %bot_id, reason = refusal.code(), "mention queued no task");
                result.mention_tasks.push(MentionTaskDispatch {
                    bot_id,
                    status: "refused",
                    task_id: None,
                    reason: Some(refusal.code()),
                });
                result.warnings.push(format!(
                    "mention of bot {bot_id} did not queue a task ({}): {}",
                    refusal.code(),
                    refusal.message()
                ));
            }
        }
    }
    Ok(result)
}
