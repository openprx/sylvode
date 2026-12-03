//! Pluggable caching and cross-instance invalidation abstraction for Sylvode.
//!
//! Business logic (Universal Forms, Front-Site metadata, public file authorization, and public
//! query projections) depends strictly on [`CacheStore`] and [`InvalidationBus`] via
//! [`CacheClient`]. The default backend runs an in-process bounded TTL cache ([`MemoryCache`])
//! paired with `PostgreSQL` `NOTIFY` ([`PgNotifyBus`]) for multi-instance coherence, and can be
//! swapped to Redis (or `PostgreSQL` `UNLOGGED` L2) without touching callers.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;
use tokio::sync::broadcast;

/// `PostgreSQL` `LISTEN/NOTIFY` channel used for cross-instance cache invalidation.
pub const PG_NOTIFY_CHANNEL: &str = "sv_cache_invalidate";

/// Boxed future alias for dyn-compatible async cache traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("cache serialization failed: {0}")]
    Codec(String),
    #[error("cache backend failed: {0}")]
    Backend(String),
}

/// Cross-instance invalidation event emitted on writes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InvalidationEvent {
    DeleteKey { key: String },
    BumpEpoch { namespace: String },
}

/// Backend-agnostic key-value + namespace-epoch cache contract.
///
/// Implement this trait for Redis, `PostgreSQL` `UNLOGGED` tables, or in-process memory.
pub trait CacheStore: Send + Sync {
    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, CacheError>>;
    fn set<'a>(&'a self, key: &'a str, value: Vec<u8>, ttl: Duration) -> BoxFuture<'a, Result<(), CacheError>>;
    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), CacheError>>;
    fn epoch<'a>(&'a self, namespace: &'a str) -> BoxFuture<'a, Result<u64, CacheError>>;
    fn bump_epoch<'a>(&'a self, namespace: &'a str) -> BoxFuture<'a, Result<u64, CacheError>>;
}

/// Backend-agnostic invalidation pub/sub contract (PG `LISTEN/NOTIFY`, Redis Pub/Sub, or local).
pub trait InvalidationBus: Send + Sync {
    fn publish(&self, event: InvalidationEvent) -> BoxFuture<'_, Result<(), CacheError>>;
    fn subscribe(&self) -> broadcast::Receiver<InvalidationEvent>;
}

struct Entry {
    value: Vec<u8>,
    expires_at: Instant,
}

struct MemoryState {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
    epochs: HashMap<String, u64>,
}

/// Bounded in-process TTL cache with O(1) namespace epoch invalidation.
pub struct MemoryCache {
    capacity: usize,
    state: Mutex<MemoryState>,
}

impl MemoryCache {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(64),
            state: Mutex::new(MemoryState {
                entries: HashMap::new(),
                order: VecDeque::new(),
                epochs: HashMap::new(),
            }),
        }
    }

    fn evict_expired_and_overflow(state: &mut MemoryState, capacity: usize, now: Instant) {
        if state.entries.len() < capacity {
            return;
        }
        // First pass: drop expired entries.
        state.entries.retain(|_, entry| entry.expires_at > now);
        // Second pass: FIFO trim if still at capacity.
        while state.entries.len() >= capacity {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            state.entries.remove(&oldest);
        }
        if state.order.len() > capacity.saturating_mul(2) {
            state.order.retain(|key| state.entries.contains_key(key));
        }
    }
}

impl Default for MemoryCache {
    fn default() -> Self {
        Self::new(16_384)
    }
}

impl CacheStore for MemoryCache {
    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, CacheError>> {
        Box::pin(async move {
            let now = Instant::now();
            let result = {
                let mut state = self.state.lock();
                match state.entries.get(key) {
                    Some(entry) if entry.expires_at > now => Some(entry.value.clone()),
                    Some(_) => {
                        state.entries.remove(key);
                        None
                    }
                    None => None,
                }
            };
            Ok(result)
        })
    }

