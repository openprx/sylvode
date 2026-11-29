// Domain-specific local names remain explicit for audit readability.
// Local SQL row types stay beside the queries whose column shapes they mirror.
#![allow(clippy::items_after_statements, clippy::similar_names)]

mod insights;
mod membership;
use crate::locks::WriterTarget;
use crate::middleware::bot_auth::{BotAuthContext, require_workspace_access};
use axum::http::HeaderMap;
use axum::{
    Extension, Json,
    extract::{Path, State},
    response::IntoResponse,
};
pub use insights::{sprint_retro, sprint_stats};
use membership::Writer;
pub use membership::{add_item_sprint, remove_item_sprint, update_sprint_items};
pub(crate) use membership::{authorize_project, check_ids, item_tool, unavailable, uniform};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use time::Date;
use uuid::Uuid;

use crate::{
    entities::ISO_DATE_FORMAT,
    error::ApiError,
    request::nullable,
    response::{ApiResponse, PaginatedData},
    services::{
        sprint_moves::{self, sql},
        workflow_service::{
            finished_state_keys, resolve_effective_workflow_for_project,
            resolve_effective_workflow_for_project_with_conn,
        },
    },
    webhook_trigger::{TriggerContext, WebhookEvent, trigger_webhooks},
};

#[derive(Debug, Serialize)]
pub struct SprintResponse {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub description: String,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    /// Only on the answer that completed or cancelled the sprint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollover: Option<RolloverSummary>,
    /// Only in the project's sprint list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<SprintProgress>,
}

/// The work items of a sprint and how many of them are in a finished state of the project's
/// workflow.
#[derive(Debug, Serialize)]
pub struct SprintProgress {
    pub total: i64,
    pub done: i64,
}

/// What completing or cancelling a sprint did with its unfinished work items.
#[derive(Debug, Serialize)]
pub struct RolloverSummary {
    pub moved_count: i64,
    /// The destination sprint, or `null` for the backlog.
    pub target_sprint_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSprintRequest {
    pub name: String,
    pub description: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub add_work_item_id: Option<Uuid>,
}

/// `PUT /sprints/{id}`: a key that is absent leaves the field alone. `start_date` and `end_date`
/// also accept `null`, which clears them; `null` on any other field is refused.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::option_option,
    reason = "absent, null and a value are three different requests"
)]
pub struct UpdateSprintRequest {
    #[serde(default, deserialize_with = "nullable")]
    pub name: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub description: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub start_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub end_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub status: Option<Option<String>>,
    pub unfinished: Option<Unfinished>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Unfinished {
    Backlog,
    Sprint { target_sprint_id: Uuid },
}

/// The value of a field that cannot be cleared: `null` is a request error, not "no change".
#[allow(
    clippy::option_option,
    reason = "absent, null and a value are three different requests"
)]
fn not_null<T>(value: Option<Option<T>>, field: &str) -> Result<Option<T>, ApiError> {
    match value {
        Some(None) => Err(ApiError::invalid_update(format!("{field} cannot be null"))),
        Some(Some(value)) => Ok(Some(value)),
        None => Ok(None),
    }
}

/// Validate sprint status
fn validate_status(status: &str) -> Result<(), ApiError> {
    match status {
        "planned" | "active" | "completed" | "cancelled" => Ok(()),
        _ => Err(ApiError::invalid_update(
            "status must be one of: planned, active, completed, cancelled".to_string(),
        )),
    }
}

/// The lifecycle: `planned -> active -> completed`, and `planned` or `active -> cancelled`.
/// Completed and cancelled are final, and `active -> planned` is refused: telling which items were
/// finished during the sprint would need its start time and each item's state history.
fn transition_allowed(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("planned", "active" | "cancelled") | ("active", "completed" | "cancelled")
    )
}

fn parse_date(raw: &str, field: &str) -> Result<Date, ApiError> {
    Date::parse(raw, ISO_DATE_FORMAT)
        .map_err(|_| ApiError::invalid_update(format!("invalid {field} format (use YYYY-MM-DD)")))
}

