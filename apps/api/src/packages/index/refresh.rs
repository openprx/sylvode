//! The refresher: one background task per API process that keeps the cache of every configured
//! source current.
//!
//! Scheduled and manual refreshes reserve the source with one database statement. DNS and HTTP
//! use no pooled connection. Cache writes and revocation sync commit with the token's release.
//! The completion time survives release so a request queued during a refresh skips it.

use std::time::{Duration, Instant};

use platform::{app::AppState, config::IndexSource, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DbBackend, DbErr, FromQueryResult, Statement};
use serde_json::json;
use sv_index::limits::MAX_INDEX_BYTES;
use uuid::Uuid;

use super::{
    cache,
    fetch::{self, Answer},
    store, sync,
};
use crate::error::ApiError;

/// Covers the five-second DNS lookup and the fifteen-second HTTP request.
const CLAIM_LEASE: Duration = Duration::from_secs(30);
/// How often the task looks at the sources; whether one is due depends on its own interval.
const TICK: Duration = Duration::from_secs(30);
/// Wait before the first pass, so a starting process does not fetch before it serves.
const FIRST_PASS_DELAY: Duration = Duration::from_secs(5);
/// A source whose last refresh failed is retried at most this late, whatever the interval.
const RETRY_AFTER_FAILURE_SECS: u64 = 600;

/// What one call to [`refresh_source`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// Not due, or another process holds the source.
    Skipped,
    /// The index has not changed since the cached copy.
    Unchanged,
    /// A new document was cached and synced.
    Updated,
    /// The fetch or the document failed; the last good copy stays.
    Failed,
}

/// Starts the refresher task. It ends when `stop` turns `true` or its sender is dropped.
pub fn spawn_refresher(state: AppState, mut stop: tokio::sync::watch::Receiver<bool>) {
    tokio::spawn(async move {
        let config = crate::config::runtime().packages.clone();
        let configured: Vec<String> = config.index_sources.iter().map(|source| source.id.clone()).collect();
        if let Err(error) = store::drop_unconfigured(&state.db, &configured).await {
            tracing::warn!(%error, "cached plugin indexes of removed sources were not dropped");
        }
        if config.index_sources.is_empty() {
            return;
        }
        tracing::info!(sources = configured.len(), "plugin index refresher started");
        tokio::select! {
            () = tokio::time::sleep(FIRST_PASS_DELAY) => {}
            _ = stop.changed() => return,
        }
        loop {
            for source in &config.index_sources {
                if let Err(error) = refresh_source(&state, source, false).await {
                    tracing::warn!(source = %source.id, %error, "plugin index refresh could not run");
                }
            }
            tokio::select! {
                () = tokio::time::sleep(TICK) => {}
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        return;
                    }
                }
            }
        }
    });
}

#[derive(FromQueryResult)]
struct RefreshInput {
    sampled_at: time::OffsetDateTime,
    completed_at: Option<Timestamp>,
    checked_at: Option<Timestamp>,
    error: Option<String>,
    etag: Option<String>,
}

/// Sample the database clock even on the first fetch, when the cache has no row yet.
async fn refresh_input(db: &impl ConnectionTrait, source: &IndexSource) -> Result<RefreshInput, ApiError> {
    Ok(RefreshInput::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT clock_timestamp() AS sampled_at, claims.completed_at, c.checked_at, c.error, \
           CASE WHEN c.url = $2 AND c.fetched_at IS NOT NULL THEN c.etag END AS etag \
         FROM (VALUES ($1::text)) AS source(id) LEFT JOIN package_index_cache c ON c.source_id = source.id \
         LEFT JOIN package_index_refresh_claims claims ON claims.source_id = source.id",
        [source.id.clone().into(), source.url.clone().into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| DbErr::RecordNotFound("plugin index refresh input".into()))?)
}

/// Claim only if the previous fetch completed (or its abandoned lease expired) before this
/// request started. ON CONFLICT checks the current row even after waiting on a concurrent writer.
async fn claim_source(
    db: &impl ConnectionTrait,
    source_id: &str,
    started_at: Timestamp,
    observed_completion: Option<Timestamp>,
) -> Result<Option<Uuid>, ApiError> {
    let token = Uuid::new_v4();
    let result = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO package_index_refresh_claims AS claims (source_id, token, claimed_until) \
             VALUES ($1, $2, clock_timestamp() + make_interval(secs => $4)) \
             ON CONFLICT (source_id) DO UPDATE SET token = EXCLUDED.token, \
               claimed_until = clock_timestamp() + make_interval(secs => $4) \
             WHERE (claims.claimed_until IS NULL OR claims.claimed_until < $3) \
               AND (claims.completed_at IS NULL OR claims.completed_at < $3) \
               AND claims.completed_at IS NOT DISTINCT FROM $5",
            vec![
                source_id.into(),
                token.into(),
                started_at.into(),
                CLAIM_LEASE.as_secs_f64().into(),
                observed_completion.into(),
            ],
        ))
        .await?;
    Ok((result.rows_affected() == 1).then_some(token))
}

