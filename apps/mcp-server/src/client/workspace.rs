//! Bounded cache of the identity reported by the API for a bot bearer.

use super::ApiCallError;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

pub(super) const IDENTITY_TTL: Duration = Duration::from_secs(30);
pub(super) const IDENTITY_CAPACITY: usize = 1_000;

/// What a caller whose token belongs to no bot is told. The `401` is the status such a token gets
/// from every other workspace-scoped route of a bot-only door.
pub const NOT_A_BOT_TOKEN: &str = "API error 401: this credential belongs to no workspace bot, so the workspace to act in cannot be taken \
     from it; present a workspace bot token";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct BotIdentity {
    pub workspace_id: Uuid,
    pub bot_id: Uuid,
}

type Verdict = Result<BotIdentity, ApiCallError>;
type Slot = watch::Receiver<Option<Verdict>>;

struct Entry {
    identity: Slot,
    started: Instant,
}

pub(super) struct IdentityCache {
    lifetime: Duration,
    capacity: usize,
    entries: Mutex<HashMap<[u8; 32], Entry>>,
}

impl IdentityCache {
    pub fn new(lifetime: Duration, capacity: usize) -> Self {
        Self {
            lifetime,
            capacity: capacity.max(1),
            entries: Mutex::new(HashMap::new()),
        }
    }

    // Only the request that creates a channel gets its sender. If it is cancelled, the
    // channel closes and its waiters can report an outage without starting another lookup.
    async fn slot(&self, key: [u8; 32]) -> (Slot, Option<watch::Sender<Option<Verdict>>>) {
        let mut entries = self.entries.lock().await;
        if let Some(entry) = entries.get(&key)
            && entry.started.elapsed() < self.lifetime
        {
            // An empty channel with no sender belongs to a cancelled request.
            if entry.identity.has_changed().is_ok() || entry.identity.borrow().is_some() {
                return (entry.identity.clone(), None);
            }
        }
        if entries.len() >= self.capacity && !entries.contains_key(&key) {
            entries.retain(|_, entry| entry.started.elapsed() < self.lifetime);
            if entries.len() >= self.capacity
                && let Some(oldest) = entries.iter().min_by_key(|(_, e)| e.started).map(|(key, _)| *key)
            {
                entries.remove(&oldest);
            }
        }
        let (sender, identity) = watch::channel(None);
        entries.insert(
            key,
            Entry {
                identity: identity.clone(),
                started: Instant::now(),
            },
        );
        drop(entries);
        (identity, Some(sender))
    }

    pub async fn verify<F: Future<Output = Verdict>>(&self, key: [u8; 32], lookup: impl Fn() -> F) -> Verdict {
        for _ in 0..2 {
            let (mut slot, sender) = self.slot(key).await;
            if let Some(sender) = sender {
                let verdict = lookup().await;
                if verdict.is_err() {
                    // Waiters retain the channel. A later caller may start a fresh attempt.
                    let mut entries = self.entries.lock().await;
                    if entries
                        .get(&key)
                        .is_some_and(|entry| entry.identity.same_channel(&slot))
                    {
                        entries.remove(&key);
                    }
                }
                sender.send_replace(Some(verdict));
            }
            let identity = loop {
                let current = slot.borrow_and_update().clone();
                if let Some(verdict) = current {
                    break verdict?;
                }
                slot.changed()
                    .await
                    .map_err(|_| ApiCallError::Upstream("Bot identity lookup was interrupted".into()))?;
            };

            // The channel identifies this generation. Check under the same lock as eviction
            // before accepting a success, including one delivered to an existing waiter.
            let entries = self.entries.lock().await;
            if entries
                .get(&key)
                .is_some_and(|entry| entry.identity.same_channel(&slot) && entry.started.elapsed() < self.lifetime)
            {
                return Ok(identity);
            }
        }
        Err(ApiCallError::Upstream(
            "Bot identity changed during verification".into(),
        ))
    }

    pub async fn evict(&self, key: [u8; 32]) {
        self.entries.lock().await.remove(&key);
    }
}

/// Only retain the two identifiers. User profile data and permissions stay out of the cache.
pub(super) fn bot_of_me(me: &Value) -> Result<Option<BotIdentity>, String> {
    let data = me
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| "Malformed response from /api/v1/auth/me: missing identity".to_string())?;
    data.get("bot")
        .filter(|bot| !bot.is_null())
        .map(|bot| {
            BotIdentity::deserialize(bot)
                .map_err(|_| "Malformed response from /api/v1/auth/me: invalid bot_id or workspace_id".to_string())
        })
        .transpose()
}

