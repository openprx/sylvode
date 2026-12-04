// Local SQL row types stay beside the queries whose column shapes they mirror.
#![allow(clippy::items_after_statements)]

use axum::{
    Extension,
    extract::{Query, State},
    response::IntoResponse,
};
use std::collections::HashMap;

use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::ApiError,
    middleware::{bot_auth::BotAuthContext, scoped_bot::caller_projects},
    response::{ApiResponse, PaginatedData},
    services::{
        issue_view::identifier,
        mentions::{self, Audience, Person},
    },
};

#[derive(Debug, Deserialize)]
pub struct MyIssuesQuery {
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_issues_per_page")]
    pub per_page: i64,
    pub exclude_done: Option<bool>,
    pub workspace_id: Option<Uuid>,
    pub state: Option<String>,
    pub priority: Option<String>,
}

const fn default_issues_per_page() -> i64 {
    20
}

#[derive(Debug, Deserialize)]
pub struct PaginationQuery {
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_per_page")]
    pub per_page: i64,
}

const fn default_page() -> i64 {
    1
}

const fn default_per_page() -> i64 {
    10
}

#[derive(Debug, Serialize)]
pub struct MyIssueResponse {
    pub sprints: serde_json::Value,
    pub id: Uuid,
    /// The short identifier, `{project key}-{sequence number}`.
    pub identifier: String,
    pub project_id: Uuid,
    pub workspace_id: Uuid,
    pub project_name: String,
    pub title: String,
    pub state: String,
    pub priority: String,
    pub assignee_id: Option<Uuid>,
    pub due_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct MyActivityResponse {
    pub id: Uuid,
    pub issue_id: Uuid,
    /// The short identifier of the work item, `{project key}-{sequence number}`.
    pub identifier: String,
    pub project_id: Uuid,
    pub workspace_id: Uuid,
    pub project_name: String,
    pub issue_title: String,
    pub user_id: Option<Uuid>,
    pub author_name: Option<String>,
    pub action: String,
    pub detail: serde_json::Value,
    pub created_at: String,
}

/// The activity feed of the caller: the entries (paged shape) and the people they refer to.
#[derive(Serialize)]
pub struct MyActivityList {
    #[serde(flatten)]
    pub page: PaginatedData<MyActivityResponse>,
    /// Every person an entry names (actor, assignee before and after), by id, as in the activity
    /// answer of one work item. A client shows `name`, never an id.
    pub people: HashMap<Uuid, Person>,
}

/// GET /api/v1/my/issues - List issues assigned to current user across workspaces
pub async fn get_my_issues(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Query(query): Query<MyIssuesQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    let page = query.page.max(1);
    let per_page = query.per_page.clamp(1, 100);
    let offset = (page - 1) * per_page;
    let exclude_done = query.exclude_done.unwrap_or(false);
    let workspace_id = query.workspace_id;
    let state_filter = query
        .state
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToString::to_string);
    let priority_filter = query
        .priority
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToString::to_string);
    // A scoped bot sees the rows of the projects it can read only; the count and the page use the
    // same filter.
    let readable = caller_projects(&state.db, bot.as_ref().map(|Extension(bot_ctx)| bot_ctx.bot_id))
        .await?
        .ids();

    #[derive(Debug, FromQueryResult)]
    struct MyIssueRow {
        sprints: serde_json::Value,
        id: Uuid,
        project_id: Uuid,
        workspace_id: Uuid,
        project_key: String,
        sequence_number: i32,
        project_name: String,
        title: String,
        state: String,
        priority: String,
        assignee_id: Option<Uuid>,
        due_at: Option<platform::timestamp::Timestamp>,
        updated_at: platform::timestamp::Timestamp,
    }

    #[derive(Debug, FromQueryResult)]
    struct CountRow {
        count: i64,
    }

    let total_result = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT COUNT(*) as count
            FROM work_items wi
            INNER JOIN projects p ON wi.project_id = p.id
            WHERE wi.assignee_id = $1
              AND ($2::uuid[] IS NULL OR p.id = ANY($2))
              AND ($3::boolean = false OR wi.state <> 'done')
              AND ($4::uuid IS NULL OR p.workspace_id = $4)
              AND ($5::text IS NULL OR wi.state = $5)
              AND ($6::text IS NULL OR wi.priority = $6)
              AND (
                EXISTS (
                    SELECT 1
                    FROM workspace_members wm
                    WHERE wm.workspace_id = p.workspace_id
                      AND wm.user_id = $1
                )
                OR EXISTS (
                    SELECT 1
                    FROM workspace_bots wb
                    WHERE wb.workspace_id = p.workspace_id
                      AND wb.id = $1
                )
              )
        ",
        vec![
            user_id.into(),
            readable.clone().into(),
            exclude_done.into(),
            workspace_id.into(),
            state_filter.clone().into(),
            priority_filter.clone().into(),
        ],
    ))
    .one(&state.db)
    .await?;

    let total = total_result.map_or(0, |r| r.count);

    let issues = MyIssueRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT wi.id,
                   COALESCE((SELECT sprints FROM work_item_sprint_history WHERE work_item_id=wi.id),'[]') AS sprints,
                   wi.project_id,
                   p.workspace_id,
                   p.name AS project_name,
                   p.key AS project_key,
                   wi.sequence_number,
                   wi.title,
                   wi.state,
                   wi.priority,
                   wi.assignee_id,
                   wi.due_at,
                   wi.updated_at
            FROM work_items wi
            INNER JOIN projects p ON wi.project_id = p.id
            WHERE wi.assignee_id = $1
              AND ($2::uuid[] IS NULL OR p.id = ANY($2))
              AND ($3::boolean = false OR wi.state <> 'done')
              AND ($4::uuid IS NULL OR p.workspace_id = $4)
              AND ($5::text IS NULL OR wi.state = $5)
              AND ($6::text IS NULL OR wi.priority = $6)
              AND (
                EXISTS (
                    SELECT 1
                    FROM workspace_members wm
                    WHERE wm.workspace_id = p.workspace_id
                      AND wm.user_id = $1
                )
                OR EXISTS (
                    SELECT 1
                    FROM workspace_bots wb
                    WHERE wb.workspace_id = p.workspace_id
                      AND wb.id = $1
                )
              )
            ORDER BY
                CASE WHEN wi.state = 'done' THEN 1 ELSE 0 END ASC,
                CASE wi.priority WHEN 'urgent' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 ELSE 3 END ASC,
                wi.updated_at DESC
            LIMIT $7 OFFSET $8
        ",
        vec![
            user_id.into(),
            readable.into(),
            exclude_done.into(),
            workspace_id.into(),
            state_filter.into(),
            priority_filter.into(),
            per_page.into(),
            offset.into(),
        ],
    ))
    .all(&state.db)
    .await?;

    let items: Vec<MyIssueResponse> = issues
        .into_iter()
        .map(|issue| MyIssueResponse {
            sprints: issue.sprints,
            id: issue.id,
            identifier: identifier(&issue.project_key, issue.sequence_number),
            project_id: issue.project_id,
            workspace_id: issue.workspace_id,
            project_name: issue.project_name,
            title: issue.title,
            state: issue.state,
            priority: issue.priority,
            assignee_id: issue.assignee_id,
            due_at: issue.due_at.map(platform::timestamp::Timestamp::to_rfc3339),
            updated_at: issue.updated_at.to_rfc3339(),
        })
        .collect();

    let total_pages = if total == 0 {
        0
    } else {
        (total + per_page - 1) / per_page
    };

    Ok(ApiResponse::success(PaginatedData {
        items,
        total,
        page,
        per_page,
        total_pages,
    }))
}

