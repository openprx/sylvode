//! Workspace ordering for Flow transactions that subsequently take settings and form locks.
use crate::error::ApiError;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use uuid::Uuid;

/// Pin W before the authorization settings or any child rows.
pub(crate) async fn flow_order_guard(conn: &impl ConnectionTrait, workspace: Uuid) -> Result<(), ApiError> {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id FROM workspaces WHERE id=$1 FOR SHARE",
        [workspace.into()],
    ))
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    Ok(())
}
