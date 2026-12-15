//! `GET /api/v1/bot/events/stream`: unified outbound Server-Sent Events stream for headless bots.
//!
//! Reuses `oauth_event_feed`, `NOTIFY sv_oauth_feed`, AES-256-GCM sealed cursors (under a
//! bot-specific key/nonce/AAD domain), and the `sv.event` / `sv.control` SSE frame protocol so
//! bot runners receive offline-resumable push events using standard `svb_*` bot authentication.
//!
//! # Guarantees
//!
//! * **Fail-closed auth.** Only bot tokens (`BotAuthContext`) are accepted; human JWTs and OAuth
//!   delegated tokens get `403 Forbidden`. Credential query parameters (`?token=` / `?access_token=`)
//!   are rejected with `400 Bad Request`.
//! * **Live state & revocation.** The bot's row in `workspace_bots`, its user row in `users`, its
//!   `bot_project_grants` / `project_bot_connections` grants, and its `expires_at` deadline are
//!   re-read on connect, on `sv_bot_token_changed` / `sv_bot_access_changed`, and before every
//!   delivery batch (at least every `live_cache_ttl` = 2 s / `idle_tick` = 3 s). Revocation emits
//!   `sv.control` (`revoked`, `bot_revoked`) and closes; expiry emits `sv.control` (`reauth`,
//!   `token_expired`) and closes.
//! * **Project scoping & secret stripping.** Every row is checked against the bot's live workspace
//!   and project visibility at delivery time. Unscoped rows (`project_id IS NULL`) are delivered
//!   only when `row.user_id == Some(bot_user_id)` and no `?project_id`/`?project_key` filter is
//!   active. Secret field values in `subject` are stripped before serialization.
//! * **Bounded memory & concurrency.** Per-stream bounded channel (`256`, `30 s` lag timeout ->
//!   `sv.control` `lagged` + close); per-bot (`3`) and per-process (`500` or `[oauth]` override)
//!   open-stream limits (`429 Too Many Requests` + `Retry-After: 30`).
//!
//! Nothing here logs a token, a cursor, or an event payload: log fields carry ids, counts, and
//! fixed reason codes only.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use axum::{
    Extension,
    body::{Body, Bytes},
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use parking_lot::Mutex;
use platform::app::AppState;
use platform::config::OAuthConfig;
use platform::timestamp::Timestamp;
use sea_orm::{DatabaseConnection, DbBackend, DbErr, FromQueryResult, Statement};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::events::hints::{ACCESS_CHANNEL, TOKEN_CHANNEL, parse_bot};
use crate::middleware::bot_auth::{
    BotAuthContext, BotPermission, bot_permissions_allow, effective_bot_permissions, presented_bot_hash,
};
use crate::middleware::scoped_bot::Level;
use crate::oauth::stream::FEED_CHANNEL;
use crate::oauth::stream::cursor::{CursorError, CursorKey, Position};
use crate::oauth::stream::envelope::{
    EventKind, FeedRow, ProjectInfo, control, control_frame, event_frame, extract_actor, frozen_subject_v2,
    keep_alive_frame, millis,
};
use crate::response::OperationResponseMeta;
use crate::routes::auth::{extract_bearer_token, extract_cookie_token};

/// Path of the unified bot event stream endpoint.
pub const BOT_STREAM_PATH: &str = "/api/v1/bot/events/stream";
/// Wire envelope spec identifier carried by every `sv.event` frame.
pub const BOT_EVENT_SPEC: &str = "sylvode.bot_event.v1";

/// Default concurrent streams per bot.
pub const DEFAULT_STREAMS_PER_BOT: usize = 3;
/// Default concurrent bot streams per API process when `[oauth]` is not configured.
pub const DEFAULT_MAX_STREAMS_PER_PROCESS: usize = 500;
/// Default backfill maximum age in hours when `[oauth]` is not configured.
pub const DEFAULT_BACKFILL_MAX_AGE_HOURS: u32 = 24;
/// Default backfill maximum event count when `[oauth]` is not configured.
pub const DEFAULT_BACKFILL_MAX_EVENTS: u32 = 1_000;
/// Default feed retention window in days when `[oauth]` is not configured.
pub const DEFAULT_RETENTION_DAYS: u32 = 7;

/// `Retry-After` seconds on `429 Too Many Requests` / `503 Service Unavailable`.
const LIMIT_RETRY_AFTER_SECS: u64 = 30;
/// How long a failing database is tolerated before ending the stream.
const DB_FAILURE_GIVE_UP: Duration = Duration::from_secs(30);
/// Pause after a failed database query to avoid busy loops.
const DB_FAILURE_PAUSE: Duration = Duration::from_millis(500);

// -----------------------------------------------------------------------------------------------
// Configuration, limits and tuning
// -----------------------------------------------------------------------------------------------

/// Backfill and retention settings for bot event streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotStreamConfig {
    pub backfill_max_age_hours: u32,
    pub backfill_max_events: u32,
    pub retention_days: u32,
}

impl Default for BotStreamConfig {
    fn default() -> Self {
        Self {
            backfill_max_age_hours: DEFAULT_BACKFILL_MAX_AGE_HOURS,
            backfill_max_events: DEFAULT_BACKFILL_MAX_EVENTS,
            retention_days: DEFAULT_RETENTION_DAYS,
        }
    }
}

impl BotStreamConfig {
    /// Uses `[oauth]` values when configured, otherwise the bot-stream defaults.
    #[must_use]
    pub const fn from_oauth(oauth: Option<&OAuthConfig>) -> Self {
        match oauth {
            Some(cfg) => Self {
                backfill_max_age_hours: cfg.event_backfill_max_age_hours,
                backfill_max_events: cfg.event_backfill_max_events,
                retention_days: cfg.event_feed_retention_days,
            },
            None => Self {
                backfill_max_age_hours: DEFAULT_BACKFILL_MAX_AGE_HOURS,
                backfill_max_events: DEFAULT_BACKFILL_MAX_EVENTS,
                retention_days: DEFAULT_RETENTION_DAYS,
            },
        }
    }

    /// Effective backfill window in seconds, capped by feed retention.
    #[must_use]
    pub fn window_secs(self) -> i64 {
        let age = i64::from(self.backfill_max_age_hours).saturating_mul(3600);
        let kept = i64::from(self.retention_days).saturating_mul(86_400);
        age.min(kept)
    }
}

/// Concurrent stream limits for bot event streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotStreamLimits {
    pub per_bot: usize,
    pub per_process: usize,
}

impl Default for BotStreamLimits {
    fn default() -> Self {
        Self {
            per_bot: DEFAULT_STREAMS_PER_BOT,
            per_process: DEFAULT_MAX_STREAMS_PER_PROCESS,
        }
    }
}

impl BotStreamLimits {
    /// Uses `[oauth] max_streams_per_process` when configured, else `500`, with `per_bot = 3`.
    #[must_use]
    pub fn from_oauth(oauth: Option<&OAuthConfig>) -> Self {
        let per_process = oauth.map_or(DEFAULT_MAX_STREAMS_PER_PROCESS, |cfg| {
            usize::try_from(cfg.max_streams_per_process).unwrap_or(usize::MAX)
        });
        Self {
            per_bot: DEFAULT_STREAMS_PER_BOT,
            per_process,
        }
    }
}

