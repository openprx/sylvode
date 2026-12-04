//! Ordered database lock helpers for Stage 2 plugin background jobs and atomic payment settlement.

use platform::timestamp::Timestamp;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, FromQueryResult, Statement, TransactionTrait,
};
use serde_json::Value;
use uuid::Uuid;

use crate::error::ApiError;

/// A due row claimed from `plugin_job_runs` under `FOR UPDATE SKIP LOCKED`.
#[derive(Debug, Clone, FromQueryResult)]
pub struct ClaimedPluginJobRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub installation_id: Uuid,
    pub job_key: String,
    pub event_type: String,
    pub idempotency_key: String,
    pub payload: Value,
    pub status: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub next_attempt_at: Timestamp,
    pub last_error: Option<String>,
    pub result: Option<Value>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A `form_payment_intents` row locked `FOR UPDATE` inside a workspace-guarded transaction.
#[derive(Debug, Clone, FromQueryResult)]
pub struct LockedPaymentIntent {
    pub id: Uuid,
    pub record_id: Uuid,
    pub field_id: String,
    pub amount: Value,
    pub provider_ref: String,
    pub status: String,
    pub expires_at: Timestamp,
    pub paid_at: Option<Timestamp>,
    pub is_expired: bool,
    pub form_id: Uuid,
    pub project_id: Uuid,
}

/// Atomically claims due `plugin_job_runs` rows with `FOR UPDATE SKIP LOCKED`, enforcing at most
/// `max_per_workspace` concurrently running jobs per workspace.
pub async fn claim_due_plugin_jobs(
    db: &DatabaseConnection,
    batch_limit: i64,
    max_per_workspace: i64,
) -> Result<Vec<ClaimedPluginJobRow>, ApiError> {
    if batch_limit <= 0 || max_per_workspace <= 0 {
        return Ok(Vec::new());
    }
    let tx = db.begin().await?;
    let rows = ClaimedPluginJobRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "WITH running AS (
             SELECT workspace_id, COUNT(*)::bigint AS cnt
             FROM plugin_job_runs
             WHERE status = 'running'
             GROUP BY workspace_id
         ),
         candidates AS (
             SELECT j.id,
                    row_number() OVER (PARTITION BY j.workspace_id ORDER BY j.next_attempt_at, j.id) AS rn,
                    COALESCE(r.cnt, 0) AS running_cnt
             FROM plugin_job_runs j
             LEFT JOIN running r ON r.workspace_id = j.workspace_id
             WHERE j.status IN ('pending', 'failed')
               AND j.next_attempt_at <= now()
         ),
         picked AS (
             SELECT p.id
             FROM plugin_job_runs p
             JOIN candidates c ON c.id = p.id
             WHERE c.running_cnt + c.rn <= $2
             ORDER BY p.next_attempt_at, p.id
             LIMIT $1
             FOR UPDATE OF p SKIP LOCKED
         )
         UPDATE plugin_job_runs j
         SET status = 'running',
             attempts = j.attempts + 1,
             updated_at = now()
         FROM picked
         WHERE j.id = picked.id
         RETURNING j.id, j.workspace_id, j.installation_id, j.job_key, j.event_type,
                   j.idempotency_key, j.payload, j.status, j.attempts, j.max_attempts,
                   j.next_attempt_at, j.last_error, j.result, j.created_at, j.updated_at",
        vec![batch_limit.into(), max_per_workspace.into()],
    ))
    .all(&tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

/// Locks a `form_payment_intents` row `FOR UPDATE` inside a workspace-guarded transaction,
/// verifying that the linked record's project belongs to `workspace_id`.
pub async fn lock_payment_intent_for_settlement(
    tx: &DatabaseTransaction,
    workspace_id: Uuid,
    intent_id: Option<Uuid>,
    provider_ref: Option<&str>,
) -> Result<Option<LockedPaymentIntent>, ApiError> {
    if intent_id.is_none() && provider_ref.is_none() {
        return Ok(None);
    }
    let row = LockedPaymentIntent::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT i.id, i.record_id, i.field_id, i.amount, i.provider_ref, i.status,
                i.expires_at, i.paid_at,
                (i.expires_at <= clock_timestamp()) AS is_expired,
                f.id AS form_id, p.id AS project_id
         FROM form_payment_intents i
         JOIN form_records r ON r.id = i.record_id
         JOIN project_forms f ON f.id = r.form_id
         JOIN projects p ON p.id = f.project_id
         WHERE p.workspace_id = $1
           AND (
               ($2::uuid IS NOT NULL AND i.id = $2)
               OR ($2::uuid IS NULL AND $3::text IS NOT NULL AND i.provider_ref = $3)
           )
         FOR UPDATE OF i",
        vec![
            workspace_id.into(),
            intent_id.into(),
            provider_ref.map(str::to_owned).into(),
        ],
    ))
    .one(tx)
    .await?;
    Ok(row)
}

/// Ensures an installation row exists in `workspace_id` and locks it `FOR SHARE` inside a
/// workspace-guarded transaction when updating installation-scoped external settings/secrets/egress.
pub async fn lock_installation_in_workspace(
    tx: &DatabaseTransaction,
    workspace_id: Uuid,
    installation_id: Uuid,
) -> Result<bool, ApiError> {
    let found = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM installations WHERE workspace_id = $1 AND id = $2 FOR SHARE",
            vec![workspace_id.into(), installation_id.into()],
        ))
        .await?
        .is_some();
    Ok(found)
}
