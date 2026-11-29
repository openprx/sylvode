//! The refresher: one background task per API process that keeps the cache of every configured
//! source current.
//!
//! A scheduled or manual refresh claims the source before resolving DNS. The claim is a token in
//! `PostgreSQL`, so DNS uses no pooled connection. The fetch transaction checks ownership and holds
//! the source's advisory lock through HTTP, cache writes and revocation sync. Committing releases
//! the claim. A process that dies during resolution leaves a short-lived token.

use std::time::Duration;

use platform::{app::AppState, config::IndexSource, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use serde_json::json;
use sv_index::limits::MAX_INDEX_BYTES;
use uuid::Uuid;

use super::{
    cache,
    fetch::{self, Answer},
    store, sync,
};
use crate::error::ApiError;

/// Namespace of the advisory lock; the second key is a hash of the source id ("SIDX").
const LOCK_NAMESPACE: i32 = 0x5349_4458;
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

/// Reserve the DNS phase without keeping a transaction open. The lease covers the five-second
/// lookup and pool reacquisition. After expiry only the current token can enter the fetch phase.
async fn claim_source(db: &impl ConnectionTrait, source_id: &str) -> Result<Option<Uuid>, ApiError> {
    let token = Uuid::new_v4();
    let result = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO cache_entries (namespace, cache_key, payload, expires_at) \
             SELECT 'package_index_refresh', $2, to_jsonb($3::uuid), now() + interval '30 seconds' \
             WHERE pg_try_advisory_xact_lock($1, hashtext($2)) \
             ON CONFLICT (namespace, cache_key) DO UPDATE \
             SET payload = EXCLUDED.payload, expires_at = EXCLUDED.expires_at \
             WHERE cache_entries.expires_at <= now()",
            vec![LOCK_NAMESPACE.into(), source_id.into(), token.into()],
        ))
        .await?;
    Ok((result.rows_affected() == 1).then_some(token))
}

async fn release_claim(db: &impl ConnectionTrait, source_id: &str, token: Uuid) -> Result<bool, ApiError> {
    let result = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM cache_entries WHERE namespace = 'package_index_refresh' \
             AND cache_key = $1 AND payload = to_jsonb($2::uuid)",
            vec![source_id.into(), token.into()],
        ))
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Refreshes one source: fetch, validate, cache, sync. With `force` the interval is ignored.
///
/// # Errors
/// A database failure; a failed fetch is not an error, it is recorded and returned as
/// [`RefreshOutcome::Failed`].
pub async fn refresh_source(state: &AppState, source: &IndexSource, force: bool) -> Result<RefreshOutcome, ApiError> {
    let interval = crate::config::runtime().packages.index_refresh_secs;
    if !force {
        let prior = store::cache_meta(&state.db, &source.id).await?;
        if !prior
            .as_ref()
            .is_none_or(|prior| due(prior, interval, Timestamp::now()))
        {
            return Ok(RefreshOutcome::Skipped);
        }
    }
    let Some(token) = claim_source(&state.db, &source.id).await? else {
        return Ok(RefreshOutcome::Skipped);
    };
    let result = refresh_claimed(state, source, force, interval, token).await;
    if result.is_err()
        && let Err(error) = release_claim(&state.db, &source.id, token).await
    {
        tracing::warn!(source = %source.id, %error, "could not release plugin index refresh claim");
    }
    result
}