/// Timing and sizing of a bot event stream.
#[derive(Clone, Copy, Debug)]
pub struct BotStreamTuning {
    /// Whether to run the shared `LISTEN` connection. Off, streams fall back to timers.
    pub listen: bool,
    /// Silence after which a `: keep-alive` comment is sent.
    pub keepalive: Duration,
    /// Longest an idle stream waits before re-checking live bot state and the feed.
    pub idle_tick: Duration,
    /// Oldest live bot state on which an event may be delivered.
    pub live_cache_ttl: Duration,
    /// Frames queued per stream before back-pressure applies.
    pub channel_capacity: usize,
    /// How long a full queue is tolerated before sending `lagged` and closing.
    pub lag_timeout: Duration,
    /// Feed rows read per batch query.
    pub batch: i64,
    /// Raw feed rows scanned during resume planning as a multiple of `backfill_max_events`.
    pub resume_scan_factor: i64,
}

impl Default for BotStreamTuning {
    fn default() -> Self {
        Self {
            listen: true,
            keepalive: Duration::from_secs(20),
            idle_tick: Duration::from_secs(3),
            live_cache_ttl: Duration::from_secs(2),
            channel_capacity: 256,
            lag_timeout: Duration::from_secs(30),
            batch: 200,
            resume_scan_factor: 5,
        }
    }
}

// -----------------------------------------------------------------------------------------------
// Hub, concurrency limits and shutdown
// -----------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Signal {
    /// Token or project access of this bot changed; refresh live state immediately.
    BotChanged(Uuid),
    /// Listener reconnected or broadcast lagged; every stream must refresh live state.
    Everyone,
}

#[derive(Default)]
struct Registry {
    total: usize,
    bots: HashMap<Uuid, usize>,
}

/// Which concurrency limit refused a new bot event stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotLimitExceeded {
    Bot,
    Process,
}

/// One open stream's slot in [`BotStreamHub`]. Released automatically on drop.
pub struct BotPermit {
    hub: Arc<BotStreamHub>,
    bot_id: Uuid,
}

impl Drop for BotPermit {
    fn drop(&mut self) {
        let mut registry = self.hub.registry.lock();
        registry.total = registry.total.saturating_sub(1);
        if let Some(count) = registry.bots.get_mut(&self.bot_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                registry.bots.remove(&self.bot_id);
            }
        }
    }
}

/// Per-process hub shared by all bot event streams: limits, wake-ups, and one `LISTEN` connection.
pub struct BotStreamHub {
    limits: BotStreamLimits,
    tuning: BotStreamTuning,
    registry: Mutex<Registry>,
    signals: broadcast::Sender<Signal>,
    feed: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    listener_started: AtomicBool,
}

static HUBS: Mutex<Vec<Weak<BotStreamHub>>> = Mutex::new(Vec::new());

fn shutdown_registered(registry: &Mutex<Vec<Weak<BotStreamHub>>>) {
    let hubs: Vec<Arc<BotStreamHub>> = {
        let mut registered = registry.lock();
        registered.retain(|hub| hub.strong_count() > 0);
        registered.iter().filter_map(Weak::upgrade).collect()
    };
    for hub in hubs {
        hub.shutdown();
    }
}

/// Ends every open bot event stream in this process during graceful shutdown.
pub fn begin_shutdown() {
    shutdown_registered(&HUBS);
}

impl BotStreamHub {
    #[must_use]
    pub fn new(limits: BotStreamLimits, tuning: BotStreamTuning) -> Arc<Self> {
        let hub = Arc::new(Self {
            limits,
            tuning,
            registry: Mutex::new(Registry::default()),
            signals: broadcast::channel(256).0,
            feed: watch::channel(0).0,
            shutdown: watch::channel(false).0,
            listener_started: AtomicBool::new(false),
        });
        HUBS.lock().push(Arc::downgrade(&hub));
        hub
    }

    /// Acquires a slot for `bot_id`, or reports which concurrency cap was reached.
    ///
    /// # Errors
    /// Returns [`BotLimitExceeded::Process`] or [`BotLimitExceeded::Bot`] when the corresponding
    /// cap is already full.
    pub fn try_acquire(self: &Arc<Self>, bot_id: Uuid) -> Result<BotPermit, BotLimitExceeded> {
        let mut registry = self.registry.lock();
        if registry.total >= self.limits.per_process {
            return Err(BotLimitExceeded::Process);
        }
        if registry.bots.get(&bot_id).copied().unwrap_or(0) >= self.limits.per_bot {
            return Err(BotLimitExceeded::Bot);
        }
        registry.total += 1;
        *registry.bots.entry(bot_id).or_insert(0) += 1;
        drop(registry);
        Ok(BotPermit {
            hub: Arc::clone(self),
            bot_id,
        })
    }

    /// Number of currently open bot event streams in this hub.
    #[must_use]
    pub fn open_streams(&self) -> usize {
        self.registry.lock().total
    }

    /// Ends every open stream in this hub cleanly.
    pub fn shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    fn signal(&self, signal: Signal) {
        let _ = self.signals.send(signal);
    }

