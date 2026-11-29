//! Credential and project checks inside the writer guard or candidate snapshot.
use axum::http::HeaderMap;
use platform::{auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use uuid::Uuid;

use super::refused;
use crate::{
    error::{ApiError, ApiErrorKind},
    middleware::{
        bot_auth::{BotAuthContext, EventSurface, recheck_bot_read, workspace_access_on},
        scoped_bot::{Level, Secondary, ensure_bot_level},
    },
};

pub(super) fn tool_call(bot: Option<&BotAuthContext>, headers: &HeaderMap) -> bool {
    // Tool attribution also covers user credentials. A header can only add this restriction.
    headers.contains_key("x-sylvode-mcp-tool")
        || bot.is_some_and(|ctx| {
            matches!(
                ctx.surface,
                EventSurface::McpHttp | EventSurface::McpSse | EventSurface::McpStdio | EventSurface::CliToolsCall
            )
        })
}

pub(super) async fn verify_reader(
    tx: &DatabaseTransaction,
    ws: Uuid,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
) -> Result<(), ApiError> {
    if let Some(ctx) = bot {
        recheck_bot_read(tx, ctx).await?;
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_members m JOIN users u ON u.id=m.user_id
             WHERE m.workspace_id=$1 AND m.user_id=$2 AND u.is_active",
            [ws.into(), ctx.bot_id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::forbidden("bot workspace access revoked"))?;
    } else {
        crate::routes::auth::live_user_session_on(tx, claims).await?;
        if !(claims.exp == 0 && crate::extensions::current().is_some())
            && i64::try_from(claims.exp).unwrap_or_default() <= Timestamp::now().unix_timestamp()
        {
            return Err(ApiError::unauthenticated("invalid access token"));
        }
    }
    workspace_access_on(tx, claims, bot, ws).await?;
    crate::extensions::recheck_call(tx, ws).await
}

pub(super) async fn owners(tx: &DatabaseTransaction, ws: Uuid, ids: &[Uuid]) -> Result<Vec<Uuid>, ApiError> {
    tx.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT DISTINCT wi.project_id FROM work_items wi JOIN projects p ON p.id=wi.project_id
         WHERE wi.id=ANY($1) AND p.workspace_id=$2 ORDER BY wi.project_id",
        [ids.to_vec().into(), ws.into()],
    ))
    .await?
    .iter()
    .map(|row| Ok(row.try_get("", "project_id")?))
    .collect()
}

pub(super) fn selection_error(error: ApiError) -> ApiError {
    match error.kind() {
        ApiErrorKind::Forbidden | ApiErrorKind::NotFound => refused(),
        _ => error,
    }
}

pub(super) async fn require_write(
    tx: &DatabaseTransaction,
    bot: Option<Uuid>,
    projects: &[Uuid],
) -> Result<(), ApiError> {
    if let Some(bot) = bot {
        // The Guard keeps the credential, grants and runner connections stable.
        let sql =
            "SELECT 1 FROM unnest($2::uuid[]) AS owner(project_id)
             WHERE NOT EXISTS (SELECT 1 FROM workspace_bots b WHERE b.id=$1 AND
               CASE WHEN EXISTS (SELECT 1 FROM bot_runners WHERE bot_id=b.id) THEN
                 EXISTS (SELECT 1 FROM project_bot_connections WHERE bot_id=b.id AND project_id=owner.project_id AND enabled)
               WHEN b.project_scope='projects' THEN
                 EXISTS (SELECT 1 FROM bot_project_grants WHERE bot_id=b.id AND project_id=owner.project_id AND level='write')
               ELSE b.project_scope='workspace' END) LIMIT 1";
        let missing = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                [bot.into(), projects.to_vec().into()],
            ))
            .await?;
        if missing.is_some() {
            return Err(refused());
        }
    } else if let Some(app) = crate::oauth::delegated::current() {
        if projects.iter().any(|p| !app.projects.contains(*p)) {
            return Err(refused());
        }
    } else if crate::extensions::current_cover().is_some() {
        for &project in projects {
            ensure_bot_level(tx, None, Secondary::Project(project), Level::Write)
                .await
                .map_err(selection_error)?;
        }
    }
    Ok(())
}
