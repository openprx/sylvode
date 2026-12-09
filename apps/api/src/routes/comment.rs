// This data shape mirrors an established wire or persistence schema and must remain stable.
// Local SQL row types stay beside the queries whose column shapes they mirror.
#![allow(clippy::items_after_statements, clippy::struct_field_names)]

use std::collections::HashMap;

mod paging;
use paging::{CommentCursor, CommentListQuery, CommentPage};

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::{ApiError, localize_error, request_lang},
    middleware::bot_auth::{BotAuthContext, require_workspace_access},
    response::{ApiResponse, PaginatedData},
    services::{
        ai_task_reply_mentions::{self, MentionDispatch, MentionTaskDispatch},
        comments::insert_comment,
        issue_view::identifier,
        issues::{IssueRef, write_activity},
        mentions::{self, Audience, Mention, MentionedPerson, Person},
    },
    webhook_trigger::{TriggerContext, WebhookEvent, trigger_webhooks, trigger_webhooks_after_ai_tasks},
};

#[derive(Debug, Serialize)]
pub struct CommentResponse {
    pub id: Uuid,
    pub work_item_id: Uuid,
    pub author_id: Option<Uuid>,
    pub author_name: Option<String>,
    pub author_email: Option<String>,
    /// The author as a person to show; `null` when the account is gone and no id remains.
    pub author: Option<Person>,
    /// The people the comment mentions, in the order they were stored.
    pub mentions: Vec<MentionedPerson>,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mention_tasks: Vec<MentionTaskDispatch>,
}

#[derive(Debug, Deserialize)]
pub struct CreateCommentRequest {
    #[serde(default)]
    pub attachments: Vec<Uuid>,
    pub content: Option<String>,
    pub body: Option<String>,
    pub mentions: Option<Vec<Uuid>>,
}