/// The user an `/api/v1/auth/me` answer names (`data.user.id`): the person behind a user token.
pub(super) fn user_of_me(me: &Value) -> Option<Uuid> {
    me.get("data")?
        .get("user")?
        .get("id")?
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
}

#[cfg(test)]
mod tests {
    use super::{IdentityCache, bot_of_me, user_of_me};
    use serde_json::json;
    use std::time::Duration;

    fn key(raw: &str) -> [u8; 32] {
        crate::client::OutboundCredential::classify(raw)
            .expect("fixture credential")
            .cache_key()
    }

    const WORKSPACE: &str = "3a9f5c42-81de-4e07-b6a1-5c2e90d47f38";

    #[test]
    fn a_bot_answer_names_its_workspace() {
        let me =
            json!({"code":0,"message":"ok","data":{"user":{},"bot":{"bot_id":WORKSPACE,"workspace_id":WORKSPACE}}});
        let bot = bot_of_me(&me).expect("valid identity").expect("bot");
        assert_eq!(bot.workspace_id.to_string(), WORKSPACE);
    }

    #[test]
    fn a_user_answer_names_its_user() {
        let me = json!({"code":0,"data":{"user":{"id":WORKSPACE},"bot":null}});
        assert_eq!(user_of_me(&me).map(|id| id.to_string()).as_deref(), Some(WORKSPACE));
        assert_eq!(user_of_me(&json!({"data":{"user":{"id":"nope"}}})), None);
        assert_eq!(user_of_me(&json!({"data":{}})), None);
    }

    #[test]
    fn a_person_or_a_malformed_answer_names_none() {
        let person = json!({"code":0,"message":"ok","data":{"user":{},"bot":null}});
        assert_eq!(bot_of_me(&person), Ok(None));
        let absent = json!({"code":0,"message":"ok","data":{"user":{}}});
        assert_eq!(bot_of_me(&absent), Ok(None));
        let broken = json!({"code":0,"message":"ok","data":{"bot":{"workspace_id":"nope"}}});
        assert!(bot_of_me(&broken).is_err_and(|error| error.contains("workspace_id")));
    }

    #[tokio::test]
    async fn an_entry_expires_after_the_lifetime() {
        let cache = IdentityCache::new(Duration::from_millis(40), 8);
        let (first, _sender) = cache.slot(key("token-a")).await;
        assert!(first.same_channel(&cache.slot(key("token-a")).await.0));
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!first.same_channel(&cache.slot(key("token-a")).await.0));
    }

    #[tokio::test]
    async fn the_cache_never_grows_past_its_capacity_and_drops_the_oldest() {
        let cache = IdentityCache::new(Duration::from_mins(1), 3);
        for index in 0..5 {
            cache.slot(key(&format!("token-{index}"))).await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let keys: Vec<_> = cache.entries.lock().await.keys().copied().collect();
        assert_eq!(keys.len(), 3);
        for index in 0..5 {
            assert_eq!(keys.contains(&key(&format!("token-{index}"))), index >= 2);
        }
    }

    #[tokio::test]
    async fn concurrent_waiters_share_an_upstream_failure_and_a_later_request_retries() {
        let cache = IdentityCache::new(Duration::from_secs(30), 8);
        let attempts = std::cell::Cell::new(0);
        let release = tokio::sync::Notify::new();
        let lookup = || async {
            attempts.set(attempts.get() + 1);
            release.notified().await;
            Err(super::ApiCallError::Upstream("unavailable".into()))
        };
        let token = key("token-a");
        // Poll both requests into the same attempt before releasing the upstream failure.
        let (first, second, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(biased;
                cache.verify(token, lookup),
                cache.verify(token, lookup),
                async { release.notify_one() },
            )
        })
        .await
        .expect("waiters receive the failed attempt");
        for result in [first, second] {
            assert!(matches!(result, Err(super::ApiCallError::Upstream(message)) if message == "unavailable"));
        }
        assert_eq!(attempts.get(), 1);
        release.notify_one();
        assert!(cache.verify(token, lookup).await.is_err());
        assert_eq!(attempts.get(), 2);
    }

    #[tokio::test]
    async fn a_full_cache_prefers_to_drop_expired_entries() {
        let cache = IdentityCache::new(Duration::from_millis(30), 2);
        cache.slot(key("old-a")).await;
        cache.slot(key("old-b")).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        cache.slot(key("fresh")).await;
        assert_eq!(cache.entries.lock().await.len(), 1);
    }
}
