//! Explicit mentions on a task reply.
//!
//! A reply does not parse `@name` out of the summary or the failure reason. The caller passes user
//! ids. Those ids are accepted only when they may read the work item: a member of its workspace,
//! and a bot only with project read. That is the audience `comments.create` stores and notifies.
//! An id that is unknown, outside the workspace, or a bot that cannot read the project is one
//! refusal, with no hint which id failed or why. Delivery (inbox notification, and a task for a
//! mentioned bot) follows the comment path, including the chain rules, because the reply is
//! written while the ending task is still active.

use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use uuid::Uuid;

use crate::{
    error::ApiError,
    services::{
        ai_task_service::{
            CreateAiTaskInput, DispatchOrigin, DispatchOutcome, bot_cannot_read_project, dispatch_ai_task,
            runner_bot_block,
        },
        issues::IssueRef,
        mentions::{self, Mention},
        notifications::{self, NewNotification},
    },
};

/// Most ids a reply may name. Distinct, and tighter than a normal comment.
pub const MAX_REPLY_MENTIONS: usize = 10;

/// One refusal for every id that is not a person who may see the item.
pub const MENTION_REFUSED: &str = "a mention is not allowed";

const MENTION_CAP: &str = "a reply can mention at most 10 people";

/// What a posted reply told people, and which bots already have their task for it.
pub struct MentionDelivery {
    /// Resolved ids except the author. The comment webhook names these.
    pub told: Vec<Uuid>,
    /// Bots for whom the comment webhook must not start a second task.
    pub task_bots: Vec<Uuid>,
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
/// Any id may not read the item. An unknown id, an id from another workspace and a bot without
/// project read all get [`MENTION_REFUSED`], so the answer is not an oracle.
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

/// Notifies the people `resolved` names, and queues a task for each mentioned bot that may read
/// the project. The author is not told and is not given a task.
///
/// A bot that cannot read the project is not in `resolved`: the caller refused or dropped it before
/// this runs. A chain refusal starts nothing, and that bot is still listed in
/// [`MentionDelivery::task_bots`] so the comment webhook does not start the task instead. Same
/// rules as creating a comment. A mention of the author is stored by the caller and omitted here.
///
/// # Errors
/// A database failure, or a delegated caller naming a bot.
pub async fn deliver<C: ConnectionTrait>(
    db: &C,
    issue: &IssueRef,
    actor_id: Uuid,
    comment_id: Uuid,
    body: &str,
    resolved: &[Mention],
) -> Result<MentionDelivery, ApiError> {
    let told: Vec<Uuid> = mentions::ids(resolved)
        .into_iter()
        .filter(|id| *id != actor_id)
        .collect();
    crate::oauth::delegated::refuse_agent_dispatch(db, &told).await?;
    if told.is_empty() {
        return Ok(MentionDelivery {
            told,
            task_bots: Vec::new(),
        });
    }
    let actor_name = mentions::actor_display_name(db, actor_id).await?;
    notify(db, issue, comment_id, &actor_name, &told).await?;
    let task_bots = dispatch_mentioned_bots(db, issue, actor_id, comment_id, body, &told).await?;
    Ok(MentionDelivery { told, task_bots })
}

async fn notify<C: ConnectionTrait>(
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

async fn mentioned_bot_ids<C: ConnectionTrait>(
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

async fn dispatch_mentioned_bots<C: ConnectionTrait>(
    db: &C,
    issue: &IssueRef,
    actor_id: Uuid,
    comment_id: Uuid,
    body: &str,
    told: &[Uuid],
) -> Result<Vec<Uuid>, ApiError> {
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
    let mut task_bots = Vec::new();
    for bot_id in bots {
        if let Some(block) = runner_bot_block(db, issue.project_id, bot_id).await? {
            tracing::info!(%comment_id, %bot_id, reason = block.code(), "reply mention queued no task");
            continue;
        }
        if bot_cannot_read_project(db, issue.project_id, bot_id).await? {
            tracing::info!(%comment_id, %bot_id, reason = "project_not_readable", "reply mention queued no task");
            continue;
        }
        // Listed before the outcome, including a chain refusal: the webhook must not start a
        // second task for a bot the chain rules already refused.
        task_bots.push(bot_id);
        let outcome = dispatch_ai_task(
            db,
            CreateAiTaskInput {
                origin: DispatchOrigin::Request,
                project_id: issue.project_id,
                ai_participant_id: bot_id,
                actor_id: Some(actor_id),
                task_type: "comment_requested".to_string(),
                reference_type: Some("comment".to_string()),
                reference_id: Some(comment_id),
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
            },
        )
        .await?;
        if let DispatchOutcome::ChainRefused(refusal) = outcome {
            tracing::info!(%comment_id, %bot_id, reason = refusal.code(), "reply mention queued no task");
        }
    }
    Ok(task_bots)
}