impl CreateCommentRequest {
    fn resolved_content(&self) -> &str {
        self.content.as_deref().or(self.body.as_deref()).unwrap_or_default()
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateCommentRequest {
    pub content: Option<String>,
    pub body: Option<String>,
    pub mentions: Option<Vec<Uuid>>,
}

impl UpdateCommentRequest {
    fn resolved_content(&self) -> &str {
        self.content.as_deref().or(self.body.as_deref()).unwrap_or_default()
    }
}

/// Who is told about a comment: the resolved mentions without the author.
fn people_to_tell(resolved: &[Mention], actor_id: Uuid) -> Vec<Uuid> {
    mentions::ids(resolved)
        .into_iter()
        .filter(|id| *id != actor_id)
        .collect()
}

/// The authors and mentioned people of `comments` as shown to this caller.
async fn show_people<C: ConnectionTrait>(
    db: &C,
    workspace_id: Uuid,
    authors: impl IntoIterator<Item = Uuid>,
    stored: &[&[Mention]],
) -> Result<HashMap<Uuid, Person>, ApiError> {
    mentions::people_of_comments(db, Audience::of_workspace(workspace_id), authors, stored).await
}

fn build_auth_extensions(claims: JwtClaims, bot: Option<Extension<BotAuthContext>>) -> axum::http::Extensions {
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(claims);
    if let Some(Extension(bot_ctx)) = bot {
        extensions.insert(bot_ctx);
    }
    extensions
}

const fn issue_of(workspace_id: Uuid, project_id: Uuid, issue_id: Uuid) -> IssueRef {
    IssueRef {
        id: issue_id,
        project_id,
        workspace_id,
    }
}

/// POST /`api/v1/issues/:issue_id/comments` - Create a new comment
pub async fn create_comment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    headers: HeaderMap,
    Path(issue_id): Path<Uuid>,
    Json(req): Json<CreateCommentRequest>,
) -> Result<impl IntoResponse, ApiError> {
    crate::middleware::write_credential::WriteCredential::presented_for_write()?;
    let lang = request_lang(&headers);
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    let mut content = req.resolved_content().trim().to_string();
    if content.is_empty() && req.attachments.is_empty() {
        return Err(ApiError::BadRequest(localize_error("content is required", lang)));
    }

    #[derive(Debug, FromQueryResult)]
    struct IssueContext {
        project_id: Uuid,
        workspace_id: Uuid,
    }

    let (guard, _) = crate::locks::WriterTarget::Issue(issue_id)
        .begin(&state, &claims, bot.as_deref())
        .await?;
    // Verify issue exists and fetch project/workspace context.
    let issue_context = IssueContext::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT wi.project_id, p.workspace_id
            FROM work_items wi
            INNER JOIN projects p ON wi.project_id = p.id
            WHERE wi.id = $1 AND p.workspace_id = $2
        ",
        vec![issue_id.into(), guard.workspace().into()],
    ))
    .one(guard.tx())
    .await?
    .ok_or_else(|| ApiError::NotFound(localize_error("issue not found", lang)))?;

    crate::middleware::scoped_bot::ensure_bot_level(
        guard.tx(),
        bot.as_deref().map(|b| b.bot_id),
        crate::middleware::scoped_bot::Secondary::Project(issue_context.project_id),
        crate::middleware::scoped_bot::Level::Comment,
    )
    .await?;
    let guard = guard.item(issue_context.project_id, issue_id).await?;
    let tx = guard.tx();

    #[derive(Debug, FromQueryResult)]
    struct UserInfo {
        name: String,
        email: String,
    }

    let author = UserInfo::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT name, email FROM users WHERE id = $1",
        vec![user_id.into()],
    ))
    .one(tx)
    .await?;

    let actor_name = mentions::actor_display_name(tx, user_id).await?;

    let resolved = mentions::resolve_in_workspace(
        tx,
        issue_context.workspace_id,
        &content,
        &req.mentions.unwrap_or_default(),
    )
    .await?;
    let mention_user_ids = people_to_tell(&resolved, user_id);

    // A connected application may not mention an agent: that would start its task. Refused before
    // the comment is written.
    crate::oauth::delegated::refuse_agent_dispatch(tx, &mention_user_ids).await?;

    if let Err(error) = super::upload::slots::append_attachments(
        tx,
        guard.workspace(),
        issue_context.project_id,
        &req.attachments,
        &mut content,
    )
    .await
    {
        if matches!(
            error,
            ApiError::Coded {
                code: "attachment_unavailable",
                ..
            }
        ) {
            return Ok((axum::http::StatusCode::UNPROCESSABLE_ENTITY, error).into_response());
        }
        return Err(error);
    }
    let inserted = insert_comment(tx, issue_id, user_id, &content, &resolved).await?;
    let comment_id = inserted.id;
    let now = inserted.created_at;

    let issue = issue_of(issue_context.workspace_id, issue_context.project_id, issue_id);
    ai_task_reply_mentions::notify(tx, &issue, comment_id, &actor_name, &mention_user_ids).await?;

    guard.commit().await?;

    // Dispatch after the comment and the inbox rows commit. A failure leaves them in place.
    // The audience is the workspace membership. Dispatch still starts no task for a runner this
    // project has not enabled, or a bot that cannot read the project. A chain refusal stores the
    // mention and starts no task; that bot is listed so the comment webhook does not start a second one.
    let dispatched = if mention_user_ids.is_empty() {
        ai_task_reply_mentions::MentionDispatchResult::default()
    } else {
        ai_task_reply_mentions::dispatch_mentions(
            &state.db,
            &MentionDispatch {
                issue,
                actor_id: user_id,
                comment_id,
                body: content.clone(),
                told: mention_user_ids.clone(),
                cause_task: None,
            },
        )
        .await?
    };

    trigger_webhooks_after_ai_tasks(
        state.clone(),
        TriggerContext {
            event: WebhookEvent::CommentCreated,
            workspace_id: issue_context.workspace_id,
            project_id: issue_context.project_id,
            actor_id: user_id,
            issue_id: Some(issue_id),
            comment_id: Some(comment_id),
            label_id: None,
            sprint_id: None,
            changes: None,
            mentions: mention_user_ids.clone(),
            extra_data: None,
        },
        dispatched.task_bots,
    );

    let shown = show_people(&state.db, issue_context.workspace_id, [user_id], &[&resolved]).await?;
    Ok(ApiResponse::success(CommentResponse {
        id: comment_id,
        work_item_id: issue_id,
        author_id: Some(user_id),
        author_name: author.as_ref().map(|a| a.name.clone()),
        author_email: author.as_ref().map(|a| a.email.clone()),
        author: shown.get(&user_id).cloned(),
        mentions: mentions::mention_people(&resolved, &shown),
        body: content,
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
        warnings: dispatched.warnings,
        mention_tasks: dispatched.mention_tasks,
    })
    .into_response())
}