    fn wake_feed(&self) {
        self.feed
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    fn ensure_listener(self: &Arc<Self>, db: &DatabaseConnection) {
        if !self.tuning.listen || self.listener_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = Arc::clone(self);
        let db = db.clone();
        tokio::spawn(async move { hub.listen_loop(db).await });
    }

    async fn listen_loop(self: Arc<Self>, db: DatabaseConnection) {
        use sea_orm::sqlx::postgres::PgListener;
        let mut shutdown = self.shutdown.subscribe();
        loop {
            if *shutdown.borrow() {
                return;
            }
            let mut listener = match PgListener::connect_with(db.get_postgres_connection_pool()).await {
                Ok(listener) => listener,
                Err(error) => {
                    tracing::warn!(error = %error, "bot event stream listener connect failed; falling back to polling");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            if let Err(error) = listener.listen_all([FEED_CHANNEL, TOKEN_CHANNEL, ACCESS_CHANNEL]).await {
                tracing::warn!(error = %error, "bot event stream LISTEN failed; falling back to polling");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            // Notifications during disconnection were missed: wake every stream to refresh & poll.
            self.signal(Signal::Everyone);
            self.wake_feed();
            loop {
                tokio::select! {
                    received = listener.recv() => match received {
                        Ok(notification) if notification.channel() == FEED_CHANNEL => {
                            self.wake_feed();
                        }
                        Ok(notification) if matches!(notification.channel(), TOKEN_CHANNEL | ACCESS_CHANNEL) => {
                            match parse_bot(notification.payload()) {
                                Some(bot_id) => self.signal(Signal::BotChanged(bot_id)),
                                None => self.signal(Signal::Everyone),
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::warn!(error = %error, "bot event stream LISTEN dropped; reconnecting");
                            break;
                        }
                    },
                    _ = shutdown.changed() => return,
                }
            }
        }
    }
}

/// Handler extension holding the process-wide config, hub, and derived bot cursor key.
pub struct BotStreamContext {
    config: BotStreamConfig,
    hub: Arc<BotStreamHub>,
    key: OnceLock<Arc<CursorKey>>,
}

impl BotStreamContext {
    /// Builds a context from explicit config, limits, and tuning.
    #[must_use]
    pub fn new(config: BotStreamConfig, limits: BotStreamLimits, tuning: BotStreamTuning) -> Arc<Self> {
        Arc::new(Self {
            config,
            hub: BotStreamHub::new(limits, tuning),
            key: OnceLock::new(),
        })
    }

    /// Builds the production context from runtime configuration (`[oauth]` if present, else defaults).
    #[must_use]
    pub fn from_runtime() -> Arc<Self> {
        let oauth = crate::config::runtime().oauth.as_deref();
        Self::new(
            BotStreamConfig::from_oauth(oauth),
            BotStreamLimits::from_oauth(oauth),
            BotStreamTuning::default(),
        )
    }

    fn cursor_key(&self, secret: &str) -> Option<Arc<CursorKey>> {
        if let Some(key) = self.key.get() {
            return Some(Arc::clone(key));
        }
        let derived = Arc::new(CursorKey::derive_bot(secret)?);
        Some(Arc::clone(self.key.get_or_init(|| derived)))
    }
}

// -----------------------------------------------------------------------------------------------
// Canonical bot event types, classification, and project visibility
// -----------------------------------------------------------------------------------------------

/// Canonical event types emitted on `GET /api/v1/bot/events/stream`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotEventKind {
    TaskAssigned,
    TaskStatusChanged,
    CommentMentioned,
    NotificationCreated,
    ApprovalRequested,
    ApprovalResolved,
    FormRecordSubmitted,
    AlertTriggered,
    AiInputRequired,
}

impl BotEventKind {
    /// All supported canonical bot event types.
    pub const ALL: [Self; 9] = [
        Self::TaskAssigned,
        Self::TaskStatusChanged,
        Self::CommentMentioned,
        Self::NotificationCreated,
        Self::ApprovalRequested,
        Self::ApprovalResolved,
        Self::FormRecordSubmitted,
        Self::AlertTriggered,
        Self::AiInputRequired,
    ];

    /// Wire name emitted in the JSON `"type"` field and accepted in `?types=`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TaskAssigned => "task.assigned",
            Self::TaskStatusChanged => "task.status_changed",
            Self::CommentMentioned => "comment.mentioned",
            Self::NotificationCreated => "notification.created",
            Self::ApprovalRequested => "approval.requested",
            Self::ApprovalResolved => "approval.resolved",
            Self::FormRecordSubmitted => "form.record_submitted",
            Self::AlertTriggered => "alert.triggered",
            Self::AiInputRequired => "ai.input_required",
        }
    }

    /// Parses a canonical bot event type name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    const fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

/// Bitset filter over [`BotEventKind`], parsed from `?types=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotTypeFilter(u16);

impl BotTypeFilter {
    /// Every supported bot event type.
    #[must_use]
    pub fn all() -> Self {
        Self::from_kinds(BotEventKind::ALL)
    }

    #[must_use]
    pub fn from_kinds(kinds: impl IntoIterator<Item = BotEventKind>) -> Self {
        Self(kinds.into_iter().fold(0, |bits, kind| bits | kind.bit()))
    }

    #[must_use]
    pub const fn contains(self, kind: BotEventKind) -> bool {
        self.0 & kind.bit() != 0
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Parses `?types=a,b` into a [`BotTypeFilter`]; rejects empty segments or unknown event names.
///
/// # Errors
/// Returns an error string naming the invalid input when any entry is unknown or empty.
pub fn parse_bot_types(text: &str) -> Result<BotTypeFilter, &'static str> {
    let mut kinds = Vec::new();
    for name in text.split(',') {
        let kind = BotEventKind::from_name(name.trim()).ok_or("types names an unknown event type")?;
        kinds.push(kind);
    }
    Ok(BotTypeFilter::from_kinds(kinds))
}

/// Live project visibility rules for one bot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotProjectAccess {
    /// Workspace-wide bot (`!runner && project_scope == "workspace"`): sees all projects in its
    /// workspace.
    Workspace,
    /// Project-scoped bot (`!runner && project_scope == "projects"`): sees projects whose explicit
    /// grant (or else `default_level`) is at least [`Level::Read`].
    Projects {
        default_level: Level,
        grants: HashMap<Uuid, Level>,
    },
    /// Runner bot (`bot_runners` row exists): sees only projects with an enabled connection.
    Runner { enabled_projects: HashSet<Uuid> },
}

impl BotProjectAccess {
    /// Whether this bot currently holds at least `read` access to `project_id`.
    #[must_use]
    pub fn allows_project(&self, project_id: Uuid) -> bool {
        match self {
            Self::Workspace => true,
            Self::Projects { default_level, grants } => {
                grants.get(&project_id).copied().unwrap_or(*default_level) >= Level::Read
            }
            Self::Runner { enabled_projects } => enabled_projects.contains(&project_id),
        }
    }
}

/// What delivery classification needs to know about a bot at the current instant.
#[derive(Clone, Debug)]
pub struct BotView {
    pub bot_id: Uuid,
    /// The bot's user identity (`users.id == workspace_bots.id`).
    pub bot_user_id: Uuid,
    pub workspace_id: Uuid,
    pub project_access: BotProjectAccess,
    /// Optional `?project_id` / `?project_key` filter validated at connect time.
    pub project_filter: Option<Uuid>,
}

/// Minimal routing metadata needed to classify a feed row for a bot.
#[derive(Clone, Copy, Debug)]
pub struct BotRouting<'a> {
    pub event_type: &'a str,
    pub workspace_id: Uuid,
    pub project_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub agent_id: Option<Uuid>,
    pub notification_type: Option<&'a str>,
}

/// Pure delivery candidacy before the database verifies that a project still exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotCandidacy {
    Refused,
    /// Row has `project_id = None` and belongs directly to this bot (`user_id == Some(bot_user_id)`).
    Unscoped {
        bot_kind: BotEventKind,
        feed_kind: EventKind,
    },
    /// Row belongs to `project_id` and passed bot access rules; DB must confirm the project exists.
    Project {
        project_id: Uuid,
        bot_kind: BotEventKind,
        feed_kind: EventKind,
    },
}

/// Extracts `(agent_id, notification_type)` from a feed row's `subject`.
#[must_use]
pub fn routing_from_row(row: &FeedRow) -> BotRouting<'_> {
    let agent_id = row
        .subject
        .get("agent")
        .and_then(|agent| agent.get("id"))
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok());
    let notification_type = row.subject.get("notification_type").and_then(Value::as_str);
    BotRouting {
        event_type: &row.event_type,
        workspace_id: row.workspace_id,
        project_id: row.project_id,
        user_id: row.user_id,
        agent_id,
        notification_type,
    }
}

/// Maps a feed row's routing metadata to its canonical `(BotEventKind, EventKind)` if the bot is
/// an eligible recipient of the event type, ignoring project visibility.
#[must_use]
pub fn classify_event(bot: &BotView, routing: BotRouting<'_>) -> Option<(BotEventKind, EventKind)> {
    if routing.workspace_id != bot.workspace_id {
        return None;
    }
    match routing.event_type {
        "task.created" => {
            if routing.agent_id == Some(bot.bot_user_id) {
                Some((BotEventKind::TaskAssigned, EventKind::TaskCreated))
            } else {
                None
            }
        }
        "task.status_changed" => {
            if routing.agent_id == Some(bot.bot_user_id) {
                Some((BotEventKind::TaskStatusChanged, EventKind::TaskStatusChanged))
            } else {
                None
            }
        }
        "notification.created" => {
            if routing.user_id != Some(bot.bot_user_id) {
                return None;
            }
            let bot_kind = match routing.notification_type {
                Some("mentioned") => BotEventKind::CommentMentioned,
                Some("approval_requested") => BotEventKind::ApprovalRequested,
                _ => BotEventKind::NotificationCreated,
            };
            Some((bot_kind, EventKind::NotificationCreated))
        }
        "approval.requested" => targeted_user_allowed(routing.user_id, bot.bot_user_id)
            .then_some((BotEventKind::ApprovalRequested, EventKind::ApprovalRequested)),
        "approval.resolved" => targeted_user_allowed(routing.user_id, bot.bot_user_id)
            .then_some((BotEventKind::ApprovalResolved, EventKind::ApprovalResolved)),
        "form.record_submitted" => targeted_user_allowed(routing.user_id, bot.bot_user_id)
            .then_some((BotEventKind::FormRecordSubmitted, EventKind::FormRecordSubmitted)),
        "alert.triggered" => targeted_user_allowed(routing.user_id, bot.bot_user_id)
            .then_some((BotEventKind::AlertTriggered, EventKind::AlertTriggered)),
        "ai.input_required" => targeted_user_allowed(routing.user_id, bot.bot_user_id)
            .then_some((BotEventKind::AiInputRequired, EventKind::AiInputRequired)),
        _ => None,
    }
}

