//! Ordered database lock helpers for Stage 3 OAuth one-tap card actions and atomic app assembly.

use platform::timestamp::Timestamp;
use sea_orm::{DatabaseTransaction, DbBackend, FromQueryResult, Statement};
use serde_json::Value;
use uuid::Uuid;

use crate::error::ApiError;

/// A locked `artefact_drafts` row for OAuth action execution or atomic assembly commit.
#[derive(Debug, Clone, FromQueryResult)]
pub struct LockedDraftRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Option<Uuid>,
    pub kind: String,
    pub target: Value,
    pub spec: Value,
    pub validation: Value,
    pub review_digest: String,
    pub status: String,
    pub expires_at: Option<Timestamp>,
    pub is_expired: bool,
    pub created_at: Timestamp,
}

/// A locked `form_records` row with its parent form schema for OAuth one-tap record transitions.
#[derive(Debug, Clone, FromQueryResult)]
pub struct LockedFormRecordRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub title: String,
    pub values: Value,
    pub schema: Value,
    pub updated_at: Timestamp,
}

/// A locked `ai_tasks` row for OAuth one-tap `submit_task_input` actions.
#[derive(Debug, Clone, FromQueryResult)]
pub struct LockedAiTaskRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub task_type: String,
    pub status: String,
    pub payload: Value,
    pub updated_at: Timestamp,
}

/// Locks an `artefact_drafts` row `FOR UPDATE` inside a workspace-fenced transaction.
pub async fn lock_draft_in_workspace(
    tx: &DatabaseTransaction,
    workspace_id: Uuid,
    draft_id: Uuid,
) -> Result<Option<LockedDraftRow>, ApiError> {
    let row = LockedDraftRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, project_id, kind, target, spec, validation, review_digest, status, \
                expires_at, (expires_at IS NOT NULL AND expires_at <= clock_timestamp()) AS is_expired, created_at \
         FROM artefact_drafts \
         WHERE workspace_id = $1 AND id = $2 \
         FOR UPDATE",
        vec![workspace_id.into(), draft_id.into()],
    ))
    .one(tx)
    .await?;
    Ok(row)
}

/// Locks a `form_records` row `FOR UPDATE` inside a workspace-fenced transaction, joining its form schema.
pub async fn lock_form_record_in_workspace(
    tx: &DatabaseTransaction,
    workspace_id: Uuid,
    record_id: Uuid,
) -> Result<Option<LockedFormRecordRow>, ApiError> {
    let row = LockedFormRecordRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT r.id, r.workspace_id, r.project_id, r.form_id, r.title, r.values, f.schema, r.updated_at \
         FROM form_records r \
         JOIN project_forms f ON f.id = r.form_id \
         WHERE r.workspace_id = $1 AND r.id = $2 \
         FOR UPDATE OF r",
        vec![workspace_id.into(), record_id.into()],
    ))
    .one(tx)
    .await?;
    Ok(row)
}

/// Locks an `ai_tasks` row `FOR UPDATE` inside a workspace-fenced transaction, verifying workspace ownership via `projects`.
pub async fn lock_ai_task_in_workspace(
    tx: &DatabaseTransaction,
    workspace_id: Uuid,
    task_id: Uuid,
) -> Result<Option<LockedAiTaskRow>, ApiError> {
    let row = LockedAiTaskRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT t.id, t.project_id, t.task_type, t.status, t.payload, t.updated_at \
         FROM ai_tasks t \
         JOIN projects p ON p.id = t.project_id \
         WHERE p.workspace_id = $1 AND t.id = $2 \
         FOR UPDATE OF t",
        vec![workspace_id.into(), task_id.into()],
    ))
    .one(tx)
    .await?;
    Ok(row)
}
