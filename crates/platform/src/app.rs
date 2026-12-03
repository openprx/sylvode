use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use sea_orm::{ConnectOptions, Database, DatabaseConnection};

use crate::cache::CacheClient;
use crate::config::{AppConfig, DatabaseRuntime};

static NEXT_CACHE_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct AppState {
    pub cfg: AppConfig,
    pub db: DatabaseConnection,
    /// Per-process Flow effective-permission cache, type-erased here to keep the generic
    /// `platform` crate independent of the API crate that owns the authorization types.
    pub flow_permission_cache: FlowPermissionCacheSlot,
}

impl AppState {
    /// Returns the active pluggable [`CacheClient`] (memory + PG `NOTIFY` by default, swappable
    /// to Redis without changing callers).
    #[must_use]
    pub fn cache(&self) -> CacheClient {
        crate::cache::global()
    }

    /// Returns `0` when the process-wide cache was explicitly initialized at server startup
    /// (allowing cross-instance `PgNotifyBus` invalidation on shared keys) or a unique per-state
    /// scope id in tests where parallel [`AppState`] instances back separate scratch databases.
    #[must_use]
    pub fn cache_scope(&self) -> u64 {
        if crate::cache::is_explicitly_initialized() {
            0
        } else {
            self.flow_permission_cache.scope_id
        }
    }

    /// Cache key for a site lookup by slug, isolated per [`AppState`] in parallel tests.
    #[must_use]
    pub fn site_slug_cache_key(&self, slug: &str) -> String {
        let scope = self.cache_scope();
        if scope == 0 {
            format!("site:slug:{slug}")
        } else {
            format!("site:slug:{scope}:{slug}")
        }
    }
}

/// A cloneable, per-[`AppState`] slot for the API crate's effective-permission cache.
///
/// The slot is deliberately not a global registry. The concrete cache remains in
/// `apps/api/src/flow/collab/permission_cache.rs`; type erasure avoids a dependency from this
/// lower-level crate back to the API crate.
#[derive(Clone)]
pub struct FlowPermissionCacheSlot {
    inner: Arc<Mutex<Option<Arc<dyn Any + Send + Sync>>>>,
    scope_id: u64,
}

impl Default for FlowPermissionCacheSlot {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(None)),
            scope_id: NEXT_CACHE_SCOPE_ID.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl FlowPermissionCacheSlot {
    /// Returns the slot's concrete service, initializing it exactly once. A type mismatch is
    /// reported as `None` so callers can fail closed instead of panicking on an internal wiring
    /// error.
    pub fn get_or_init<T, F>(&self, init: F) -> Option<Arc<T>>
    where
        T: Any + Send + Sync,
        F: FnOnce() -> T,
    {
        let mut stored = self.inner.lock();
        if let Some(service) = stored.as_ref() {
            return Arc::clone(service).downcast::<T>().ok();
        }
        let service = Arc::new(init());
        *stored = Some(service.clone());
        drop(stored);
        Some(service)
    }
}

/// Opens the connection pool described by the `[database]` section.
///
/// The pool shape used to be hardcoded here; it now comes from the configuration file so a
/// deployment can size it without a rebuild. Takes a [`DatabaseRuntime`] rather than the raw
/// section so that "the file names a database" is settled by
/// [`crate::config::SylvodeConfig::database_runtime`] before anything tries to connect.
pub async fn connect_db(database: &DatabaseRuntime) -> Result<DatabaseConnection, sea_orm::DbErr> {
    let mut opts = ConnectOptions::new(database.url.expose().to_string());
    opts.max_connections(database.max_connections)
        .min_connections(database.min_connections)
        .connect_timeout(Duration::from_secs(database.connect_timeout_seconds))
        .idle_timeout(Duration::from_secs(database.idle_timeout_seconds))
        .acquire_timeout(Duration::from_secs(database.acquire_timeout_seconds));

    Database::connect(opts).await
}