const fn targeted_user_allowed(row_user_id: Option<Uuid>, bot_user_id: Uuid) -> bool {
    match row_user_id {
        None => true,
        Some(target) => target.as_u128() == bot_user_id.as_u128(),
    }
}

/// Pure delivery decision combining event classification, type filter, optional `?project_id`
/// filter, project visibility, and unscoped principal isolation.
#[must_use]
pub fn bot_candidacy(bot: &BotView, types: BotTypeFilter, routing: BotRouting<'_>) -> BotCandidacy {
    let Some((bot_kind, feed_kind)) = classify_event(bot, routing) else {
        return BotCandidacy::Refused;
    };
    if !types.contains(bot_kind) {
        return BotCandidacy::Refused;
    }
    if let Some(filter_pid) = bot.project_filter
        && routing.project_id != Some(filter_pid)
    {
        return BotCandidacy::Refused;
    }
    match routing.project_id {
        Some(project_id) if bot.project_access.allows_project(project_id) => BotCandidacy::Project {
            project_id,
            bot_kind,
            feed_kind,
        },
        None if routing.user_id == Some(bot.bot_user_id) => BotCandidacy::Unscoped { bot_kind, feed_kind },
        Some(_) | None => BotCandidacy::Refused,
    }
}

/// Builds the `sylvode.bot_event.v1` JSON payload for one `sv.event` frame, stripping all secret
/// fields from `subject` before serialization.
#[must_use]
pub fn bot_event_json<S: std::hash::BuildHasher>(
    id: &str,
    bot_id: Uuid,
    bot_kind: BotEventKind,
    feed_kind: EventKind,
    row: &FeedRow,
    projects: &HashMap<Uuid, ProjectInfo, S>,
) -> Value {
    let subject = frozen_subject_v2(feed_kind, &row.subject);
    let actor = extract_actor(&row.subject);
    let project = row
        .project_id
        .and_then(|pid| projects.get(&pid).map(|info| (pid, info)))
        .map_or(
            Value::Null,
            |(pid, info)| json!({"id": pid, "key": info.key, "name": info.name}),
        );
    let mut envelope = Map::new();
    envelope.insert("spec".to_owned(), json!(BOT_EVENT_SPEC));
    envelope.insert("id".to_owned(), json!(id));
    envelope.insert("type".to_owned(), json!(bot_kind.as_str()));
    envelope.insert("occurred_at".to_owned(), json!(millis(row.occurred_at)));
    envelope.insert("workspace_id".to_owned(), json!(row.workspace_id));
    envelope.insert("bot_id".to_owned(), json!(bot_id));
    envelope.insert("project".to_owned(), project);
    if !actor.is_null() {
        envelope.insert("actor".to_owned(), actor);
    }
    envelope.insert("subject".to_owned(), subject);
    Value::Object(envelope)
}

// -----------------------------------------------------------------------------------------------
// Live bot state & DB queries
// -----------------------------------------------------------------------------------------------

/// Why a bot event stream ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotEndReason {
    Revoked(&'static str),
    Reauth(&'static str),
    Lagged,
    ClientGone,
    Shutdown,
    Internal,
}

impl BotEndReason {
    const fn code(self) -> &'static str {
        match self {
            Self::Revoked(reason) | Self::Reauth(reason) => reason,
            Self::Lagged => "lagged",
            Self::ClientGone => "client_closed",
            Self::Shutdown => "shutdown",
            Self::Internal => "internal",
        }
    }
}

enum LiveBotFailure {
    End(BotEndReason),
    Db(DbErr),
}

struct LiveBotState {
    project_access: BotProjectAccess,
    token_remaining: Option<Duration>,
}

#[derive(Debug, FromQueryResult)]
struct LiveBotRow {
    workspace_id: Uuid,
    token_hash: String,
    is_active: bool,
    user_active: bool,
    permissions: Value,
    project_scope: String,
    default_project_level: String,
    runner: bool,
    remaining_ms: Option<i64>,
}

const LIVE_BOT_SQL: &str = "\
SELECT b.workspace_id, b.token_hash::text AS token_hash, b.is_active, \
       COALESCE(u.is_active, true) AS user_active, b.permissions, \
       b.project_scope, b.default_project_level, \
       EXISTS (SELECT 1 FROM bot_runners r WHERE r.bot_id = b.id) AS runner, \
       CASE WHEN b.expires_at IS NULL THEN NULL \
            ELSE (EXTRACT(EPOCH FROM (b.expires_at - clock_timestamp())) * 1000)::bigint END AS remaining_ms \
FROM workspace_bots b \
LEFT JOIN users u ON u.id = b.id \
WHERE b.id = $1";

#[derive(Debug, FromQueryResult)]
struct GrantRow {
    project_id: Uuid,
    level: String,
}

#[derive(Debug, FromQueryResult)]
struct ProjectIdRow {
    project_id: Uuid,
}

/// Evaluates whether a loaded bot row is still active, matches the presented token hash, holds
/// `read` permission, and has not expired.
fn evaluate_live_row(
    row: Option<&LiveBotRow>,
    expected_workspace_id: Uuid,
    expected_token_hash: &str,
) -> Result<Option<Duration>, BotEndReason> {
    let Some(row) = row else {
        return Err(BotEndReason::Revoked("bot_revoked"));
    };
    if row.workspace_id != expected_workspace_id
        || row.token_hash != expected_token_hash
        || !row.is_active
        || !row.user_active
    {
        return Err(BotEndReason::Revoked("bot_revoked"));
    }
    let permissions = effective_bot_permissions(
        &row.permissions,
        row.runner,
        &row.project_scope,
        &row.default_project_level,
    );
    if !bot_permissions_allow(&permissions, BotPermission::Read) {
        return Err(BotEndReason::Revoked("bot_revoked"));
    }
    match row.remaining_ms {
        Some(ms) if ms <= 0 => Err(BotEndReason::Reauth("token_expired")),
        Some(ms) => Ok(Some(Duration::from_millis(ms.unsigned_abs()))),
        None => Ok(None),
    }
}

