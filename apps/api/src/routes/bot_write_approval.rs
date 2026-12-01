//! Settings of the write-approval gate of one bot (MCP/MRTR design 2A.1), for a workspace owner or
//! administrator in the console. A bot token never reaches these routes (they sit behind the
//! user-session layer).
//!
//! * `GET  /api/v1/workspaces/{workspace_id}/bots/{bot_id}/write-approval`
//! * `PUT  /api/v1/workspaces/{workspace_id}/bots/{bot_id}/write-approval`
//!
//! Effective rule for a bot in a project: the override row of the project if there is one, else the
//! bot-wide default, else approval is not required. A bot with no row at all is not gated.

use axum::{
    Extension, Json,
    extract::{Path, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::ApiError,
    events::{BusinessEventInput, insert_business_event},
    middleware::bot_auth::require_workspace_access_from_auth,
    response::ApiResponse,
};

/// The most project overrides one request changes.
const MAX_PROJECT_CHANGES: usize = 200;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectRule {
    pub project_id: Uuid,
    /// `null` in a request removes the override; a stored override is always `true` or `false`.
    pub required: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WriteApproval {
    /// Whether the bot's writes need approval in every project without an override.
    pub default: bool,
    pub projects: Vec<ProjectRule>,
}

/// Owners and administrators of the workspace, for a bot of that workspace.
async fn authorize(
    state: &AppState,
    claims: &JwtClaims,
    workspace_id: Uuid,
    bot_id: Uuid,
) -> Result<Uuid, ApiError> {
    let actor = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let (_, role, _) = require_workspace_access_from_auth(state, claims, None, workspace_id).await?;
    if role != "owner" && role != "admin" {
        return Err(ApiError::Forbidden(
            "only workspace owners and admins can change when a bot's writes need approval".to_string(),
        ));
    }
    let exists = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_bots WHERE id = $1 AND workspace_id = $2",
            vec![bot_id.into(), workspace_id.into()],
        ))
        .await?;
    if exists.is_none() {
        return Err(ApiError::NotFound("bot not found".to_string()));
    }
    Ok(actor)
}

async fn load(db: &impl ConnectionTrait, bot_id: Uuid) -> Result<WriteApproval, ApiError> {
    #[derive(FromQueryResult)]
    struct Row {
        project_id: Option<Uuid>,
        required: bool,
    }
    let rows = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT project_id, required FROM bot_write_approval WHERE bot_id = $1 ORDER BY project_id NULLS FIRST",
        vec![bot_id.into()],
    ))
    .all(db)
    .await?;
    let default = rows.iter().any(|row| row.project_id.is_none() && row.required);
    let projects = rows
        .into_iter()
        .filter_map(|row| {
            row.project_id.map(|project_id| ProjectRule {
                project_id,
                required: Some(row.required),
            })
        })
        .collect();
    Ok(WriteApproval { default, projects })
}

/// GET `/api/v1/workspaces/{workspace_id}/bots/{bot_id}/write-approval`
pub async fn get_write_approval(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((workspace_id, bot_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    authorize(&state, &claims, workspace_id, bot_id).await?;
    Ok(ApiResponse::success(load(&state.db, bot_id).await?))
}

fn validate(request: &WriteApproval) -> Result<(), ApiError> {
    if request.projects.len() > MAX_PROJECT_CHANGES {
        return Err(ApiError::BadRequest(format!(
            "at most {MAX_PROJECT_CHANGES} projects can be changed at once"
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    if !request.projects.iter().all(|rule| seen.insert(rule.project_id)) {
        return Err(ApiError::BadRequest(
            "a project may appear only once in projects".to_string(),
        ));
    }
    Ok(())
}

/// PUT `/api/v1/workspaces/{workspace_id}/bots/{bot_id}/write-approval`
///
/// Sets the bot-wide default (`false` removes its row) and changes the listed project overrides
/// (`null` removes one); projects not listed keep theirs. Writes one audit event. Answers the
/// resulting settings.
pub async fn put_write_approval(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((workspace_id, bot_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<WriteApproval>,
) -> Result<impl IntoResponse, ApiError> {
    let actor = authorize(&state, &claims, workspace_id, bot_id).await?;
    validate(&request)?;
    let tx = state.db.begin().await?;
    // Serialises two changes of one bot and checks the bot again inside the transaction.
    let locked = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_bots WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
            vec![bot_id.into(), workspace_id.into()],
        ))
        .await?;
    if locked.is_none() {
        return Err(ApiError::NotFound("bot not found".to_string()));
    }
    let ids: Vec<Uuid> = request.projects.iter().map(|rule| rule.project_id).collect();
    if !ids.is_empty() {
        let known = tx
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id FROM projects WHERE workspace_id = $1 AND id = ANY($2)",
                vec![workspace_id.into(), ids.clone().into()],
            ))
            .await?;
        if known.len() != ids.len() {
            return Err(ApiError::BadRequest(
                "projects names a project that is not in this workspace".to_string(),
            ));
        }
    }
    if request.default {
        upsert(&tx, workspace_id, bot_id, None, true, actor).await?;
    } else {
        remove(&tx, bot_id, None).await?;
    }
    for rule in &request.projects {
        match rule.required {
            Some(required) => upsert(&tx, workspace_id, bot_id, Some(rule.project_id), required, actor).await?,
            None => remove(&tx, bot_id, Some(rule.project_id)).await?,
        }
    }
    insert_business_event(
        &tx,
        BusinessEventInput {
            workspace_id,
            project_id: None,
            event_type: "bot.write_approval_changed".to_string(),
            aggregate_type: "bot".to_string(),
            aggregate_id: bot_id.to_string(),
            actor_id: Some(actor),
            source: serde_json::json!({ "type": "user", "actor_id": actor }),
            payload: serde_json::json!({
                "bot_id": bot_id,
                "default": request.default,
                "projects": request.projects,
            }),
            metadata: serde_json::json!({}),
            correlation_id: None,
            causation_id: None,
            idempotency_key: None,
        },
    )
    .await?;
    let saved = load(&tx, bot_id).await?;
    tx.commit().await?;
    Ok(ApiResponse::success(saved))
}

async fn upsert(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    bot_id: Uuid,
    project_id: Option<Uuid>,
    required: bool,
    actor: Uuid,
) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO bot_write_approval (workspace_id, bot_id, project_id, required, updated_by) \
         VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (bot_id, project_id) DO UPDATE \
           SET required = EXCLUDED.required, updated_by = EXCLUDED.updated_by, updated_at = now()",
        vec![
            workspace_id.into(),
            bot_id.into(),
            project_id.into(),
            required.into(),
            actor.into(),
        ],
    ))
    .await?;
    Ok(())
}

async fn remove(db: &impl ConnectionTrait, bot_id: Uuid, project_id: Option<Uuid>) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "DELETE FROM bot_write_approval WHERE bot_id = $1 AND project_id IS NOT DISTINCT FROM $2::uuid",
        vec![bot_id.into(), project_id.into()],
    ))
    .await?;
    Ok(())
}