/// Comments of a work item in one page of the list, and the most one request may ask for.
const COMMENTS_PER_PAGE: i64 = 20;
const MAX_COMMENTS_PER_PAGE: i64 = 100;

/// GET /`api/v1/issues/:issue_id/comments` - List one page of comments in the requested order.
pub async fn list_comments(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(issue_id): Path<Uuid>,
    Query(query): Query<CommentListQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let _user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let extensions = build_auth_extensions(claims, bot);

    #[derive(Debug, FromQueryResult)]
    struct IssueWorkspace {
        workspace_id: Uuid,
    }

    let issue = IssueWorkspace::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT p.workspace_id
            FROM work_items wi
            INNER JOIN projects p ON wi.project_id = p.id
            WHERE wi.id = $1
        ",
        vec![issue_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(paging::issue_not_found)?;

    require_workspace_access(&state, &extensions, issue.workspace_id).await?;

    let window = query.resolve(&state.db, issue_id).await?;
    let paging = window.paging;
    let direction = window.order.sql_direction();
    let comparison = window.order.sql_comparison();

    #[derive(Debug, FromQueryResult)]
    struct CommentRow {
        id: Uuid,
        work_item_id: Uuid,
        author_id: Option<Uuid>,
        author_name: Option<String>,
        author_email: Option<String>,
        body: String,
        mentions: serde_json::Value,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
    }

    let mut comments = CommentRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r"
            SELECT c.id, c.work_item_id, c.author_id,
                   CASE WHEN $2 AND m.user_id IS NULL THEN NULL ELSE u.name END AS author_name,
                   CASE WHEN $2 AND m.user_id IS NULL THEN NULL ELSE u.email END AS author_email,
                   c.body, c.mentions, c.created_at, c.updated_at
            FROM comments c
            LEFT JOIN users u ON c.author_id = u.id
            LEFT JOIN workspace_members m ON m.workspace_id = $3 AND m.user_id = c.author_id
            WHERE c.work_item_id = $1
              AND ($6::timestamptz IS NULL OR (c.created_at, c.id) {comparison} ($6, $7::uuid))
              AND ($8::timestamptz IS NULL OR c.created_at {time_comparison} $8)
            ORDER BY c.created_at {direction}, c.id {direction}
            LIMIT $4 OFFSET $5
        ",
            time_comparison = window.time_comparison
        ),
        // A connected application sees the name and email of an author only while the author is a
        // member of the connected workspace; a person who has left stays a bare id.
        vec![
            issue_id.into(),
            crate::oauth::delegated::current().is_some().into(),
            issue.workspace_id.into(),
            (paging.per_page + 1).into(),
            paging.offset().into(),
            window.position.map(|p| p.created_at).into(),
            window.position.map(|p| p.id).into(),
            window.created_after.into(),
        ],
    ))
    .all(&state.db)
    .await?;

    let next_cursor = if i64::try_from(comments.len()).map_err(|_| ApiError::internal())? > paging.per_page {
        comments.pop();
        comments
            .last()
            .map(|row| CommentCursor::encode(row.created_at, row.id, window.order))
            .transpose()?
    } else {
        None
    };

    #[derive(Debug, FromQueryResult)]
    struct CommentCount {
        total: i64,
    }
    let total = CommentCount::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS total FROM comments WHERE work_item_id = $1",
        vec![issue_id.into()],
    ))
    .one(&state.db)
    .await?
    .map_or(0, |row| row.total);

    let stored: Vec<Vec<Mention>> = comments.iter().map(|c| mentions::from_json(&c.mentions)).collect();
    let stored_refs: Vec<&[Mention]> = stored.iter().map(Vec::as_slice).collect();
    let shown = show_people(
        &state.db,
        issue.workspace_id,
        comments.iter().filter_map(|c| c.author_id),
        &stored_refs,
    )
    .await?;
    let response: Vec<CommentResponse> = comments
        .into_iter()
        .zip(&stored)
        .map(|(c, mentioned)| CommentResponse {
            id: c.id,
            work_item_id: c.work_item_id,
            author_id: c.author_id,
            author_name: c.author_name,
            author_email: c.author_email,
            author: c.author_id.and_then(|id| shown.get(&id).cloned()),
            mentions: mentions::mention_people(mentioned, &shown),
            body: c.body,
            created_at: c.created_at.to_rfc3339(),
            updated_at: c.updated_at.to_rfc3339(),
            warnings: Vec::new(),
            mention_tasks: Vec::new(),
        })
        .collect();

    let page = PaginatedData::page(response, total, paging);
    Ok(ApiResponse::success(CommentPage::new(
        page,
        window.page_mode,
        next_cursor,
    )))
}