async fn load_live_bot(
    db: &DatabaseConnection,
    bot_id: Uuid,
    workspace_id: Uuid,
    token_hash: &str,
) -> Result<LiveBotState, LiveBotFailure> {
    let row = LiveBotRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        LIVE_BOT_SQL,
        vec![bot_id.into()],
    ))
    .one(db)
    .await
    .map_err(LiveBotFailure::Db)?;

    let token_remaining = evaluate_live_row(row.as_ref(), workspace_id, token_hash).map_err(LiveBotFailure::End)?;
    let Some(row) = row else {
        return Err(LiveBotFailure::End(BotEndReason::Revoked("bot_revoked")));
    };

    let project_access = if row.runner {
        let rows = ProjectIdRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT project_id FROM project_bot_connections WHERE bot_id = $1 AND enabled = true",
            vec![bot_id.into()],
        ))
        .all(db)
        .await
        .map_err(LiveBotFailure::Db)?;
        BotProjectAccess::Runner {
            enabled_projects: rows.into_iter().map(|r| r.project_id).collect(),
        }
    } else if row.project_scope == "projects" {
        let rows = GrantRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT project_id, level FROM bot_project_grants WHERE bot_id = $1",
            vec![bot_id.into()],
        ))
        .all(db)
        .await
        .map_err(LiveBotFailure::Db)?;
        let grants = rows
            .into_iter()
            .map(|r| (r.project_id, Level::parse(&r.level)))
            .collect();
        BotProjectAccess::Projects {
            default_level: Level::parse(&row.default_project_level),
            grants,
        }
    } else {
        BotProjectAccess::Workspace
    };

    Ok(LiveBotState {
        project_access,
        token_remaining,
    })
}

#[derive(Debug, FromQueryResult)]
struct ProjectLookupRow {
    id: Uuid,
    key: String,
    name: String,
}

/// Resolves which of `project_ids` currently exist in `workspace_id` and are readable by `access`.
async fn visible_projects(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    access: &BotProjectAccess,
    project_ids: &[Uuid],
) -> Result<HashMap<Uuid, ProjectInfo>, DbErr> {
    let allowed: Vec<Uuid> = project_ids
        .iter()
        .copied()
        .filter(|pid| access.allows_project(*pid))
        .collect();
    if allowed.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = ProjectLookupRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, key, name FROM projects WHERE workspace_id = $1 AND id = ANY($2)",
        vec![workspace_id.into(), allowed.into()],
    ))
    .all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                ProjectInfo {
                    key: row.key,
                    name: row.name,
                },
            )
        })
        .collect())
}

#[derive(Debug, FromQueryResult)]
struct FeedRecord {
    seq: i64,
    event_type: String,
    workspace_id: Uuid,
    project_id: Option<Uuid>,
    user_id: Option<Uuid>,
    subject: Value,
    occurred_at: Timestamp,
    created_at: Timestamp,
}

impl From<FeedRecord> for FeedRow {
    fn from(record: FeedRecord) -> Self {
        Self {
            seq: record.seq,
            event_type: record.event_type,
            workspace_id: record.workspace_id,
            project_id: record.project_id,
            user_id: record.user_id,
            subject: record.subject,
            occurred_at: record.occurred_at,
            created_at: record.created_at,
        }
    }
}

async fn fetch_rows(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    after: i64,
    limit: i64,
) -> Result<Vec<FeedRow>, DbErr> {
    Ok(FeedRecord::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT seq, event_type, workspace_id, project_id, user_id, subject, occurred_at, created_at \
         FROM oauth_event_feed WHERE workspace_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
        vec![workspace_id.into(), after.into(), limit.into()],
    ))
    .all(db)
    .await?
    .into_iter()
    .map(FeedRow::from)
    .collect())
}

#[derive(Debug, FromQueryResult)]
struct HeadRow {
    head: i64,
}

async fn feed_head(db: &DatabaseConnection) -> Result<i64, DbErr> {
    Ok(HeadRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COALESCE(MAX(seq), 0)::bigint AS head FROM oauth_event_feed",
        vec![],
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.head))
}

#[derive(Debug, FromQueryResult)]
struct PlanRoutingRow {
    event_type: String,
    workspace_id: Uuid,
    project_id: Option<Uuid>,
    user_id: Option<Uuid>,
    agent_id: Option<String>,
    notification_type: Option<String>,
}

/// Why a resume cursor requires the client to resynchronize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotResyncReason {
    CursorExpired,
    CursorAhead,
    BackfillLimitExceeded,
}

impl BotResyncReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CursorExpired => "cursor_expired",
            Self::CursorAhead => "cursor_ahead",
            Self::BackfillLimitExceeded => "backfill_limit_exceeded",
        }
    }
}

struct StartPlan {
    after: Position,
    resync: Option<BotResyncReason>,
}

async fn plan_start(
    db: &DatabaseConnection,
    ctx: &BotStreamContext,
    bot: &BotView,
    types: BotTypeFilter,
    presented: Option<Position>,
    now: i64,
) -> Result<StartPlan, DbErr> {
    let head = feed_head(db).await?;
    let at_head = Position { seq: head, at: now };
    let Some(position) = presented else {
        return Ok(StartPlan {
            after: at_head,
            resync: None,
        });
    };
    let resync = |reason| StartPlan {
        after: at_head,
        resync: Some(reason),
    };
    if position.at < now.saturating_sub(ctx.config.window_secs()) {
        return Ok(resync(BotResyncReason::CursorExpired));
    }
    if position.seq > head {
        return Ok(resync(BotResyncReason::CursorAhead));
    }
    let max_events = i64::from(ctx.config.backfill_max_events);
    let cap = max_events
        .saturating_mul(ctx.hub.tuning.resume_scan_factor)
        .saturating_add(1);
    let rows = PlanRoutingRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT event_type, workspace_id, project_id, user_id, \
                subject->'agent'->>'id' AS agent_id, \
                subject->>'notification_type' AS notification_type \
         FROM oauth_event_feed \
         WHERE workspace_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
        vec![bot.workspace_id.into(), position.seq.into(), cap.into()],
    ))
    .all(db)
    .await?;
    if i64::try_from(rows.len()).unwrap_or(i64::MAX) >= cap {
        return Ok(resync(BotResyncReason::BackfillLimitExceeded));
    }
    let candidacies: Vec<BotCandidacy> = rows
        .iter()
        .map(|row| {
            let routing = BotRouting {
                event_type: &row.event_type,
                workspace_id: row.workspace_id,
                project_id: row.project_id,
                user_id: row.user_id,
                agent_id: row.agent_id.as_deref().and_then(|id| Uuid::parse_str(id).ok()),
                notification_type: row.notification_type.as_deref(),
            };
            bot_candidacy(bot, types, routing)
        })
        .collect();
    let wanted = distinct_projects(&candidacies);
    let visible = visible_projects(db, bot.workspace_id, &bot.project_access, &wanted).await?;
    let matching = candidacies
        .iter()
        .filter(|candidacy| is_deliverable(**candidacy, &visible))
        .count();
    if i64::try_from(matching).unwrap_or(i64::MAX) > max_events {
        return Ok(resync(BotResyncReason::BackfillLimitExceeded));
    }
    Ok(StartPlan {
        after: position,
        resync: None,
    })
}

fn distinct_projects(candidacies: &[BotCandidacy]) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    candidacies
        .iter()
        .filter_map(|candidacy| match candidacy {
            BotCandidacy::Project { project_id, .. } if seen.insert(*project_id) => Some(*project_id),
            _ => None,
        })
        .collect()
}

fn is_deliverable(candidacy: BotCandidacy, visible: &HashMap<Uuid, ProjectInfo>) -> bool {
    match candidacy {
        BotCandidacy::Refused => false,
        BotCandidacy::Unscoped { .. } => true,
        BotCandidacy::Project { project_id, .. } => visible.contains_key(&project_id),
    }
}

// -----------------------------------------------------------------------------------------------
// One live bot stream connection
// -----------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    More,
    Idle,
}

