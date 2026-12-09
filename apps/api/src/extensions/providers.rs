//! Short-TTL read cache for Stage 2 external `world provider` plugins backed by `plugin_provider_cache`.

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::ApiError;
use crate::extensions::secrets::scrub_json_value;

/// Minimum allowed provider cache TTL in seconds.
pub const MIN_CACHE_TTL_SECS: i64 = 5;
/// Maximum allowed provider cache TTL in seconds.
pub const MAX_CACHE_TTL_SECS: i64 = 3_600;

/// A cached provider response entry.
#[derive(Debug, Clone, Serialize, Deserialize, FromQueryResult)]
pub struct ProviderCacheEntry {
    pub installation_id: Uuid,
    pub workspace_id: Uuid,
    pub provider_key: String,
    pub query_hash: String,
    pub payload: Value,
    pub expires_at: Timestamp,
    pub cached_at: Timestamp,
}

/// Validates provider cache TTL bounds (`5..=3600` seconds).
pub fn validate_cache_ttl(ttl_secs: i64) -> Result<i64, ApiError> {
    if !(MIN_CACHE_TTL_SECS..=MAX_CACHE_TTL_SECS).contains(&ttl_secs) {
        return Err(ApiError::BadRequest(format!(
            "cache_ttl_secs must be between {MIN_CACHE_TTL_SECS} and {MAX_CACHE_TTL_SECS}"
        )));
    }
    Ok(ttl_secs)
}

/// Computes a deterministic 64-char SHA-256 hex digest for a canonicalized provider query.
pub fn compute_query_hash(provider_key: &str, query: &Value) -> Result<String, ApiError> {
    if provider_key.is_empty() || provider_key.len() > 64 {
        return Err(ApiError::BadRequest(
            "provider_key must be between 1 and 64 characters".to_string(),
        ));
    }
    let canonical = serde_jcs::to_string(query).map_err(|_| ApiError::BadRequest("query must be valid JSON".into()))?;
    let mut hasher = Sha256::new();
    hasher.update(provider_key.as_bytes());
    hasher.update(b"\0");
    hasher.update(canonical.as_bytes());
    Ok(hex::encode(hasher.finalize()))
}

/// Reads an unexpired cache entry for `(installation_id, provider_key, query_hash)`.
pub async fn get_cached(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    provider_key: &str,
    query_hash: &str,
) -> Result<Option<ProviderCacheEntry>, ApiError> {
    let row = ProviderCacheEntry::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT installation_id, workspace_id, provider_key, query_hash, payload, expires_at, cached_at
         FROM plugin_provider_cache
         WHERE workspace_id = $1
           AND installation_id = $2
           AND provider_key = $3
           AND query_hash = $4
           AND expires_at > now()",
        vec![
            workspace_id.into(),
            installation_id.into(),
            provider_key.to_owned().into(),
            query_hash.to_owned().into(),
        ],
    ))
    .one(db)
    .await?;
    Ok(row)
}

/// Writes or refreshes a scrubbed cache entry with a bounded TTL (`5..=3600s`).
#[allow(clippy::too_many_arguments)]
pub async fn put_cached(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    provider_key: &str,
    query_hash: &str,
    mut payload: Value,
    ttl_secs: i64,
    active_secrets: &[&str],
) -> Result<ProviderCacheEntry, ApiError> {
    let ttl = validate_cache_ttl(ttl_secs)?;
    scrub_json_value(&mut payload, active_secrets);

    let owned = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM installations WHERE id = $1 AND workspace_id = $2",
            vec![installation_id.into(), workspace_id.into()],
        ))
        .await?
        .is_some();
    if !owned {
        return Err(ApiError::not_found("installation not found"));
    }

    let row = ProviderCacheEntry::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO plugin_provider_cache
         (installation_id, workspace_id, provider_key, query_hash, payload, expires_at, cached_at)
         VALUES ($1, $2, $3, $4, $5, now() + ($6::bigint * interval '1 second'), now())
         ON CONFLICT (installation_id, provider_key, query_hash) DO UPDATE SET
           payload = EXCLUDED.payload,
           expires_at = EXCLUDED.expires_at,
           cached_at = now()
         WHERE plugin_provider_cache.workspace_id = EXCLUDED.workspace_id
         RETURNING installation_id, workspace_id, provider_key, query_hash, payload, expires_at, cached_at",
        vec![
            installation_id.into(),
            workspace_id.into(),
            provider_key.to_owned().into(),
            query_hash.to_owned().into(),
            payload.into(),
            ttl.into(),
        ],
    ))
    .one(db)
    .await?
    .ok_or(ApiError::Internal)?;
    Ok(row)
}

/// Invalidates cached provider entries for an installation (all providers or a single `provider_key`).
pub async fn invalidate_cache(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    provider_key: Option<&str>,
) -> Result<u64, ApiError> {
    let res = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM plugin_provider_cache
             WHERE workspace_id = $1
               AND installation_id = $2
               AND ($3::text IS NULL OR provider_key = $3)",
            vec![
                workspace_id.into(),
                installation_id.into(),
                provider_key.map(str::to_owned).into(),
            ],
        ))
        .await?;
    Ok(res.rows_affected())
}

/// Prunes expired rows from `plugin_provider_cache`.
pub async fn prune_expired_cache(db: &impl ConnectionTrait) -> Result<u64, ApiError> {
    let res = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM plugin_provider_cache WHERE expires_at <= now()",
            vec![],
        ))
        .await?;
    Ok(res.rows_affected())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::{compute_query_hash, validate_cache_ttl};

    #[test]
    fn ttl_bounds_and_canonical_query_hashing() {
        assert!(validate_cache_ttl(5).is_ok());
        assert!(validate_cache_ttl(3600).is_ok());
        assert!(validate_cache_ttl(4).is_err());
        assert!(validate_cache_ttl(3601).is_err());

        let h1 = compute_query_hash("rates", &json!({"b": 2, "a": 1})).expect("hash 1");
        let h2 = compute_query_hash("rates", &json!({"a": 1, "b": 2})).expect("hash 2");
        let h3 = compute_query_hash("other", &json!({"a": 1, "b": 2})).expect("hash 3");
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2, "JCS canonicalization must make key order irrelevant");
        assert_ne!(h1, h3);
    }
}