    fn set<'a>(&'a self, key: &'a str, value: Vec<u8>, ttl: Duration) -> BoxFuture<'a, Result<(), CacheError>> {
        Box::pin(async move {
            if ttl.is_zero() {
                return Ok(());
            }
            let now = Instant::now();
            let Some(expires_at) = now.checked_add(ttl) else {
                return Ok(());
            };
            {
                let mut state = self.state.lock();
                Self::evict_expired_and_overflow(&mut state, self.capacity, now);
                let is_new = !state.entries.contains_key(key);
                state.entries.insert(key.to_owned(), Entry { value, expires_at });
                if is_new {
                    state.order.push_back(key.to_owned());
                }
            }
            Ok(())
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), CacheError>> {
        Box::pin(async move {
            self.state.lock().entries.remove(key);
            Ok(())
        })
    }

    fn epoch<'a>(&'a self, namespace: &'a str) -> BoxFuture<'a, Result<u64, CacheError>> {
        Box::pin(async move {
            let epoch = self.state.lock().epochs.get(namespace).copied().unwrap_or(0);
            Ok(epoch)
        })
    }

    fn bump_epoch<'a>(&'a self, namespace: &'a str) -> BoxFuture<'a, Result<u64, CacheError>> {
        Box::pin(async move {
            let next = {
                let mut state = self.state.lock();
                let next = state.epochs.get(namespace).copied().unwrap_or(0).saturating_add(1);
                state.epochs.insert(namespace.to_owned(), next);
                next
            };
            Ok(next)
        })
    }
}

/// In-process broadcast bus for single-node deployments and tests.
pub struct LocalInvalidationBus {
    tx: broadcast::Sender<InvalidationEvent>,
}

impl LocalInvalidationBus {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(64));
        Self { tx }
    }
}

impl Default for LocalInvalidationBus {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl InvalidationBus for LocalInvalidationBus {
    fn publish(&self, event: InvalidationEvent) -> BoxFuture<'_, Result<(), CacheError>> {
        Box::pin(async move {
            let _ = self.tx.send(event);
            Ok(())
        })
    }

    fn subscribe(&self) -> broadcast::Receiver<InvalidationEvent> {
        self.tx.subscribe()
    }
}

/// `PostgreSQL` `NOTIFY`-backed invalidation bus (zero external Redis dependency).
///
/// Publishes JSON invalidation payloads via `pg_notify('sv_cache_invalidate', ...)` and also
/// fans out locally so single-node callers see immediate local subscribers.
pub struct PgNotifyBus {
    db: DatabaseConnection,
    local: broadcast::Sender<InvalidationEvent>,
}

impl PgNotifyBus {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        let (local, _) = broadcast::channel(1024);
        Self { db, local }
    }
}

impl InvalidationBus for PgNotifyBus {
    fn publish(&self, event: InvalidationEvent) -> BoxFuture<'_, Result<(), CacheError>> {
        Box::pin(async move {
            let payload = serde_json::to_string(&event).map_err(|e| CacheError::Codec(e.to_string()))?;
            let _ = self.local.send(event);
            self.db
                .execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT pg_notify($1, $2)",
                    [PG_NOTIFY_CHANNEL.into(), payload.into()],
                ))
                .await
                .map_err(|e| CacheError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn subscribe(&self) -> broadcast::Receiver<InvalidationEvent> {
        self.local.subscribe()
    }
}

/// High-level typed cache facade stored on [`crate::app::AppState`].
#[derive(Clone)]
pub struct CacheClient {
    store: Arc<dyn CacheStore>,
    bus: Arc<dyn InvalidationBus>,
}

impl CacheClient {
    #[must_use]
    pub fn new(store: Arc<dyn CacheStore>, bus: Arc<dyn InvalidationBus>) -> Self {
        Self { store, bus }
    }