struct BotConnection {
    db: DatabaseConnection,
    ctx: Arc<BotStreamContext>,
    key: Arc<CursorKey>,
    token_hash: String,
    bot: BotView,
    types: BotTypeFilter,
    position: Position,
    live_at: Instant,
    token_deadline: Option<Instant>,
    force_refresh: bool,
    tx: mpsc::Sender<Bytes>,
    close: watch::Sender<Option<Bytes>>,
    feed_rx: watch::Receiver<u64>,
    signal_rx: broadcast::Receiver<Signal>,
    shutdown_rx: watch::Receiver<bool>,
    last_write: Instant,
    sent: u64,
    failing_since: Option<Instant>,
}

impl BotConnection {
    fn tuning(&self) -> BotStreamTuning {
        self.ctx.hub.tuning
    }

    fn cursor_text(&self) -> Option<String> {
        self.key.encode(self.bot.bot_id, self.position)
    }

    fn apply(&mut self, live: LiveBotState) {
        self.bot.project_access = live.project_access;
        self.live_at = Instant::now();
        self.token_deadline = live.token_remaining.map(|remaining| self.live_at + remaining);
        self.force_refresh = false;
    }

    fn note_signal(&mut self, received: &Result<Signal, broadcast::error::RecvError>) {
        match received {
            Ok(Signal::BotChanged(id)) => {
                if *id == self.bot.bot_id {
                    self.force_refresh = true;
                }
            }
            Ok(Signal::Everyone) | Err(broadcast::error::RecvError::Lagged(_)) => self.force_refresh = true,
            Err(broadcast::error::RecvError::Closed) => {}
        }
    }

    fn drain_signals(&mut self) {
        loop {
            match self.signal_rx.try_recv() {
                Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => return,
                Ok(signal) => self.note_signal(&Ok(signal)),
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                    self.note_signal(&Err(broadcast::error::RecvError::Lagged(skipped)));
                }
            }
        }
    }

    fn token_expired(&self) -> bool {
        self.token_deadline.is_some_and(|deadline| Instant::now() >= deadline)
    }

    async fn db_failed(&mut self, error: &DbErr) -> Result<(), BotEndReason> {
        let since = *self.failing_since.get_or_insert_with(Instant::now);
        tracing::warn!(bot_id = %self.bot.bot_id, error = %error, "bot event stream query failed");
        if since.elapsed() >= DB_FAILURE_GIVE_UP {
            return Err(BotEndReason::Internal);
        }
        tokio::time::sleep(DB_FAILURE_PAUSE).await;
        Ok(())
    }

    const fn db_ok(&mut self) {
        self.failing_since = None;
    }

    async fn refresh(&mut self) -> Result<(), BotEndReason> {
        match load_live_bot(&self.db, self.bot.bot_id, self.bot.workspace_id, &self.token_hash).await {
            Ok(live) => {
                self.apply(live);
                self.db_ok();
                Ok(())
            }
            Err(LiveBotFailure::End(end)) => Err(end),
            Err(LiveBotFailure::Db(error)) => self.db_failed(&error).await,
        }
    }

    async fn send_frame(&mut self, frame: Bytes) -> Result<(), BotEndReason> {
        let deadline = tokio::time::sleep(self.tuning().lag_timeout);
        tokio::pin!(deadline);
        let tx = self.tx.clone();
        loop {
            tokio::select! {
                reserved = tx.reserve() => {
                    return match reserved {
                        Ok(slot) => {
                            slot.send(frame);
                            self.last_write = Instant::now();
                            Ok(())
                        }
                        Err(_) => Err(BotEndReason::ClientGone),
                    };
                }
                () = &mut deadline => return Err(BotEndReason::Lagged),
                signal = self.signal_rx.recv() => {
                    self.note_signal(&signal);
                    if self.force_refresh {
                        self.refresh().await?;
                    }
                }
                _ = self.shutdown_rx.changed() => return Err(BotEndReason::Shutdown),
            }
        }
    }

    async fn deliver_batch(&mut self) -> Result<Progress, BotEndReason> {
        let tuning = self.tuning();
        if self.live_at.elapsed() >= tuning.live_cache_ttl {
            return Ok(Progress::Idle);
        }
        let rows = match fetch_rows(&self.db, self.bot.workspace_id, self.position.seq, tuning.batch).await {
            Ok(rows) => rows,
            Err(error) => {
                self.db_failed(&error).await?;
                return Ok(Progress::Idle);
            }
        };
        if rows.is_empty() {
            self.db_ok();
            return Ok(Progress::Idle);
        }
        let full = i64::try_from(rows.len()).unwrap_or(i64::MAX) >= tuning.batch;
        let candidacies: Vec<BotCandidacy> = rows
            .iter()
            .map(|row| bot_candidacy(&self.bot, self.types, routing_from_row(row)))
            .collect();
        let wanted = distinct_projects(&candidacies);
        let visible = match visible_projects(&self.db, self.bot.workspace_id, &self.bot.project_access, &wanted).await {
            Ok(visible) => visible,
            Err(error) => {
                self.db_failed(&error).await?;
                return Ok(Progress::Idle);
            }
        };
        self.db_ok();
        for (row, candidacy) in rows.into_iter().zip(candidacies) {
            self.drain_signals();
            if self.force_refresh || self.live_at.elapsed() >= tuning.live_cache_ttl || self.token_expired() {
                return Ok(Progress::More);
            }
            if let Some((bot_kind, feed_kind)) = deliverable_kinds(candidacy, &visible) {
                let position = Position {
                    seq: row.seq,
                    at: row.created_at.unix_timestamp(),
                };
                let id = self
                    .key
                    .encode(self.bot.bot_id, position)
                    .ok_or(BotEndReason::Internal)?;
                let payload = bot_event_json(&id, self.bot.bot_id, bot_kind, feed_kind, &row, &visible);
                self.send_frame(event_frame(&id, &payload)).await?;
                self.sent += 1;
            }
            self.position = Position {
                seq: row.seq,
                at: row.created_at.unix_timestamp(),
            };
        }
        Ok(if full { Progress::More } else { Progress::Idle })
    }

    async fn wait(&mut self) -> Result<(), BotEndReason> {
        let tuning = self.tuning();
        let until_keepalive = tuning.keepalive.saturating_sub(self.last_write.elapsed());
        let mut wait = tuning.idle_tick.min(until_keepalive);
        if let Some(deadline) = self.token_deadline {
            wait = wait.min(deadline.saturating_duration_since(Instant::now()));
        }
        let wait = wait.max(Duration::from_millis(1));
        let tx = self.tx.clone();
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            changed = self.feed_rx.changed() => {
                if changed.is_err() {
                    return Err(BotEndReason::Internal);
                }
            }
            signal = self.signal_rx.recv() => self.note_signal(&signal),
            _ = self.shutdown_rx.changed() => return Err(BotEndReason::Shutdown),
            () = tx.closed() => return Err(BotEndReason::ClientGone),
        }
        if self.last_write.elapsed() >= tuning.keepalive {
            self.send_frame(keep_alive_frame()).await?;
        }
        Ok(())
    }

    async fn run(&mut self) -> BotEndReason {
        loop {
            if *self.shutdown_rx.borrow() {
                return BotEndReason::Shutdown;
            }
            if self.token_expired() {
                return BotEndReason::Reauth("token_expired");
            }
            self.drain_signals();
            if (self.force_refresh || self.live_at.elapsed() >= self.tuning().live_cache_ttl)
                && let Err(end) = self.refresh().await
            {
                return end;
            }
            match self.deliver_batch().await {
                Err(end) => return end,
                Ok(Progress::More) => continue,
                Ok(Progress::Idle) => {}
            }
            if let Err(end) = self.wait().await {
                return end;
            }
        }
    }

    fn finish(&self, reason: BotEndReason) {
        let last = match reason {
            BotEndReason::Revoked(code) => Some(control_frame(&control::revoked(code))),
            BotEndReason::Reauth(code) => Some(control_frame(&control::reauth(code))),
            BotEndReason::Lagged => self
                .cursor_text()
                .map(|cursor| control_frame(&control::lagged(&cursor))),
            BotEndReason::ClientGone | BotEndReason::Shutdown | BotEndReason::Internal => None,
        };
        self.close.send_replace(last);
        tracing::info!(
            bot_id = %self.bot.bot_id,
            workspace_id = %self.bot.workspace_id,
            reason = reason.code(),
            events_sent = self.sent,
            "bot event stream closed"
        );
    }
}

