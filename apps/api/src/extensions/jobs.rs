//! Background `world job` queue, worker claiming, exponential backoff, dead-letter transitions,
//! and dead-letter replay for Stage 2 plugins.

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::ApiError;
use crate::extensions::http_client::{PluginHttpClient, PluginHttpRequest};
use crate::extensions::secrets::{PluginSecretValue, load_all_decrypted_secrets, scrub_json_value, scrub_secrets};
use crate::locks::{self, ClaimedPluginJobRow};

/// Maximum concurrently running plugin jobs per workspace.
pub const MAX_CONCURRENT_JOBS_PER_WORKSPACE: i64 = 8;
/// Default retry budget before a failing job moves to `dead_letter`.
pub const DEFAULT_MAX_ATTEMPTS: i32 = 5;
/// Base retry backoff multiplier (`2^attempts * 5s`).
pub const BASE_BACKOFF_SECS: i64 = 5;

/// Computes exponential backoff delay in seconds: `2^attempts * 5s` (clamped safely against overflow).
#[must_use]
pub fn backoff_seconds(attempts: i32) -> i64 {
    let shift = u32::try_from(attempts.clamp(0, 16)).unwrap_or(0);
    1_i64
        .checked_shl(shift)
        .unwrap_or(65_536)
        .saturating_mul(BASE_BACKOFF_SECS)
}

/// Public representation of a row in `plugin_job_runs`.
#[derive(Debug, Clone, Serialize, Deserialize, FromQueryResult)]
pub struct PluginJobRunRow {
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

impl From<ClaimedPluginJobRow> for PluginJobRunRow {
    fn from(row: ClaimedPluginJobRow) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            installation_id: row.installation_id,
            job_key: row.job_key,
            event_type: row.event_type,
            idempotency_key: row.idempotency_key,
            payload: row.payload,
            status: row.status,
            attempts: row.attempts,
            max_attempts: row.max_attempts,
            next_attempt_at: row.next_attempt_at,
            last_error: row.last_error,
            result: row.result,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Parameters for enqueueing an idempotent background plugin job.
#[derive(Debug, Clone)]
pub struct EnqueuePluginJob {
    pub workspace_id: Uuid,
    pub installation_id: Uuid,
    pub job_key: String,
    pub event_type: String,
    pub idempotency_key: String,
    pub payload: Value,
    pub max_attempts: Option<i32>,
}

/// Result of attempting to enqueue an idempotent plugin job.
#[derive(Debug, Clone)]
pub enum EnqueueOutcome {
    Enqueued(Box<PluginJobRunRow>),
    Duplicate,
}

fn validate_identifier(name: &str, value: &str, max_len: usize) -> Result<(), ApiError> {
    if value.is_empty() || value.len() > max_len {
        return Err(ApiError::BadRequest(format!(
            "{name} must be between 1 and {max_len} characters"
        )));
    }
    Ok(())
}

/// Inserts a new pending job idempotently (`ON CONFLICT DO NOTHING` on `(installation_id, job_key, idempotency_key)`).
pub async fn enqueue_job(db: &impl ConnectionTrait, input: EnqueuePluginJob) -> Result<EnqueueOutcome, ApiError> {
    validate_identifier("job_key", &input.job_key, 64)?;
    validate_identifier("event_type", &input.event_type, 96)?;
    validate_identifier("idempotency_key", &input.idempotency_key, 128)?;
    let max_attempts = input.max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS).clamp(1, 20);

    let inserted = PluginJobRunRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO plugin_job_runs
         (workspace_id, installation_id, job_key, event_type, idempotency_key, payload, max_attempts)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (installation_id, job_key, idempotency_key) DO NOTHING
         RETURNING id, workspace_id, installation_id, job_key, event_type, idempotency_key,
                   payload, status, attempts, max_attempts, next_attempt_at, last_error,
                   result, created_at, updated_at",
        vec![
            input.workspace_id.into(),
            input.installation_id.into(),
            input.job_key.into(),
            input.event_type.into(),
            input.idempotency_key.into(),
            input.payload.into(),
            max_attempts.into(),
        ],
    ))
    .one(db)
    .await?;

    Ok(inserted.map_or(EnqueueOutcome::Duplicate, |row| EnqueueOutcome::Enqueued(Box::new(row))))
}