/// An end date before the start date is refused; either side missing is fine.
fn check_date_order(start: Option<Date>, end: Option<Date>) -> Result<(), ApiError> {
    if let (Some(start), Some(end)) = (start, end)
        && end < start
    {
        return Err(ApiError::bad_request_coded(
            "sprint_end_before_start",
            "end_date must not be before start_date",
        ));
    }
    Ok(())
}

/// Maps the unique violations of the sprint rules to the 409 they stand for; the check before
/// each write answers the common case with the names, these catch two requests racing.
fn rule_violation(err: sea_orm::DbErr) -> ApiError {
    let text = err.to_string();
    if text.contains("sprints_project_lower_name_key") {
        ApiError::conflict_coded(
            "sprint_name_taken",
            "sprint with this name already exists in project",
            None,
        )
    } else {
        ApiError::from(err)
    }
}

fn build_auth_extensions(claims: JwtClaims, bot: Option<Extension<BotAuthContext>>) -> axum::http::Extensions {
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(claims);
    if let Some(Extension(bot_ctx)) = bot {
        extensions.insert(bot_ctx);
    }
    extensions
}

#[derive(Debug, FromQueryResult)]
struct SprintRow {
    id: Uuid,
    project_id: Uuid,
    name: String,
    description: String,
    start_date: Option<Date>,
    end_date: Option<Date>,
    status: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

const SPRINT_COLUMNS: &str = "id, project_id, name, description, start_date, end_date, status, created_at, updated_at";

impl From<SprintRow> for SprintResponse {
    fn from(row: SprintRow) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            name: row.name,
            description: row.description,
            start_date: row.start_date.map(|d| d.to_string()),
            end_date: row.end_date.map(|d| d.to_string()),
            status: row.status,
            created_at: row.created_at.to_rfc3339(),
            updated_at: row.updated_at.to_rfc3339(),
            rollover: None,
            progress: None,
        }
    }
}

async fn load_sprint(db: &impl ConnectionTrait, sprint_id: Uuid) -> Result<Option<SprintRow>, ApiError> {
    Ok(SprintRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT {SPRINT_COLUMNS} FROM sprints WHERE id = $1"),
        vec![sprint_id.into()],
    ))
    .one(db)
    .await?)
}

/// 409 when another sprint of the project has this name, ignoring case.
async fn ensure_name_free(
    db: &impl ConnectionTrait,
    project_id: Uuid,
    name: &str,
    except: Option<Uuid>,
) -> Result<(), ApiError> {
    let existing = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM sprints WHERE project_id = $1 AND lower(name) = lower($2) AND ($3::uuid IS NULL OR id <> $3)",
            vec![project_id.into(), name.to_string().into(), except.into()],
        ))
        .await?;
    if existing.is_some() {
        return Err(ApiError::conflict_coded(
            "sprint_name_taken",
            "sprint with this name already exists in project",
            None,
        ));
    }
    Ok(())
}

/// The webhook context of a sprint event; `changes` and `extra_data` are set by the caller that has them.
const fn sprint_event(
    event: WebhookEvent,
    workspace_id: Uuid,
    project_id: Uuid,
    actor_id: Uuid,
    sprint_id: Uuid,
) -> TriggerContext {
    TriggerContext {
        event,
        workspace_id,
        project_id,
        actor_id,
        issue_id: None,
        comment_id: None,
        label_id: None,
        sprint_id: Some(sprint_id),
        changes: None,
        mentions: Vec::new(),
        extra_data: None,
    }
}