async fn release_claim(db: &impl ConnectionTrait, source_id: &str, token: Uuid) -> Result<(), ApiError> {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE package_index_refresh_claims SET token = NULL, claimed_until = NULL, completed_at = clock_timestamp() \
         WHERE source_id = $1 AND token = $2",
        [source_id.into(), token.into()],
    ))
    .await?;
    Ok(())
}

/// Refreshes one source: fetch, validate, cache, sync. With `force` the interval is ignored.
///
/// # Errors
/// A database failure; a failed fetch is recorded and returned as [`RefreshOutcome::Failed`].
pub async fn refresh_source(state: &AppState, source: &IndexSource, force: bool) -> Result<RefreshOutcome, ApiError> {
    refresh_source_since(state, source, force, Instant::now()).await
}

pub(super) async fn refresh_source_since(
    state: &AppState,
    source: &IndexSource,
    force: bool,
    started: Instant,
) -> Result<RefreshOutcome, ApiError> {
    let prior = refresh_input(&state.db, source).await?;
    // The database took its sample before we received it. Subtracting the full elapsed time
    // gives a conservative request start on the database clock, including time queued for auth
    // or the pool, without comparing wall clocks on different replicas.
    let elapsed = time::Duration::try_from(started.elapsed()).unwrap_or(time::Duration::MAX);
    let started_at = Timestamp::from_utc(prior.sampled_at.saturating_sub(elapsed));
    if !force && !due(&prior, crate::config::runtime().packages.index_refresh_secs) {
        return Ok(RefreshOutcome::Skipped);
    }
    let claim_started = tokio::time::Instant::now();
    let Some(token) = claim_source(&state.db, &source.id, started_at, prior.completed_at).await? else {
        return Ok(RefreshOutcome::Skipped);
    };
    // Bound even a delayed claim response. A resumed claimant must not start a GET after its
    // lease may have expired. The HTTP client also has its own shorter total timeout.
    let deadline = claim_started + CLAIM_LEASE;
    let answer = if tokio::time::Instant::now() >= deadline {
        Err(fetch::FetchError::Timeout)
    } else {
        tokio::time::timeout_at(deadline, async {
            let target = crate::outbound::resolve_outbound_target(&source.url)
                .await
                .map_err(|error| fetch::refusal(&error))?;
            if tokio::time::Instant::now() >= deadline {
                return Err(fetch::FetchError::Timeout);
            }
            fetch::get_resolved(&target, MAX_INDEX_BYTES, prior.etag.as_deref(), "application/json").await
        })
        .await
        .unwrap_or(Err(fetch::FetchError::Timeout))
    };
    let result = save_answer(state, source, token, prior.error.as_deref(), answer).await;
    if result.is_err()
        && let Err(error) = release_claim(&state.db, &source.id, token).await
    {
        tracing::warn!(source = %source.id, %error, "could not release plugin index refresh claim");
    }
    result
}