/// One comment with the project it belongs to, for callers that resolve the owner of a comment id.
#[derive(Debug, Serialize)]
pub struct CommentDetailResponse {
    pub id: Uuid,
    pub work_item_id: Uuid,
    pub project_id: Uuid,
    pub author_id: Option<Uuid>,
    pub author_name: Option<String>,
    pub author: Option<Person>,
    pub mentions: Vec<MentionedPerson>,
    pub content: String,
    pub created_at: String,
    pub updated_at: String,
}

/// GET /`api/v1/comments/:id` - Read one comment
pub async fn get_comment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(comment_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let _user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let extensions = build_auth_extensions(claims, bot);

    #[derive(Debug, FromQueryResult)]
    struct CommentOwner {
        workspace_id: Uuid,
    }

    let owner = CommentOwner::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT p.workspace_id
            FROM comments c
            INNER JOIN work_items wi ON c.work_item_id = wi.id
            INNER JOIN projects p ON wi.project_id = p.id
            WHERE c.id = $1
        ",
        vec![comment_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("comment not found".to_string()))?;

    require_workspace_access(&state, &extensions, owner.workspace_id).await?;

    #[derive(Debug, FromQueryResult)]
    struct CommentRow {
        id: Uuid,
        work_item_id: Uuid,
        project_id: Uuid,
        author_id: Option<Uuid>,
        author_name: Option<String>,
        body: String,
        mentions: serde_json::Value,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
    }

    // The author is named by the same rule as in the list of an issue's comments.
    let comment = CommentRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT c.id, c.work_item_id, wi.project_id, c.author_id,
                   CASE WHEN $2 AND m.user_id IS NULL THEN NULL ELSE u.name END AS author_name,
                   c.body, c.mentions, c.created_at, c.updated_at
            FROM comments c
            INNER JOIN work_items wi ON c.work_item_id = wi.id
            LEFT JOIN users u ON c.author_id = u.id
            LEFT JOIN workspace_members m ON m.workspace_id = $3 AND m.user_id = c.author_id
            WHERE c.id = $1
        ",
        vec![
            comment_id.into(),
            crate::oauth::delegated::current().is_some().into(),
            owner.workspace_id.into(),
        ],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("comment not found".to_string()))?;

    let stored = mentions::from_json(&comment.mentions);
    let shown = show_people(&state.db, owner.workspace_id, comment.author_id, &[&stored]).await?;
    Ok(ApiResponse::success(CommentDetailResponse {
        id: comment.id,
        work_item_id: comment.work_item_id,
        project_id: comment.project_id,
        author_id: comment.author_id,
        author_name: comment.author_name,
        author: comment.author_id.and_then(|id| shown.get(&id).cloned()),
        mentions: mentions::mention_people(&stored, &shown),
        content: comment.body,
        created_at: comment.created_at.to_rfc3339(),
        updated_at: comment.updated_at.to_rfc3339(),
    }))
}