    /// Default zero-dependency setup: bounded in-process [`MemoryCache`] + local bus.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::new(
            Arc::new(MemoryCache::default()),
            Arc::new(LocalInvalidationBus::default()),
        )
    }

    /// Default production setup: bounded in-process [`MemoryCache`] + `PostgreSQL` `NOTIFY` bus.
    #[must_use]
    pub fn with_pg_notify(db: DatabaseConnection) -> Self {
        Self::new(Arc::new(MemoryCache::default()), Arc::new(PgNotifyBus::new(db)))
    }

    pub async fn get_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let bytes = self.store.get(key).await.ok().flatten()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub async fn set_json<T: Serialize + Sync>(&self, key: &str, value: &T, ttl: Duration) {
        if let Ok(bytes) = serde_json::to_vec(value) {
            let _ = self.store.set(key, bytes, ttl).await;
        }
    }

    pub async fn invalidate_key(&self, key: &str) {
        let _ = self.store.delete(key).await;
        let _ = self
            .bus
            .publish(InvalidationEvent::DeleteKey { key: key.to_owned() })
            .await;
    }

    pub async fn epoch(&self, namespace: &str) -> u64 {
        self.store.epoch(namespace).await.unwrap_or(0)
    }

    pub async fn bump_epoch(&self, namespace: &str) -> u64 {
        let next = self.store.bump_epoch(namespace).await.unwrap_or(0);
        let _ = self
            .bus
            .publish(InvalidationEvent::BumpEpoch {
                namespace: namespace.to_owned(),
            })
            .await;
        next
    }

    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<InvalidationEvent> {
        self.bus.subscribe()
    }
}

impl Default for CacheClient {
    fn default() -> Self {
        Self::in_memory()
    }
}

static GLOBAL_CACHE: OnceLock<CacheClient> = OnceLock::new();
static EXPLICITLY_INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Initializes the process-wide [`CacheClient`] once at server startup (e.g. with
/// [`CacheClient::with_pg_notify`] or a future Redis backend). Subsequent calls are ignored.
pub fn init(client: CacheClient) {
    if GLOBAL_CACHE.set(client).is_ok() {
        EXPLICITLY_INITIALIZED.store(true, Ordering::Release);
    }
}

/// Returns `true` when [`init`] was explicitly called at server startup.
#[must_use]
pub fn is_explicitly_initialized() -> bool {
    EXPLICITLY_INITIALIZED.load(Ordering::Acquire)
}

/// Returns the process-wide [`CacheClient`], lazily falling back to an in-memory instance in tests.
#[must_use]
pub fn global() -> CacheClient {
    GLOBAL_CACHE.get_or_init(CacheClient::in_memory).clone()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_cache_honors_ttl_delete_and_epochs() {
        let cache = CacheClient::in_memory();
        cache
            .set_json(
                "site:shop",
                &serde_json::json!({"slug": "shop"}),
                Duration::from_mins(1),
            )
            .await;
        let hit: Option<serde_json::Value> = cache.get_json("site:shop").await;
        assert_eq!(hit.unwrap()["slug"], "shop");

        cache.invalidate_key("site:shop").await;
        let miss: Option<serde_json::Value> = cache.get_json("site:shop").await;
        assert!(miss.is_none());

        assert_eq!(cache.epoch("form:1").await, 0);
        assert_eq!(cache.bump_epoch("form:1").await, 1);
        assert_eq!(cache.epoch("form:1").await, 1);
    }

    #[tokio::test]
    async fn memory_cache_evicts_when_full() {
        let store = MemoryCache::new(64);
        for i in 0..80 {
            store
                .set(&format!("k:{i}"), vec![1, 2, 3], Duration::from_mins(1))
                .await
                .unwrap();
        }
        // Oldest keys were evicted while newest keys remain present.
        assert!(store.get("k:0").await.unwrap().is_none());
        assert!(store.get("k:79").await.unwrap().is_some());
    }
}