async fn refresh_claimed(
    state: &AppState,
    source: &IndexSource,
    force: bool,
    interval: u64,
    token: Uuid,
) -> Result<RefreshOutcome, ApiError> {
    let resolved = crate::outbound::resolve_outbound_target(&source.url).await;
    let tx = state.db.begin().await?;
    // A contender may briefly hold the advisory lock while inspecting our DNS lease. Once we
    // hold it, no new caller can claim this source, even if the lease expires during the fetch.
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock($1, hashtext($2))",
        vec![LOCK_NAMESPACE.into(), source.id.clone().into()],
    ))
    .await?;
    // This deletion becomes visible only at commit, together with the outcome of the fetch.
    if !release_claim(&tx, &source.id, token).await? {
        return Ok(RefreshOutcome::Skipped);
    }
    let prior = store::cache_meta(&tx, &source.id).await?;
    if !force
        && !prior
            .as_ref()
            .is_none_or(|prior| due(prior, interval, Timestamp::now()))
    {
        tx.commit().await?;
        return Ok(RefreshOutcome::Skipped);
    }
    // A conditional request only for a copy of this very URL.
    let etag = prior
        .as_ref()
        .filter(|prior| prior.url == source.url && prior.fetched_at.is_some())
        .and_then(|prior| prior.etag.clone());
    let answer = match &resolved {
        Ok(target) => fetch::get_resolved(target, MAX_INDEX_BYTES, etag.as_deref(), "application/json").await,
        Err(error) => Err(fetch::refusal(error)),
    };
    let (outcome, disabled) = match answer {
        Ok(Answer::NotModified) => {
            store::save_unchanged(&tx, &source.id).await?;
            // The copy is current, but the sync runs again on it: a revocation that raced an approve
            // or enable when the document first arrived is closed here, without waiting for the
            // index to change. The sync is idempotent.
            let disabled = match cache::load(&tx, source).await? {
                Some(doc) => apply_sync(&tx, source, &doc).await?,
                None => 0,
            };
            (RefreshOutcome::Unchanged, disabled)
        }
        Ok(Answer::Body { bytes, etag }) => match cache::parse_body(bytes.clone()).await {
            Ok(doc) => {
                store::save_fetched(
                    &tx,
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
                (RefreshOutcome::Updated, apply_sync(&tx, source, &doc).await?)
            }
            Err(issues) => {
                record_failure(&tx, source, prior.as_ref(), &format!("invalid_document: {issues}")).await?;
                (RefreshOutcome::Failed, 0)
            }
        },
        Err(error) => {
            record_failure(&tx, source, prior.as_ref(), &error.text()).await?;
            (RefreshOutcome::Failed, 0)
        }
    };
    tx.commit().await?;
    if disabled > 0
        && let Err(error) = crate::extensions::rules::refresh(&state.db).await
    {
        tracing::warn!(%error, "the plugin rule registry was not refreshed");
    }
    Ok(outcome)
}

/// Applies what `doc` revokes and records the sync's warnings; returns how many installations it
/// disabled.
async fn apply_sync(
    tx: &impl ConnectionTrait,
    source: &IndexSource,
    doc: &sv_index::IndexDoc,
) -> Result<usize, ApiError> {
    let report = sync::apply(tx, &source.id, doc).await?;
    store::save_warnings(tx, &source.id, &report.warnings).await?;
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
fn due(prior: &store::CacheMeta, interval_secs: u64, now: Timestamp) -> bool {
    let wait = if prior.error.is_some() {
        interval_secs.min(RETRY_AFTER_FAILURE_SECS)
    } else {
        interval_secs
    };
    let waited = now.unix_timestamp().saturating_sub(prior.checked_at.unix_timestamp());
    u64::try_from(waited).is_ok_and(|waited| waited >= wait)
}

/// Records a failed refresh. The event is written when the error is new, so an index that stays
/// down fills the log once, not once per retry.
async fn record_failure(
    db: &impl ConnectionTrait,
    source: &IndexSource,
    prior: Option<&store::CacheMeta>,
    error: &str,
) -> Result<(), ApiError> {
    let error: String = error.chars().take(500).collect();
    let is_new = prior.is_none_or(|prior| prior.error.as_deref() != Some(error.as_str()));
    store::save_failure(db, &source.id, &source.url, &error).await?;
    if is_new {
        store::insert_event(db, None, &source.id, "refresh_failed", json!({ "error": error })).await?;
    }
    tracing::warn!(source = %source.id, %error, "plugin index refresh failed");
    Ok(())
}