fn deliverable_kinds(
    candidacy: BotCandidacy,
    visible: &HashMap<Uuid, ProjectInfo>,
) -> Option<(BotEventKind, EventKind)> {
    match candidacy {
        BotCandidacy::Unscoped { bot_kind, feed_kind } => Some((bot_kind, feed_kind)),
        BotCandidacy::Project {
            project_id,
            bot_kind,
            feed_kind,
        } if visible.contains_key(&project_id) => Some((bot_kind, feed_kind)),
        BotCandidacy::Refused | BotCandidacy::Project { .. } => None,
    }
}

/// Response body: delivers queued frames in order, then any closing control frame, holding the
/// concurrency [`BotPermit`] for the lifetime of the stream.
fn stream_body(rx: mpsc::Receiver<Bytes>, close: watch::Receiver<Option<Bytes>>, permit: BotPermit) -> Body {
    struct State {
        rx: mpsc::Receiver<Bytes>,
        close: watch::Receiver<Option<Bytes>>,
        done: bool,
        _permit: BotPermit,
    }
    let state = State {
        rx,
        close,
        done: false,
        _permit: permit,
    };
    Body::from_stream(futures_util::stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        tokio::select! {
            biased;
            _ = state.close.changed() => {
                state.done = true;
                let last = state.close.borrow().clone();
                last.map(|frame| (Ok::<Bytes, Infallible>(frame), state))
            }
            frame = state.rx.recv() => frame.map(|frame| (Ok(frame), state)),
        }
    }))
}

/// Single-frame SSE response body used when emitting `sv.control` `resync_required` and closing.
fn single_frame_body(frame: Bytes, permit: BotPermit) -> Body {
    struct State {
        frame: Option<Bytes>,
        _permit: BotPermit,
    }
    let state = State {
        frame: Some(frame),
        _permit: permit,
    };
    Body::from_stream(futures_util::stream::unfold(state, |mut state| async move {
        state.frame.take().map(|frame| (Ok::<Bytes, Infallible>(frame), state))
    }))
}

// -----------------------------------------------------------------------------------------------
// Request parsing, HTTP errors, and Axum handler
// -----------------------------------------------------------------------------------------------

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'%' => {
                let pair = text.get(at + 1..at + 3)?;
                out.push(u8::from_str_radix(pair, 16).ok()?);
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            other => {
                out.push(other);
                at += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Returns `true` when the raw query string carries `?access_token=` or `?token=`.
#[must_use]
pub fn query_carries_credential(query: &str) -> bool {
    if crate::oauth::validate::query_carries_access_token(query) {
        return true;
    }
    query.split('&').any(|pair| {
        let key = pair.split_once('=').map_or(pair, |(key, _)| key);
        percent_decode(key).is_some_and(|decoded| {
            decoded.eq_ignore_ascii_case("access_token") || decoded.eq_ignore_ascii_case("token")
        })
    })
}

fn presented_cursor<'a>(headers: &'a HeaderMap, query: &'a HashMap<String, String>) -> Option<&'a str> {
    headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            query
                .get("cursor")
                .map(String::as_str)
                .filter(|value| !value.is_empty())
        })
}

fn presented_bot_token_hash(headers: &HeaderMap) -> Option<String> {
    presented_bot_hash().or_else(|| {
        extract_bearer_token(headers)
            .or_else(|| extract_cookie_token(headers, "access_token"))
            .and_then(|token| sv_credential::BotToken::classify(&token).ok().flatten())
            .map(|token| token.lookup_hash_hex())
    })
}

// Boxed directly because every caller places this in `Result<_, Box<Response>>` (`clippy::result_large_err`).
#[allow(clippy::unnecessary_box_returns)]
fn json_error(
    status: StatusCode,
    error: &'static str,
    message: &str,
    summary: &'static str,
    retry_after: Option<u64>,
) -> Box<Response> {
    let code = i32::from(status.as_u16());
    let body = json!({
        "code": code,
        "error": error,
        "message": message,
    });
    let mut response = (status, axum::Json(body)).into_response();
    if status == StatusCode::UNAUTHORIZED {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    if let Some(secs) = retry_after
        && let Ok(value) = HeaderValue::from_str(&secs.to_string())
    {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response.extensions_mut().insert(OperationResponseMeta {
        business_code: code,
        error_summary: Some(summary),
    });
    Box::new(response)
}

fn sse_response(body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache, no-store"));
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    response
}

#[derive(Debug, FromQueryResult)]
struct IdRow {
    id: Uuid,
}

async fn resolve_project_filter(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    access: &BotProjectAccess,
    requested_id: Option<Uuid>,
    requested_key: Option<&str>,
) -> Result<Option<Uuid>, Box<Response>> {
    if requested_id.is_none() && requested_key.is_none() {
        return Ok(None);
    }
    let mut resolved = if let Some(key) = requested_key {
        let row = IdRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM projects WHERE workspace_id = $1 AND UPPER(key) = UPPER($2)",
            vec![workspace_id.into(), key.to_owned().into()],
        ))
        .one(db)
        .await
        .map_err(|error| {
            tracing::error!(error = %error, "bot event stream project_key lookup failed");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "internal server error",
                "internal server error",
                None,
            )
        })?;
        let Some(row) = row else {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "bot is not authorized for the requested project",
                "forbidden",
                None,
            ));
        };
        Some(row.id)
    } else {
        None
    };
    if let Some(pid) = requested_id {
        if let Some(by_key) = resolved
            && by_key != pid
        {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "bot is not authorized for the requested project",
                "forbidden",
                None,
            ));
        }
        let exists = IdRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM projects WHERE id = $1 AND workspace_id = $2",
            vec![pid.into(), workspace_id.into()],
        ))
        .one(db)
        .await
        .map_err(|error| {
            tracing::error!(error = %error, "bot event stream project_id lookup failed");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "internal server error",
                "internal server error",
                None,
            )
        })?;
        if exists.is_none() {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "bot is not authorized for the requested project",
                "forbidden",
                None,
            ));
        }
        resolved = Some(pid);
    }
    let Some(project_id) = resolved else {
        return Ok(None);
    };
    if !access.allows_project(project_id) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "bot is not authorized for the requested project",
            "forbidden",
            None,
        ));
    }
    Ok(Some(project_id))
}

/// `GET /api/v1/bot/events/stream`: unified bot event stream handler.
pub async fn events_stream(
    State(state): State<AppState>,
    Extension(ctx): Extension<Arc<BotStreamContext>>,
    request: Request,
) -> Response {
    match open(&state, &ctx, request).await {
        Ok(response) => response,
        Err(response) => *response,
    }
}