/// PUT /api/v1/comments/:id - Update a comment
pub async fn update_comment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    headers: HeaderMap,
    Path(comment_id): Path<Uuid>,
    Json(req): Json<UpdateCommentRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let lang = request_lang(&headers);
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    let content = req.resolved_content().trim().to_string();
    if content.is_empty() {
        return Err(ApiError::BadRequest(localize_error("content cannot be empty", lang)));
    }

    // Get comment and verify author.
    #[derive(Debug, FromQueryResult)]
    struct CommentContext {
        author_id: Option<Uuid>,
        work_item_id: Uuid,
        project_id: Uuid,
        workspace_id: Uuid,
        mentions: serde_json::Value,
    }

    let comment = CommentContext::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT c.author_id, c.work_item_id, wi.project_id, p.workspace_id, c.mentions
            FROM comments c
            INNER JOIN work_items wi ON c.work_item_id = wi.id
            INNER JOIN projects p ON wi.project_id = p.id
            WHERE c.id = $1
        ",
        vec![comment_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("comment not found".to_string()))?;

    if comment.author_id != Some(user_id) {
        return Err(ApiError::Forbidden("only the comment author can update it".to_string()));
    }

    let actor_name = mentions::actor_display_name(&state.db, user_id).await?;

    let resolved = mentions::resolve_in_workspace(
        &state.db,
        comment.workspace_id,
        &content,
        &req.mentions.unwrap_or_default(),
    )
    .await?;
    // An edit tells only the people it adds; the others were told when they were first mentioned.
    let before = mentions::ids(&mentions::from_json(&comment.mentions));
    let mention_user_ids: Vec<Uuid> = people_to_tell(&resolved, user_id)
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();

    let now = platform::timestamp::Timestamp::now();
    let detail = serde_json::json!({
        "comment_id": comment_id.to_string(),
    });

    let tx = state.db.begin().await?;

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE comments SET body = $1, updated_at = $2, mentions = $4::jsonb WHERE id = $3",
        vec![
            content.clone().into(),
            now.into(),
            comment_id.into(),
            mentions::to_json(&resolved).into(),
        ],
    ))
    .await?;

    write_activity(&tx, comment.work_item_id, user_id, "comment_edited", &detail, now).await?;

    let issue = issue_of(comment.workspace_id, comment.project_id, comment.work_item_id);
    ai_task_reply_mentions::notify(&tx, &issue, comment_id, &actor_name, &mention_user_ids).await?;

    tx.commit().await?;

    // Fetch updated comment with author info.
    #[derive(Debug, FromQueryResult)]
    struct CommentRow {
        id: Uuid,
        work_item_id: Uuid,
        author_id: Option<Uuid>,
        author_name: Option<String>,
        author_email: Option<String>,
        body: String,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
    }

    let updated = CommentRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT c.id, c.work_item_id, c.author_id, u.name as author_name, u.email as author_email,
                   c.body, c.created_at, c.updated_at
            FROM comments c
            LEFT JOIN users u ON c.author_id = u.id
            WHERE c.id = $1
        ",
        vec![comment_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or(ApiError::Internal)?;

    trigger_webhooks(
        state.clone(),
        TriggerContext {
            event: WebhookEvent::CommentUpdated,
            workspace_id: comment.workspace_id,
            project_id: comment.project_id,
            actor_id: user_id,
            issue_id: Some(comment.work_item_id),
            comment_id: Some(comment_id),
            label_id: None,
            sprint_id: None,
            changes: None,
            mentions: people_to_tell(&resolved, user_id),
            extra_data: None,
        },
    );

    let shown = show_people(&state.db, comment.workspace_id, updated.author_id, &[&resolved]).await?;
    Ok(ApiResponse::success(CommentResponse {
        id: updated.id,
        work_item_id: updated.work_item_id,
        author_id: updated.author_id,
        author_name: updated.author_name,
        author_email: updated.author_email,
        author: updated.author_id.and_then(|id| shown.get(&id).cloned()),
        mentions: mentions::mention_people(&resolved, &shown),
        body: updated.body,
        created_at: updated.created_at.to_rfc3339(),
        updated_at: updated.updated_at.to_rfc3339(),
        warnings: Vec::new(),
        mention_tasks: Vec::new(),
    }))
}