/// Claims due jobs with `FOR UPDATE SKIP LOCKED` while enforcing the per-workspace running limit.
pub async fn claim_due_jobs(db: &DatabaseConnection, batch_limit: i64) -> Result<Vec<PluginJobRunRow>, ApiError> {
    let rows = locks::claim_due_plugin_jobs(db, batch_limit, MAX_CONCURRENT_JOBS_PER_WORKSPACE).await?;
    Ok(rows.into_iter().map(PluginJobRunRow::from).collect())
}

/// Marks a claimed job completed after scrubbing active secrets from its JSON result.
pub async fn complete_job(
    db: &impl ConnectionTrait,
    job_id: Uuid,
    mut result: Value,
    active_secrets: &[&str],
) -> Result<(), ApiError> {
    scrub_json_value(&mut result, active_secrets);
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE plugin_job_runs
         SET status = 'completed',
             result = $2,
             last_error = NULL,
             updated_at = now()
         WHERE id = $1",
        vec![job_id.into(), result.into()],
    ))
    .await?;
    Ok(())
}

/// Marks a claimed job failed with exponential backoff (`2^attempts * 5s`), or transitions it to
/// `dead_letter` once `attempts >= max_attempts`. Always scrubs secrets from the error text.
pub async fn fail_job(
    db: &impl ConnectionTrait,
    job_id: Uuid,
    attempts: i32,
    max_attempts: i32,
    error_message: &str,
    active_secrets: &[&str],
) -> Result<String, ApiError> {
    let scrubbed_error = scrub_secrets(error_message, active_secrets);
    let next_status = if attempts >= max_attempts {
        "dead_letter"
    } else {
        "failed"
    };
    let delay_secs = backoff_seconds(attempts);

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE plugin_job_runs
         SET status = $2,
             last_error = $3,
             next_attempt_at = CASE
                 WHEN $2 = 'dead_letter' THEN next_attempt_at
                 ELSE now() + ($4::bigint * interval '1 second')
             END,
             updated_at = now()
         WHERE id = $1",
        vec![
            job_id.into(),
            next_status.into(),
            scrubbed_error.into(),
            delay_secs.into(),
        ],
    ))
    .await?;
    Ok(next_status.to_owned())
}

/// Lists jobs for an installation, optionally filtered by status.
pub async fn list_jobs(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    status_filter: Option<&str>,
    limit: i64,
) -> Result<Vec<PluginJobRunRow>, ApiError> {
    let bounded_limit = limit.clamp(1, 200);
    if let Some(status) = status_filter
        && !matches!(status, "pending" | "running" | "completed" | "failed" | "dead_letter")
    {
        return Err(ApiError::BadRequest(format!("invalid job status filter `{status}`")));
    }
    let rows = PluginJobRunRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, installation_id, job_key, event_type, idempotency_key,
                payload, status, attempts, max_attempts, next_attempt_at, last_error,
                result, created_at, updated_at
         FROM plugin_job_runs
         WHERE workspace_id = $1
           AND installation_id = $2
           AND ($3::text IS NULL OR status = $3)
         ORDER BY created_at DESC
         LIMIT $4",
        vec![
            workspace_id.into(),
            installation_id.into(),
            status_filter.map(str::to_owned).into(),
            bounded_limit.into(),
        ],
    ))
    .all(db)
    .await?;
    Ok(rows)
}

/// Replays a `dead_letter` or `failed` job by resetting its status to `pending` and `attempts = 0`.
pub async fn replay_job(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    job_id: Uuid,
) -> Result<PluginJobRunRow, ApiError> {
    let existing = PluginJobRunRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, installation_id, job_key, event_type, idempotency_key,
                payload, status, attempts, max_attempts, next_attempt_at, last_error,
                result, created_at, updated_at
         FROM plugin_job_runs
         WHERE id = $1 AND workspace_id = $2 AND installation_id = $3",
        vec![job_id.into(), workspace_id.into(), installation_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::not_found("plugin job not found"))?;

    if !matches!(existing.status.as_str(), "dead_letter" | "failed") {
        return Err(ApiError::Conflict(format!(
            "only dead_letter or failed jobs can be replayed (current status: {})",
            existing.status
        )));
    }

    let updated = PluginJobRunRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE plugin_job_runs
         SET status = 'pending',
             attempts = 0,
             next_attempt_at = now(),
             last_error = NULL,
             updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND installation_id = $3
           AND status IN ('dead_letter', 'failed')
         RETURNING id, workspace_id, installation_id, job_key, event_type, idempotency_key,
                   payload, status, attempts, max_attempts, next_attempt_at, last_error,
                   result, created_at, updated_at",
        vec![job_id.into(), workspace_id.into(), installation_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::Conflict("job state changed concurrently".to_string()))?;

    Ok(updated)
}