/// POST /`api/v1/projects/:project_id/sprints` - Create sprint
pub async fn create_sprint(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
    headers: HeaderMap,
    Json(req): Json<CreateSprintRequest>,
) -> Result<impl IntoResponse, ApiError> {
    if req.name.trim().is_empty() {
        return Err(ApiError::invalid_update("name is required"));
    }
    let writer = Writer::begin(
        &state,
        &claims,
        bot.as_deref(),
        &headers,
        WriterTarget::Project(project_id),
        false,
    )
    .await?;
    let scope = writer.scope;
    let now = Timestamp::now();
    let today = now.date();
    let days = match today.weekday() {
        time::Weekday::Friday => 3,
        time::Weekday::Saturday => 2,
        _ => 1,
    };
    let default_start = today
        .checked_add(time::Duration::days(days))
        .ok_or_else(ApiError::internal)?;
    let start_date = req
        .start_date
        .as_deref()
        .map(|raw| parse_date(raw, "start_date"))
        .transpose()?
        .unwrap_or(default_start);
    let end_date = match req.end_date {
        Some(raw) => parse_date(&raw, "end_date")?,
        None => start_date
            .checked_add(time::Duration::days(13))
            .ok_or_else(|| ApiError::invalid_update("invalid end date"))?,
    };
    check_date_order(Some(start_date), Some(end_date))?;
    let sprint_id = Uuid::new_v4();
    let description = req.description.unwrap_or_default();
    let locks = writer.locks.sprint_rows(project_id, &[]).await?;
    let tx = locks.tx();
    ensure_name_free(tx, project_id, &req.name, None).await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO sprints (id, project_id, name, description, start_date, end_date, status, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        vec![
            sprint_id.into(),
            project_id.into(),
            req.name.clone().into(),
            description.clone().into(),
            start_date.into(),
            end_date.into(),
            "planned".into(),
            now.into(),
            now.into(),
        ],
    ))
    .await
    .map_err(rule_violation)?;
    let locks = locks
        .cycle_items(project_id, req.add_work_item_id.as_slice())
        .await
        .map_err(membership::uniform)?;
    let mut changes = Vec::new();
    if let Some(item) = req.add_work_item_id {
        let added_at = Timestamp::now();
        sprint_moves::add(locks.tx(), sprint_id, item, scope.actor, "manual", None, added_at).await?;
        changes.push(sprint_moves::changed(locks.tx(), item, added_at).await?);
    }
    locks.commit().await?;
    sprint_moves::emit(&state, scope, changes);
    trigger_webhooks(
        state.clone(),
        sprint_event(
            WebhookEvent::SprintCreated,
            scope.workspace,
            project_id,
            scope.actor,
            sprint_id,
        ),
    );

    Ok(ApiResponse::success(SprintResponse {
        id: sprint_id,
        project_id,
        name: req.name,
        description,
        start_date: Some(start_date.to_string()),
        end_date: Some(end_date.to_string()),
        status: "planned".into(),
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
        rollover: None,
        progress: None,
    }))
}

/// GET /`api/v1/projects/:project_id/sprints` - List sprints
pub async fn list_sprints(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let _user_id =
        Uuid::parse_str(&claims.sub).map_err(|_| ApiError::unauthenticated("invalid user id".to_string()))?;
    let extensions = build_auth_extensions(claims, bot);

    #[derive(Debug, FromQueryResult)]
    struct ProjectWorkspace {
        workspace_id: Uuid,
    }

    let project = ProjectWorkspace::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id FROM projects WHERE id = $1",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("project not found".to_string()))?;

    require_workspace_access(&state, &extensions, project.workspace_id).await?;

    let sprints = SprintRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT {SPRINT_COLUMNS} FROM sprints WHERE project_id = $1 ORDER BY start_date DESC NULLS LAST, created_at DESC"),
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await?;

    let workflow = resolve_effective_workflow_for_project(&state, project_id).await?;
    #[derive(Debug, FromQueryResult)]
    struct Counts {
        sprint_id: Uuid,
        total: i64,
        done: i64,
    }
    let counts = Counts::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT sprint_id, COUNT(DISTINCT work_item_id) AS total,
                   COUNT(DISTINCT work_item_id) FILTER (WHERE coalesce(finished_at_close, removed_at IS NULL AND state=ANY($2))) AS done
            FROM sprint_item_results WHERE project_id=$1 AND final_scope
            GROUP BY sprint_id
        ",
        vec![project_id.into(), finished_state_keys(&workflow).into()],
    ))
    .all(&state.db)
    .await?;

    let response: Vec<SprintResponse> = sprints
        .into_iter()
        .map(|row| {
            let (total, done) = counts
                .iter()
                .find(|c| c.sprint_id == row.id)
                .map_or((0, 0), |c| (c.total, c.done));
            let mut sprint = SprintResponse::from(row);
            sprint.progress = Some(SprintProgress { total, done });
            sprint
        })
        .collect();

    Ok(ApiResponse::success(PaginatedData::from_items(response)))
}

