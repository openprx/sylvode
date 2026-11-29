//! Read sprint scope and outcomes at the same database snapshot as the workflow.
use super::{
    ApiError, ApiResponse, AppState, BotAuthContext, ConnectionTrait, Extension, IntoResponse, JwtClaims, Path, State,
    Uuid, build_auth_extensions, finished_state_keys, require_workspace_access,
    resolve_effective_workflow_for_project_with_conn, sql, unavailable,
};
use crate::middleware::scoped_bot::{Level, Secondary, ensure_bot_level};
use sea_orm::{AccessMode, DatabaseTransaction, IsolationLevel, TransactionTrait};
use serde_json::Value;

async fn read(
    state: &AppState,
    claims: JwtClaims,
    bot: Option<Extension<BotAuthContext>>,
    id: Uuid,
) -> Result<(DatabaseTransaction, Vec<String>), ApiError> {
    let row = state
        .db
        .query_one(sql(
            "SELECT s.project_id,p.workspace_id FROM sprints s JOIN projects p ON p.id=s.project_id WHERE s.id=$1",
            vec![id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::not_found("sprint not found"))?;
    let project: Uuid = row.try_get("", "project_id")?;
    let workspace = row.try_get("", "workspace_id")?;
    let bot_id = bot.as_deref().map(|b| b.bot_id);
    require_workspace_access(state, &build_auth_extensions(claims, bot), workspace).await?;
    if crate::oauth::delegated::current().is_some_and(|app| !app.projects.contains(project)) {
        return Err(unavailable());
    }
    let tx = state
        .db
        .begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly))
        .await?;
    tx.query_one(sql(
        "SELECT 1 FROM sprints s JOIN projects p ON p.id=s.project_id WHERE s.id=$1 AND p.id=$2 AND p.workspace_id=$3",
        vec![id.into(), project.into(), workspace.into()],
    ))
    .await?
    .ok_or_else(unavailable)?;
    ensure_bot_level(&tx, bot_id, Secondary::Project(project), Level::Read).await?;
    let keys = finished_state_keys(&resolve_effective_workflow_for_project_with_conn(&tx, project).await?);
    Ok((tx, keys))
}

pub async fn sprint_stats(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let (tx, keys) = read(&state, claims, bot, id).await?;
    let row = tx
        .query_one(sql(include_str!("stats.sql"), vec![id.into(), keys.into()]))
        .await?
        .ok_or_else(ApiError::internal)?;
    let stats: Value = row.try_get("", "stats")?;
    tx.commit().await?;
    Ok(ApiResponse::success(stats))
}

pub async fn sprint_retro(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let (tx, keys) = read(&state, claims, bot, id).await?;
    let row = tx
        .query_one(sql(include_str!("retro.sql"), vec![id.into(), keys.into()]))
        .await?
        .ok_or_else(ApiError::internal)?;
    let retro: Value = row.try_get("", "retro")?;
    tx.commit().await?;
    Ok(ApiResponse::success(retro))
}
