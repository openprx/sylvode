//! Workspace-wide item selection and atomic milestone assignment.
mod authority;

use std::collections::{HashMap, HashSet};

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{AccessMode, ConnectionTrait, DbBackend, FromQueryResult, IsolationLevel, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::{
    error::ApiError,
    locks::{self, ProjMode, WriteCredential, WriterScope, WsMode},
    middleware::{bot_auth::BotAuthContext, scoped_bot::caller_projects},
    response::{ApiResponse, Paging},
    services::issues::{IssueRef, insert_activity},
    webhook_trigger::{TriggerContext, WebhookEvent, trigger_webhooks},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateQuery {
    project_id: Option<Uuid>,
    state: Option<String>,
    assignee_id: Option<Uuid>,
    search: Option<String>,
    exclude_milestone_id: Option<Uuid>,
    page: Option<i64>,
}

#[derive(FromQueryResult, Serialize)]
struct Candidate {
    id: Uuid,
    identifier: String,
    title: String,
    state: String,
    project_name: String,
    milestone_id: Option<Uuid>,
    milestone_name: Option<String>,
}

pub async fn candidates(
    State(app): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Query(query): Query<CandidateQuery>,
) -> Result<impl IntoResponse, ApiError> {
    if let Some(ctx) = &bot {
        ctx.require_workspace(workspace_id)?;
    }
    let tx = app
        .db
        .begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly))
        .await?;
    authority::verify_reader(&tx, workspace_id, &claims, bot.as_deref()).await?;
    let projects = caller_projects(&tx, bot.as_ref().map(|ctx| ctx.bot_id)).await?;
    let visible = match crate::oauth::delegated::current().as_deref().map(|app| &app.projects) {
        Some(crate::oauth::scopes::ProjectScope::Selected(ids)) => {
            Some(ids.iter().copied().filter(|id| projects.allows(*id)).collect())
        }
        _ => projects.ids(),
    };
    let paging = Paging {
        page: query.page.unwrap_or(1).max(1),
        per_page: 20,
    };
    let mut items = Candidate::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"SELECT wi.id, p.key || '-' || wi.sequence_number AS identifier, wi.title, wi.state,
                 p.name AS project_name, wi.milestone_id, m.name AS milestone_name
          FROM work_items wi JOIN projects p ON p.id = wi.project_id
          LEFT JOIN milestones m ON m.id = wi.milestone_id AND m.workspace_id = p.workspace_id
          WHERE p.workspace_id = $1 AND ($2::uuid[] IS NULL OR p.id = ANY($2))
            AND ($3::uuid IS NULL OR p.id = $3) AND ($4::text IS NULL OR wi.state = $4)
            AND ($5::uuid IS NULL OR wi.assignee_id = $5)
            AND ($6::text IS NULL OR strpos(lower(wi.title), lower($6)) > 0
                 OR strpos(lower(p.key || '-' || wi.sequence_number), lower($6)) > 0)
            AND ($7::uuid IS NULL OR wi.milestone_id IS DISTINCT FROM $7)
          ORDER BY p.key, p.id, wi.sequence_number, wi.id LIMIT $8 OFFSET $9",
        vec![
            workspace_id.into(),
            visible.into(),
            query.project_id.into(),
            query.state.into(),
            query.assignee_id.into(),
            query.search.into(),
            query.exclude_milestone_id.into(),
            (paging.per_page + 1).into(),
            paging.offset().into(),
        ],
    ))
    .all(&tx)
    .await?;
    tx.commit().await?;
    let has_more = items.len() > 20;
    items.truncate(20);
    Ok(ApiResponse::success(json!({"items": items, "has_more": has_more})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetMilestoneItems {
    milestone_id: Option<Uuid>,
    #[serde(default)]
    add: Vec<ItemSelection>,
    #[serde(default)]
    remove: Vec<ItemSelection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemSelection {
    work_item_id: Uuid,
    #[serde(deserialize_with = "Option::deserialize")]
    from: Option<Uuid>,
}

impl SetMilestoneItems {
    fn expected_sources(&self) -> Result<HashMap<Uuid, Option<Uuid>>, ApiError> {
        let count = self.add.len() + self.remove.len();
        if !(1..=200).contains(&count) {
            return Err(ApiError::bad_request_coded(
                "milestone_item_count",
                "select between 1 and 200 items",
            ));
        }
        if !self.add.is_empty() && self.milestone_id.is_none() {
            return Err(ApiError::bad_request_coded(
                "milestone_required",
                "add requires a destination milestone",
            ));
        }
        if self.milestone_id.is_some() && self.remove.iter().any(|item| item.from != self.milestone_id) {
            return Err(ApiError::bad_request_coded(
                "milestone_remove_source",
                "removed items must come from the specified milestone",
            ));
        }
        let expected: HashMap<_, _> = self
            .add
            .iter()
            .chain(&self.remove)
            .map(|item| (item.work_item_id, item.from))
            .collect();
        if expected.len() != count {
            return Err(ApiError::bad_request_coded(
                "milestone_item_duplicate",
                "an item was selected twice",
            ));
        }
        Ok(expected)
    }
}

struct LockedItem {
    id: Uuid,
    project_id: Uuid,
    milestone_id: Option<Uuid>,
    destination: Option<Uuid>,
}

fn refused() -> ApiError {
    ApiError::Coded {
        status: 403,
        code: "milestone_items_unavailable",
        message: "one or more work items are unavailable".into(),
        details: None,
    }
}

pub async fn set_items(
    State(app): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<SetMilestoneItems>,
) -> Result<impl IntoResponse, ApiError> {
    let expected = request.expected_sources()?;
    let tool_call = authority::tool_call(bot.as_deref(), &headers);
    if let Some(ctx) = &bot {
        ctx.require_workspace(workspace_id)?;
    }
    let credential = WriteCredential::from_auth(&claims, bot.as_deref())?;
    let actor_id = credential.actor();
    let guard = locks::begin(&app.db, workspace_id, WsMode::Guard).await?;
    let (actor, _) = guard.credential(&credential, WriterScope::Project).await?;
    let destination = request.milestone_id.filter(|_| !request.add.is_empty());
    let map_destination = |error| match error {
        ApiError::BadRequest(_) if tool_call => refused(),
        ApiError::BadRequest(_) => ApiError::bad_request_coded("not_assignable", super::NOT_ASSIGNABLE),
        other => other,
    };
    let locks = actor.milestone(destination, false).await.map_err(map_destination)?;
    if let Some(id) = destination {
        super::ensure_locked_milestone_open(locks.tx(), id, workspace_id)
            .await
            .map_err(map_destination)?;
    }
    let ids: Vec<_> = expected.keys().copied().collect();
    let project_ids = authority::owners(locks.tx(), workspace_id, &ids).await?;
    authority::require_write(locks.tx(), credential.bot_id(), &project_ids).await?;
    let (locks, locked_rows) = if tool_call {
        locks
            .projects(&project_ids, ProjMode::Share)
            .await
            .map_err(authority::selection_error)?
            .work_item_policies(&project_ids)
            .await
            .map_err(authority::selection_error)?
            .selected_items(&project_ids, &ids)
            .await
    } else {
        locks.selected_items(&project_ids, &ids).await
    }
    .map_err(authority::selection_error)?;
    let additions: HashSet<_> = request.add.iter().map(|item| item.work_item_id).collect();
    let mut rows = Vec::with_capacity(locked_rows.len());
    for row in locked_rows {
        let id = row.try_get("", "id")?;
        rows.push(LockedItem {
            id,
            project_id: row.try_get("", "project_id")?,
            milestone_id: row.try_get("", "milestone_id")?,
            destination: destination.filter(|_| additions.contains(&id)),
        });
    }
    let tx = locks.tx();
    // Check every permission before disclosing even a stale selection.
    rows.retain(|row| row.milestone_id != row.destination);
    if rows.iter().any(|row| expected.get(&row.id) != Some(&row.milestone_id)) {
        return Err(ApiError::conflict_coded(
            "milestone_selection_changed",
            "the selection has changed; refresh it",
            None,
        ));
    }
    let now = Timestamp::now();
    let changed: Vec<_> = rows.iter().map(|item| item.id).collect();
    let assigned: Vec<_> = rows
        .iter()
        .filter(|item| item.destination.is_some())
        .map(|item| item.id)
        .collect();
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE work_items SET milestone_id = CASE WHEN id = ANY($1) THEN $2::uuid END,
         updated_at = $3 WHERE id = ANY($4)",
        vec![assigned.into(), request.milestone_id.into(), now.into(), changed.into()],
    ))
    .await?;
    for row in &rows {
        let issue = IssueRef {
            id: row.id,
            project_id: row.project_id,
            workspace_id,
        };
        insert_activity(
            tx,
            &issue,
            actor_id,
            "milestone_changed",
            &json!({"from": row.milestone_id, "to": row.destination}),
            now,
        )
        .await?;
    }
    locks.commit().await?;
    for row in &rows {
        trigger_webhooks(
            app.clone(),
            TriggerContext {
                event: WebhookEvent::IssueUpdated,
                workspace_id,
                project_id: row.project_id,
                actor_id,
                issue_id: Some(row.id),
                comment_id: None,
                label_id: None,
                sprint_id: None,
                changes: Some(json!({"milestone_id": {"old": row.milestone_id, "new": row.destination}})),
                mentions: Vec::new(),
                extra_data: None,
            },
        );
    }
    Ok(ApiResponse::success(json!({"changed": rows.len()})))
}