/// GET /api/v1/sprints/:id - Get one sprint
pub async fn get_sprint(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(sprint_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let extensions = build_auth_extensions(claims, bot);

    #[derive(Debug, FromQueryResult)]
    struct SprintWorkspace {
        workspace_id: Uuid,
    }

    let owner = SprintWorkspace::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT p.workspace_id FROM sprints s INNER JOIN projects p ON s.project_id = p.id WHERE s.id = $1",
        vec![sprint_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("sprint not found".to_string()))?;

    require_workspace_access(&state, &extensions, owner.workspace_id).await?;

    let sprint = load_sprint(&state.db, sprint_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sprint not found".to_string()))?;
    Ok(ApiResponse::success(SprintResponse::from(sprint)))
}

/// PUT /api/v1/sprints/:id - Update sprint
pub async fn update_sprint(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(sprint_id): Path<Uuid>,
    headers: HeaderMap,
    Json(req): Json<UpdateSprintRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let UpdateSprintRequest {
        name: requested_name,
        description: requested_description,
        start_date: requested_start,
        end_date: requested_end,
        status: requested_status,
        unfinished,
    } = req;
    let requested_name = not_null(requested_name, "name")?;
    let requested_description = not_null(requested_description, "description")?;
    let requested_status = not_null(requested_status, "status")?;
    if let Some(status) = &requested_status {
        validate_status(status)?;
    }
    if requested_name.is_none()
        && requested_description.is_none()
        && requested_start.is_none()
        && requested_end.is_none()
        && requested_status.is_none()
        && unfinished.is_none()
    {
        return Err(ApiError::invalid_update("no fields to update".to_string()));
    }
    if requested_name.as_ref().is_some_and(|name| name.trim().is_empty()) {
        return Err(ApiError::invalid_update("name cannot be empty".to_string()));
    }
    let requested_start = requested_start
        .map(|start| start.map(|raw| parse_date(&raw, "start_date")).transpose())
        .transpose()?;
    let requested_end = requested_end
        .map(|end| end.map(|raw| parse_date(&raw, "end_date")).transpose())
        .transpose()?;

    let writer = Writer::begin(
        &state,
        &claims,
        bot.as_deref(),
        &headers,
        WriterTarget::Sprint(sprint_id),
        false,
    )
    .await?;
    let scope = writer.scope;
    let user_id = scope.actor;
    if requested_status.is_some() && !matches!(writer.role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden(
            "only owners and admins can change a sprint's status",
        ));
    }
    let target = match unfinished {
        Some(Unfinished::Sprint { target_sprint_id }) => Some(target_sprint_id),
        _ => None,
    };
    let ids: Vec<_> = std::iter::once(sprint_id).chain(target).collect();
    let locks = writer.locks.sprint_rows(scope.project, &ids).await?;
    let current = load_sprint(locks.tx(), sprint_id).await?.ok_or_else(unavailable)?;
    let status_change = requested_status.filter(|to| *to != current.status);
    if let Some(to) = &status_change
        && !transition_allowed(&current.status, to)
    {
        return Err(ApiError::invalid_update(format!(
            "sprint status cannot change from {} to {to}",
            current.status
        )));
    }
    let ending = matches!(status_change.as_deref(), Some("completed" | "cancelled"));
    if unfinished.is_some() && !ending {
        return Err(ApiError::invalid_update("unfinished requires a closing transition"));
    }
    if status_change.as_deref() == Some("completed") && unfinished.is_none() {
        return Err(ApiError::invalid_update("choose a destination for unfinished items"));
    }
    if let Some(to) = target
        && (to == sprint_id
            || !load_sprint(locks.tx(), to)
                .await?
                .is_some_and(|s| matches!(s.status.as_str(), "planned" | "active")))
    {
        return Err(unavailable());
    }
    let items = if ending {
        open_items(locks.tx(), sprint_id).await?
    } else {
        Vec::new()
    };
    let locks = locks.cycle_items(scope.project, &items).await?;
    let tx = locks.tx();
    let now = Timestamp::now();
    let mut changes = Vec::new();
    let mut moved_count = 0_i64;
    let closing_finished_states = if ending {
        let finished = finished_state_keys(&resolve_effective_workflow_for_project_with_conn(tx, scope.project).await?);
        let rows = tx
            .query_all(sql(
                "SELECT id,state FROM work_items WHERE id=ANY($1) ORDER BY sequence_number",
                vec![items.into()],
            ))
            .await?;
        for row in rows {
            let id = row.try_get("", "id")?;
            let done = finished.contains(&row.try_get("", "state")?);
            let dest = target.filter(|_| !done);
            let outcome = if status_change.as_deref() == Some("cancelled") {
                "cancelled"
            } else if done {
                "completed"
            } else if dest.is_some() {
                "carried_over"
            } else {
                "removed"
            };
            sprint_moves::close(
                tx,
                sprint_id,
                id,
                user_id,
                sprint_moves::Removal {
                    outcome,
                    target: dest,
                    finished_at_close: Some(done),
                },
                now,
            )
            .await?;
            changes.push(sprint_moves::changed(tx, id, now).await?);
            if !done {
                moved_count = moved_count.checked_add(1).ok_or_else(ApiError::internal)?;
            }
        }
        Some(finished)
    } else {
        None
    };
    let rollover = ending.then_some(RolloverSummary {
        moved_count,
        target_sprint_id: target,
    });

    check_date_order(
        requested_start.unwrap_or(current.start_date),
        requested_end.unwrap_or(current.end_date),
    )?;

    if let Some(name) = &requested_name {
        ensure_name_free(tx, current.project_id, name, Some(sprint_id)).await?;
    }

    // What the request actually changes in the sprint's own fields, old and new, for `sprint.updated`.
    let mut field_changes = serde_json::Map::new();
    if let Some(name) = requested_name.as_ref().filter(|name| **name != current.name) {
        field_changes.insert(
            "name".to_string(),
            serde_json::json!({"old": current.name, "new": name}),
        );
    }
    if let Some(description) = requested_description
        .as_ref()
        .filter(|description| **description != current.description)
    {
        field_changes.insert(
            "description".to_string(),
            serde_json::json!({"old": current.description, "new": description}),
        );
    }
    for (key, requested, old) in [
        ("start_date", requested_start, current.start_date),
        ("end_date", requested_end, current.end_date),
    ] {
        if let Some(new) = requested.filter(|new| *new != old) {
            field_changes.insert(
                key.to_string(),
                serde_json::json!({"old": old.map(|d| d.to_string()), "new": new.map(|d| d.to_string())}),
            );
        }
    }

    let mut updates = Vec::new();
    let mut values: Vec<sea_orm::Value> = Vec::new();
    let mut push = |column: &str, value: sea_orm::Value| {
        values.push(value);
        updates.push(format!("{column} = ${}", values.len()));
    };
    if let Some(name) = requested_name {
        push("name", name.into());
    }
    if let Some(description) = requested_description {
        push("description", description.into());
    }
    if let Some(start) = requested_start {
        push("start_date", start.into());
    }
    if let Some(end) = requested_end {
        push("end_date", end.into());
    }
    if let Some(status) = &status_change {
        push("status", status.clone().into());
        push(if status == "active" { "started_at" } else { "ended_at" }, now.into());
    }
    if let Some(keys) = closing_finished_states {
        push("closing_finished_states", keys.into());
    }
    push("updated_at", Timestamp::now().into());
    values.push(sprint_id.into());
    let query = format!("UPDATE sprints SET {} WHERE id = ${}", updates.join(", "), values.len());

    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, &query, values))
        .await
        .map_err(rule_violation)?;

    let updated = load_sprint(tx, sprint_id).await?.ok_or_else(ApiError::internal)?;
    locks.commit().await?;
    if let Some(new_status) = status_change {
        let event = match new_status.as_str() {
            "active" => Some(WebhookEvent::SprintStarted),
            "completed" => Some(WebhookEvent::SprintCompleted),
            "cancelled" => Some(WebhookEvent::SprintCancelled),
            _ => None,
        };
        if let Some(event) = event {
            trigger_webhooks(
                state.clone(),
                TriggerContext {
                    event,
                    workspace_id: scope.workspace,
                    project_id: current.project_id,
                    actor_id: user_id,
                    issue_id: None,
                    comment_id: None,
                    label_id: None,
                    sprint_id: Some(sprint_id),
                    changes: Some(serde_json::json!({
                        "status": {"old": current.status, "new": new_status},
                        "rollover": rollover.as_ref().map(|summary| serde_json::json!({
                            "moved_count": summary.moved_count,
                            "target_sprint_id": summary.target_sprint_id,
                        })),
                    })),
                    mentions: Vec::new(),
                    extra_data: None,
                },
            );
        }
    }
    if !field_changes.is_empty() {
        trigger_webhooks(
            state.clone(),
            TriggerContext {
                changes: Some(serde_json::Value::Object(field_changes)),
                ..sprint_event(
                    WebhookEvent::SprintUpdated,
                    scope.workspace,
                    current.project_id,
                    user_id,
                    sprint_id,
                )
            },
        );
    }
    sprint_moves::emit(&state, scope, changes);

    let mut response = SprintResponse::from(updated);
    response.rollover = rollover;
    Ok(ApiResponse::success(response))
}