#[derive(Deserialize)]
struct OutboundJobAction {
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    secret_injections: Vec<(String, String)>,
}

/// Worker tick entrypoint: claims due plugin jobs with `FOR UPDATE SKIP LOCKED`, executes them
/// under the installation's egress & secret boundaries, and records scrubbed completion or backoff.
pub async fn process_due_plugin_jobs(db: &DatabaseConnection, batch_limit: usize) -> Result<usize, ApiError> {
    let limit = i64::try_from(batch_limit.clamp(1, 256)).unwrap_or(16);
    let claimed = claim_due_jobs(db, limit).await?;
    let count = claimed.len();
    let http_client = PluginHttpClient::new();
    let ring = crate::config::runtime().plugin_secrets.ring();

    for job in claimed {
        let active_secrets: Vec<PluginSecretValue> = match ring {
            Some(r) => load_all_decrypted_secrets(db, r, job.workspace_id, job.installation_id)
                .await
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let secret_refs: Vec<&str> = active_secrets.iter().map(PluginSecretValue::expose).collect();

        let installation_active = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM installations WHERE id = $1 AND workspace_id = $2 AND status = 'active'",
                vec![job.installation_id.into(), job.workspace_id.into()],
            ))
            .await?
            .is_some();

        if !installation_active {
            fail_job(
                db,
                job.id,
                job.attempts,
                job.max_attempts,
                "installation is not active",
                &secret_refs,
            )
            .await?;
            continue;
        }

        if let Some(http_spec) = job.payload.get("http_request") {
            match serde_json::from_value::<OutboundJobAction>(http_spec.clone()) {
                Ok(action) => {
                    let req = PluginHttpRequest {
                        method: action.method,
                        url: action.url,
                        headers: action.headers,
                        body: action.body.map(String::into_bytes),
                        timeout_ms: action.timeout_ms,
                        secret_injections: action.secret_injections,
                    };
                    match http_client
                        .send(db, ring, job.workspace_id, job.installation_id, None, req)
                        .await
                    {
                        Ok(resp) if (200..300).contains(&resp.status) => {
                            let body_text = String::from_utf8_lossy(&resp.body).into_owned();
                            complete_job(
                                db,
                                job.id,
                                json!({
                                    "status": resp.status,
                                    "body": body_text,
                                }),
                                &secret_refs,
                            )
                            .await?;
                        }
                        Ok(resp) => {
                            fail_job(
                                db,
                                job.id,
                                job.attempts,
                                job.max_attempts,
                                &format!("outbound job target returned HTTP {}", resp.status),
                                &secret_refs,
                            )
                            .await?;
                        }
                        Err(err) => {
                            fail_job(
                                db,
                                job.id,
                                job.attempts,
                                job.max_attempts,
                                &err.to_string(),
                                &secret_refs,
                            )
                            .await?;
                        }
                    }
                }
                Err(err) => {
                    fail_job(
                        db,
                        job.id,
                        job.attempts,
                        job.max_attempts,
                        &format!("invalid http_request payload: {err}"),
                        &secret_refs,
                    )
                    .await?;
                }
            }
        } else {
            complete_job(
                db,
                job.id,
                json!({
                    "handled": true,
                    "job_key": job.job_key,
                    "event_type": job.event_type,
                }),
                &secret_refs,
            )
            .await?;
        }
    }

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::backoff_seconds;

    #[test]
    fn exponential_backoff_formula_and_overflow_safety() {
        assert_eq!(backoff_seconds(0), 5);
        assert_eq!(backoff_seconds(1), 10);
        assert_eq!(backoff_seconds(2), 20);
        assert_eq!(backoff_seconds(3), 40);
        assert_eq!(backoff_seconds(4), 80);
        assert_eq!(backoff_seconds(5), 160);
        assert_eq!(backoff_seconds(-3), 5);
        assert_eq!(backoff_seconds(100), 65_536 * 5);
    }
}