/// DELETE /api/v1/comments/:id - Delete a comment
pub async fn delete_comment(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(comment_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let extensions = build_auth_extensions(claims, bot);

    // Get comment context.
    #[derive(Debug, FromQueryResult)]
    struct CommentInfo {
        author_id: Option<Uuid>,
        workspace_id: Uuid,
        project_id: Uuid,
        work_item_id: Uuid,
        body: String,
        author_name: Option<String>,
        mentions: serde_json::Value,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
        title: String,
        sequence_number: i32,
        project_key: String,
    }

    let comment_info = CommentInfo::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT c.author_id, p.workspace_id, wi.project_id, c.work_item_id, c.body,
                   u.name AS author_name, c.mentions, c.created_at, c.updated_at,
                   wi.title, wi.sequence_number, p.key AS project_key
            FROM comments c
            INNER JOIN work_items wi ON c.work_item_id = wi.id
            INNER JOIN projects p ON wi.project_id = p.id
            LEFT JOIN users u ON c.author_id = u.id
            WHERE c.id = $1
        ",
        vec![comment_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("comment not found".to_string()))?;

    // Check if user is the author.
    let is_author = comment_info.author_id == Some(user_id);

    if !is_author {
        let (_, role, _) = require_workspace_access(&state, &extensions, comment_info.workspace_id).await?;
        if role != "owner" && role != "admin" {
            return Err(ApiError::Forbidden(
                "only the comment author or workspace owner/admin can delete comments".to_string(),
            ));
        }
    }

    let preview: String = comment_info.body.chars().take(20).collect();
    let detail = serde_json::json!({
        "comment_id": comment_id.to_string(),
        "content_preview": preview,
    });
    let now = platform::timestamp::Timestamp::now();

    let tx = state.db.begin().await?;

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "DELETE FROM comments WHERE id = $1",
        vec![comment_id.into()],
    ))
    .await?;

    write_activity(&tx, comment_info.work_item_id, user_id, "comment_deleted", &detail, now).await?;

    tx.commit().await?;

    let deleted_comment_payload = serde_json::json!({
        "comment": {
            "id": comment_id.to_string(),
            "issue_id": comment_info.work_item_id.to_string(),
            "content": comment_info.body,
            "author_id": comment_info.author_id.map(|id| id.to_string()),
            "author_name": comment_info.author_name.unwrap_or_default(),
            "created_at": comment_info.created_at.to_rfc3339(),
            "updated_at": comment_info.updated_at.to_rfc3339(),
        },
        "issue": {
            "id": comment_info.work_item_id.to_string(),
            "key": identifier(&comment_info.project_key, comment_info.sequence_number),
            "title": comment_info.title,
        }
    });

    trigger_webhooks(
        state.clone(),
        TriggerContext {
            event: WebhookEvent::CommentDeleted,
            workspace_id: comment_info.workspace_id,
            project_id: comment_info.project_id,
            actor_id: user_id,
            issue_id: Some(comment_info.work_item_id),
            comment_id: Some(comment_id),
            label_id: None,
            sprint_id: None,
            changes: None,
            mentions: mentions::ids(&mentions::from_json(&comment_info.mentions)),
            extra_data: Some(deleted_comment_payload),
        },
    );

    Ok(ApiResponse::ok())
}

#[cfg(test)]
mod tenant_scoping_tests {
    use crate::routes::context::tenant_fixture::{seed_bot_user, seed_tenant};
    use crate::scratch_or_skip;
    use crate::services::ai_task_reply_mentions::mentioned_bot_ids;

    /// V6. The bot lookup behind an `@` mention was a bare
    /// `SELECT 1 FROM users WHERE id = $1 AND entity_type = 'bot'` with no tenant predicate, so
    /// mentioning another tenant's bot id queued an `ai_tasks` row for that bot carrying
    /// attacker-controlled comment text. The mention-notification path in the same file already
    /// filtered every mentioned id through `workspace_members`.
    #[tokio::test]
    async fn a_bot_from_another_workspace_is_not_a_mention_target() {
        let scratch = scratch_or_skip!("v6_mentioned_bots");
        let a = seed_tenant(&scratch.db, "a").await;
        let b = seed_tenant(&scratch.db, "b").await;

        let my_bot = seed_bot_user(&scratch.db, &a).await;
        let their_bot = seed_bot_user(&scratch.db, &b).await;

        let reachable = mentioned_bot_ids(&scratch.db, &[my_bot, their_bot], a.workspace_id)
            .await
            .expect("the mention lookup runs");

        assert_eq!(
            reachable,
            vec![my_bot],
            "only a bot of the comment's own workspace may be reached, got {reachable:?}"
        );

        scratch.drop_self().await;
    }

    /// A human member of the same workspace is still not treated as a bot.
    #[tokio::test]
    async fn a_human_member_is_not_a_mention_target() {
        let scratch = scratch_or_skip!("v6_human_not_bot");
        let a = seed_tenant(&scratch.db, "a").await;

        let reachable = mentioned_bot_ids(&scratch.db, &[a.member_id], a.workspace_id)
            .await
            .expect("the mention lookup runs");

        assert!(reachable.is_empty(), "a human member is not a bot, got {reachable:?}");

        scratch.drop_self().await;
    }
}