/// DELETE /api/v1/sprints/:id - Delete sprint
pub async fn delete_sprint(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(sprint_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let writer = Writer::begin(
        &state,
        &claims,
        bot.as_deref(),
        &headers,
        WriterTarget::Sprint(sprint_id),
        false,
    )
    .await?;
    if !matches!(writer.role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("only owners and admins can delete sprints"));
    }
    let scope = writer.scope;
    let locks = writer.locks.sprint_rows(scope.project, &[sprint_id]).await?;
    let before = load_sprint(locks.tx(), sprint_id).await?.ok_or_else(unavailable)?;
    if before.status != "planned" {
        return Err(ApiError::invalid_update("only planned sprints can be deleted"));
    }
    let deleted = locks
        .tx()
        .execute(sql(
            "DELETE FROM sprints WHERE id=$1 AND NOT EXISTS (
            SELECT 1 FROM sprint_items WHERE sprint_id=$1 OR carried_from_sprint_id=$1 OR carried_to_sprint_id=$1
        )",
            vec![sprint_id.into()],
        ))
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::invalid_update(
            "sprints with membership or carry history cannot be deleted",
        ));
    }
    locks.commit().await?;
    trigger_webhooks(
        state.clone(),
        TriggerContext {
            extra_data: Some(serde_json::json!({
                "id": before.id.to_string(),
                "name": before.name,
                "description": before.description,
                "status": before.status,
                "start_date": before.start_date.map(|d| d.to_string()),
                "end_date": before.end_date.map(|d| d.to_string()),
                "created_at": before.created_at.to_rfc3339(),
                "updated_at": before.updated_at.to_rfc3339(),
            })),
            ..sprint_event(
                WebhookEvent::SprintDeleted,
                scope.workspace,
                scope.project,
                scope.actor,
                sprint_id,
            )
        },
    );

    Ok(ApiResponse::ok())
}

async fn open_items(tx: &impl ConnectionTrait, sprint: Uuid) -> Result<Vec<Uuid>, ApiError> {
    Ok(tx
        .query_all(sql(
            "SELECT work_item_id FROM sprint_items WHERE sprint_id=$1 AND removed_at IS NULL",
            vec![sprint.into()],
        ))
        .await?
        .iter()
        .map(|r| r.try_get("", "work_item_id"))
        .collect::<Result<_, _>>()?)
}