async fn save_answer(
    state: &AppState,
    source: &IndexSource,
    token: Uuid,
    prior_error: Option<&str>,
    answer: Result<Answer, fetch::FetchError>,
) -> Result<RefreshOutcome, ApiError> {
    let publication = crate::locks::IndexPublication::begin(&state.db, &source.id).await?;
    if !publication.owns_claim(token).await? {
        return Ok(RefreshOutcome::Skipped);
    }
    let tx = publication.tx();
    let (outcome, disabled, tx) = match answer {
        Ok(Answer::NotModified) => {
            // The copy is current, but the sync runs again on it: a revocation that raced an approve
            // or enable when the document first arrived is closed here, without waiting for the
            // index to change. The sync is idempotent.
            let (disabled, tx) = if let Some(doc) = cache::load(tx, source).await? {
                let fences = index_fences(publication, &doc).await?;
                store::save_unchanged(fences.tx(), &source.id).await?;
                let stopped = apply_sync(&fences, source, &doc).await?;
                (stopped, fences.into_transaction())
            } else {
                store::save_unchanged(tx, &source.id).await?;
                (0, publication.into_transaction())
            };
            (RefreshOutcome::Unchanged, disabled, tx)
        }
        Ok(Answer::Body { bytes, etag }) => match cache::parse_body(bytes.clone()).await {
            Ok(doc) => {
                let fences = index_fences(publication, &doc).await?;
                store::save_fetched(
                    fences.tx(),
                    &store::Fetched {
                        source_id: &source.id,
                        url: &source.url,
                        etag: etag.as_deref(),
                        body: &bytes,
                        generated_at: i64::try_from(doc.generated_at)
                            .ok()
                            .and_then(|secs| Timestamp::from_unix_timestamp(secs, 0)),
                        plugin_count: i32::try_from(doc.plugins.len()).unwrap_or(i32::MAX),
                    },
                )
                .await?;
                let stopped = apply_sync(&fences, source, &doc).await?;
                (RefreshOutcome::Updated, stopped, fences.into_transaction())
            }
            Err(issues) => {
                record_failure(tx, source, prior_error, &format!("invalid_document: {issues}")).await?;
                (RefreshOutcome::Failed, 0, publication.into_transaction())
            }
        },
        Err(error) => {
            record_failure(tx, source, prior_error, &error.text()).await?;
            (RefreshOutcome::Failed, 0, publication.into_transaction())
        }
    };
    release_claim(&tx, &source.id, token).await?;
    tx.commit().await?;
    if disabled > 0
        && let Err(error) = crate::extensions::rules::refresh(&state.db).await
    {
        tracing::warn!(%error, "the plugin rule registry was not refreshed");
    }
    Ok(outcome)
}

async fn index_fences(
    publication: crate::locks::IndexPublication,
    doc: &sv_index::IndexDoc,
) -> Result<crate::locks::WorkspaceFences, ApiError> {
    let keys = doc
        .publishers
        .values()
        .flat_map(|p| &p.keys)
        .filter(|k| k.status == sv_index::KeyStatus::Revoked)
        .map(|k| k.key_id.clone())
        .collect();
    let digests = doc
        .plugins
        .iter()
        .flat_map(|p| &p.versions)
        .filter(|v| v.status == sv_index::VersionStatus::Revoked)
        .map(|v| v.digest.clone())
        .collect();
    publication.workspaces(keys, digests).await
}

/// Applies what `doc` revokes and records the sync's warnings; returns how many installations it
/// disabled.
async fn apply_sync(
    fences: &crate::locks::WorkspaceFences,
    source: &IndexSource,
    doc: &sv_index::IndexDoc,
) -> Result<usize, ApiError> {
    let report = sync::apply(fences, &source.id, doc).await?;
    store::save_warnings(fences.tx(), &source.id, &report.warnings).await?;
    if report.keys_revoked > 0 || report.installations_disabled > 0 {
        tracing::warn!(
            source = %source.id,
            keys = report.keys_revoked,
            installations = report.installations_disabled,
            "the plugin index revoked keys or versions"
        );
    }
    Ok(report.installations_disabled)
}

/// Whether a source is due: its interval has passed since the last check, or, after a failure, the
/// shorter retry delay.
fn due(prior: &RefreshInput, interval_secs: u64) -> bool {
    let Some(checked_at) = prior.checked_at else {
        return true;
    };
    let wait = if prior.error.is_some() {
        interval_secs.min(RETRY_AFTER_FAILURE_SECS)
    } else {
        interval_secs
    };
    let waited = prior
        .sampled_at
        .unix_timestamp()
        .saturating_sub(checked_at.unix_timestamp());
    u64::try_from(waited).is_ok_and(|waited| waited >= wait)
}

/// Records a failed refresh. The event is written when the error is new, so an index that stays
/// down fills the log once, not once per retry.
async fn record_failure(
    db: &impl ConnectionTrait,
    source: &IndexSource,
    prior_error: Option<&str>,
    error: &str,
) -> Result<(), ApiError> {
    let error: String = error.chars().take(500).collect();
    let is_new = prior_error != Some(error.as_str());
    store::save_failure(db, &source.id, &source.url, &error).await?;
    if is_new {
        store::insert_event(db, None, &source.id, "refresh_failed", json!({ "error": error })).await?;
    }
    tracing::warn!(source = %source.id, %error, "plugin index refresh failed");
    Ok(())
}