async fn open(state: &AppState, ctx: &Arc<BotStreamContext>, request: Request) -> Result<Response, Box<Response>> {
    let (parts, _body) = request.into_parts();

    if query_carries_credential(parts.uri.query().unwrap_or("")) {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "access tokens are accepted only in the Authorization header",
            "bad request",
            None,
        ));
    }

    if crate::oauth::delegated::current().is_some() {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "bot token required",
            "forbidden",
            None,
        ));
    }
    let Some(bot) = parts.extensions.get::<BotAuthContext>().cloned() else {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "bot token required",
            "forbidden",
            None,
        ));
    };
    let Some(token_hash) = presented_bot_token_hash(&parts.headers) else {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "bot token required",
            "forbidden",
            None,
        ));
    };

    if *ctx.hub.shutdown.borrow() {
        return Err(json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_draining",
            "the server is shutting down",
            "server draining",
            Some(LIMIT_RETRY_AFTER_SECS),
        ));
    }

    let query = Query::<HashMap<String, String>>::try_from_uri(&parts.uri)
        .map_err(|_| {
            json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "the query string is not valid",
                "bad request",
                None,
            )
        })?
        .0;

    let types = match query.get("types") {
        Some(raw) => parse_bot_types(raw)
            .map_err(|msg| json_error(StatusCode::BAD_REQUEST, "invalid_request", msg, "bad request", None))?,
        None => BotTypeFilter::all(),
    };

    let requested_project_id = match query.get("project_id") {
        Some(raw) => Some(Uuid::parse_str(raw.trim()).map_err(|_| {
            json_error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "invalid project_id",
                "bad request",
                None,
            )
        })?),
        None => None,
    };
    let requested_project_key = match query.get("project_key") {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "invalid project_key",
                    "bad request",
                    None,
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };

    let key = ctx.cursor_key(state.cfg.jwt_secret.expose()).ok_or_else(|| {
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "internal server error",
            "internal server error",
            None,
        )
    })?;

    let presented = presented_cursor(&parts.headers, &query)
        .map(|text| key.decode(bot.bot_id, text))
        .transpose()
        .map_err(|error| {
            let _ = match error {
                CursorError::Malformed | CursorError::Invalid => "invalid_cursor",
            };
            json_error(
                StatusCode::BAD_REQUEST,
                "invalid_cursor",
                "invalid_cursor",
                "bad request",
                None,
            )
        })?;

    let live = match load_live_bot(&state.db, bot.bot_id, bot.workspace_id, &token_hash).await {
        Ok(live) => live,
        Err(LiveBotFailure::End(BotEndReason::Reauth(_))) => {
            return Err(json_error(
                StatusCode::UNAUTHORIZED,
                "token_expired",
                "bot token has expired",
                "unauthorized",
                None,
            ));
        }
        Err(LiveBotFailure::End(_)) => {
            return Err(json_error(
                StatusCode::UNAUTHORIZED,
                "bot_revoked",
                "bot token is no longer valid",
                "unauthorized",
                None,
            ));
        }
        Err(LiveBotFailure::Db(error)) => {
            tracing::error!(bot_id = %bot.bot_id, error = %error, "bot event stream live state lookup failed");
            return Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "internal server error",
                "internal server error",
                None,
            ));
        }
    };

    let project_filter = resolve_project_filter(
        &state.db,
        bot.workspace_id,
        &live.project_access,
        requested_project_id,
        requested_project_key.as_deref(),
    )
    .await?;

    let permit = ctx.hub.try_acquire(bot.bot_id).map_err(|limit| {
        tracing::info!(
            bot_id = %bot.bot_id,
            workspace_id = %bot.workspace_id,
            limit = ?limit,
            "bot event stream refused: concurrency limit reached"
        );
        json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many open bot event streams",
            "too many requests",
            Some(LIMIT_RETRY_AFTER_SECS),
        )
    })?;

    let bot_view = BotView {
        bot_id: bot.bot_id,
        bot_user_id: bot.bot_id,
        workspace_id: bot.workspace_id,
        project_access: live.project_access,
        project_filter,
    };

    let now = Timestamp::now();
    let plan = plan_start(&state.db, ctx, &bot_view, types, presented, now.unix_timestamp())
        .await
        .map_err(|error| {
            tracing::error!(bot_id = %bot.bot_id, error = %error, "bot event stream plan_start failed");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "internal server error",
                "internal server error",
                None,
            )
        })?;

    if let Some(reason) = plan.resync {
        let oldest = Timestamp::from_unix_timestamp(now.unix_timestamp().saturating_sub(ctx.config.window_secs()), 0)
            .unwrap_or(now);
        let frame = control_frame(&control::resync_required(reason.as_str(), &millis(oldest)));
        tracing::info!(
            bot_id = %bot.bot_id,
            workspace_id = %bot.workspace_id,
            reason = reason.as_str(),
            "bot event stream resync required; closing cleanly"
        );
        return Ok(sse_response(single_frame_body(frame, permit)));
    }

    ctx.hub.ensure_listener(&state.db);
    let started = Instant::now();
    let (tx, rx) = mpsc::channel(ctx.hub.tuning.channel_capacity.max(1));
    let (close_tx, close_rx) = watch::channel(None);

    let mut connection = BotConnection {
        db: state.db.clone(),
        ctx: Arc::clone(ctx),
        key,
        token_hash,
        bot: bot_view,
        types,
        position: plan.after,
        live_at: started,
        token_deadline: live.token_remaining.map(|remaining| started + remaining),
        force_refresh: false,
        tx,
        close: close_tx,
        feed_rx: ctx.hub.feed.subscribe(),
        signal_rx: ctx.hub.signals.subscribe(),
        shutdown_rx: ctx.hub.shutdown.subscribe(),
        last_write: started,
        sent: 0,
        failing_since: None,
    };

    tracing::info!(
        bot_id = %bot.bot_id,
        workspace_id = %bot.workspace_id,
        resumed = presented.is_some(),
        "bot event stream opened"
    );

    tokio::spawn(async move {
        let reason = connection.run().await;
        connection.finish(reason);
    });

    Ok(sse_response(stream_body(rx, close_rx, permit)))
}

/// Promotes Sylvode's HTTP-200 JSON error envelopes (such as `ApiError::Unauthorized` returned by
/// `bot_or_user_auth_middleware` when `Authorization` is missing or `X-Sylvode-Mcp-Surface` does
/// not match the bot's registered transport) into real HTTP status codes (`401`/`403`/`429`/...)
/// so standard SSE clients immediately distinguish auth rejection from a `200 OK` event stream.
pub async fn enforce_http_error_status(request: Request, next: axum::middleware::Next) -> Response {
    let mut response = next.run(request).await;
    if response.status() != StatusCode::OK {
        return response;
    }
    let is_sse = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/event-stream"));
    if is_sse {
        return response;
    }
    if let Some(meta) = response.extensions().get::<OperationResponseMeta>()
        && meta.business_code >= 400
        && let Ok(code) = u16::try_from(meta.business_code)
        && let Ok(status) = StatusCode::from_u16(code)
    {
        *response.status_mut() = status;
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap_or_default();
    if let Ok(json) = serde_json::from_slice::<Value>(&bytes)
        && let Some(raw_code) = json.get("code").and_then(Value::as_u64)
        && raw_code >= 400
        && let Ok(code) = u16::try_from(raw_code)
        && let Ok(status) = StatusCode::from_u16(code)
    {
        parts.status = status;
        if status == StatusCode::UNAUTHORIZED {
            parts
                .headers
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
    }
    Response::from_parts(parts, Body::from(bytes))
}