/// The people the entries name, each read for the workspace of the entry that names them. A person
/// who is active in one of those workspaces is shown as active.
async fn people_of_feed(
    db: &sea_orm::DatabaseConnection,
    items: &[MyActivityResponse],
) -> Result<HashMap<Uuid, Person>, ApiError> {
    let mut wanted: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for item in items {
        wanted
            .entry(item.workspace_id)
            .or_default()
            .extend(super::activity::named_people(item.user_id, &item.action, &item.detail));
    }
    let mut shown: HashMap<Uuid, Person> = HashMap::new();
    for (workspace_id, ids) in wanted {
        let found = mentions::people(db, Audience::of_workspace(workspace_id), &ids, &HashMap::new()).await?;
        for (id, person) in found {
            let keep = shown
                .get(&id)
                .is_some_and(|known| known.state == mentions::PersonState::Active);
            if !keep {
                shown.insert(id, person);
            }
        }
    }
    Ok(shown)
}

/// GET /api/v1/my/activities - List recent workspace activities visible to current user
pub async fn get_my_activities(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Query(pagination): Query<PaginationQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    let page = pagination.page.max(1);
    let per_page = pagination.per_page.clamp(1, 100);
    let offset = (page - 1) * per_page;
    // A scoped bot sees the rows of the projects it can read only; the count and the page use the
    // same filter.
    let readable = caller_projects(&state.db, bot.as_ref().map(|Extension(bot_ctx)| bot_ctx.bot_id))
        .await?
        .ids();

    #[derive(Debug, FromQueryResult)]
    struct MyActivityRow {
        id: Uuid,
        issue_id: Uuid,
        project_key: String,
        sequence_number: i32,
        project_id: Uuid,
        workspace_id: Uuid,
        project_name: String,
        issue_title: String,
        user_id: Option<Uuid>,
        author_name: Option<String>,
        action: String,
        detail: serde_json::Value,
        created_at: platform::timestamp::Timestamp,
    }

    #[derive(Debug, FromQueryResult)]
    struct CountRow {
        count: i64,
    }

    let total_result = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT COUNT(*) as count
            FROM activities a
            INNER JOIN work_items wi ON wi.id = COALESCE(a.issue_id, CASE WHEN a.resource_type = 'issue' THEN a.resource_id END)
            INNER JOIN projects p ON wi.project_id = p.id
            WHERE ($2::uuid[] IS NULL OR p.id = ANY($2))
              AND (
                EXISTS (
                    SELECT 1
                    FROM workspace_members wm
                    WHERE wm.workspace_id = p.workspace_id
                      AND wm.user_id = $1
                )
                OR EXISTS (
                    SELECT 1
                    FROM workspace_bots wb
                    WHERE wb.workspace_id = p.workspace_id
                      AND wb.id = $1
                )
            )
        ",
        vec![user_id.into(), readable.clone().into()],
    ))
    .one(&state.db)
    .await?;

    let total = total_result.map_or(0, |r| r.count);

    let activities = MyActivityRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT a.id,
                   COALESCE(a.issue_id, CASE WHEN a.resource_type = 'issue' THEN a.resource_id END) AS issue_id,
                   p.key AS project_key,
                   wi.sequence_number,
                   wi.project_id,
                   p.workspace_id,
                   p.name AS project_name,
                   wi.title AS issue_title,
                   COALESCE(a.user_id, a.actor_id) AS user_id,
                   u.name AS author_name,
                   COALESCE(a.action, a.event_type) AS action,
                   COALESCE(a.detail, a.payload, '{}'::jsonb) AS detail,
                   a.created_at
            FROM activities a
            INNER JOIN work_items wi ON wi.id = COALESCE(a.issue_id, CASE WHEN a.resource_type = 'issue' THEN a.resource_id END)
            INNER JOIN projects p ON wi.project_id = p.id
            LEFT JOIN users u ON u.id = COALESCE(a.user_id, a.actor_id)
            WHERE ($2::uuid[] IS NULL OR p.id = ANY($2))
              AND (
                EXISTS (
                    SELECT 1
                    FROM workspace_members wm
                    WHERE wm.workspace_id = p.workspace_id
                      AND wm.user_id = $1
                )
                OR EXISTS (
                    SELECT 1
                    FROM workspace_bots wb
                    WHERE wb.workspace_id = p.workspace_id
                      AND wb.id = $1
                )
            )
            ORDER BY a.created_at DESC
            LIMIT $3 OFFSET $4
        ",
        vec![user_id.into(), readable.into(), per_page.into(), offset.into()],
    ))
    .all(&state.db)
    .await?;

    let items: Vec<MyActivityResponse> = activities
        .into_iter()
        .map(|activity| MyActivityResponse {
            id: activity.id,
            issue_id: activity.issue_id,
            identifier: identifier(&activity.project_key, activity.sequence_number),
            project_id: activity.project_id,
            workspace_id: activity.workspace_id,
            project_name: activity.project_name,
            issue_title: activity.issue_title,
            user_id: activity.user_id,
            author_name: activity.author_name,
            action: activity.action,
            detail: activity.detail,
            created_at: activity.created_at.to_rfc3339(),
        })
        .collect();

    let total_pages = if total == 0 {
        0
    } else {
        (total + per_page - 1) / per_page
    };

    let people = people_of_feed(&state.db, &items).await?;

    Ok(ApiResponse::success(MyActivityList {
        page: PaginatedData {
            items,
            total,
            page,
            per_page,
            total_pages,
        },
        people,
    }))
}
