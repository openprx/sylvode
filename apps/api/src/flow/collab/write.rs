//! The server write algorithm: `ADR-0010`'s "写入算法" / `collab-protocol-v1.md`'s "服务端写入顺序",
//! including the commit-time `authz_epoch` fencing barrier (`ADR-0012` §3.1) and the document row
//! lock (`ADR-0010`).
//!
//! ```text
//! validate update bytes under limits (before any engine state is allocated)
//!   -> [layer 0] acquire the instance-local document coordinator
//!   -> hydrate/rebase the warm cache to the observed DB head, outside any lock
//!   -> isolated apply (spawned worker: import_update + semantic_snapshot + check_snapshot,
//!      `collab_core::isolation::isolated_apply`) + projection prepare, outside any lock
//!   -> begin transaction, SET LOCAL lock_timeout/statement_timeout
//!   -> [layer 1] SELECT authz_epoch ... FOR SHARE, held to commit; CAS against checked_epoch
//!   -> SELECT collab_documents ... FOR UPDATE
//!   -> if locked head != prepared head: rollback, bounded rebase outside the lock
//!   -> allocate seq; insert update + head + projection + business event + event_dispatch
//!   -> commit
//!   -> publish best-effort fanout notice; update the warm cache to the committed head
//! ```
//!
//! A REST content command builds its update *before* this sequence starts, outside the permit and
//! in parallel with other writers of the document, on a private fork of the warm cache entry
//! ([`prepare_build_engine`]); it then enters the sequence above through [`accept_update`] like
//! any other writer. The update is applied to whatever the head is by then, and the cache is the
//! same optimisation for the build and for the apply: an entry is used only when its head
//! (sequence, frontier, format) equals the head just read from the database, and the bytes it
//! carries are the bytes of the committed state.
//!
//! Lock-content discipline (`collab-protocol-v1.md`: "锁内严禁 snapshot/tail load、CRDT apply、
//! semantic diff、projection compute、网络 I/O 或等待 async mutex"): every decode, isolated apply,
//! `semantic_snapshot`, and projection JSON/plain-text render happens in [`hydrate_and_apply`],
//! which returns *before* [`run_locked_phase`] ever calls `db.begin()`. The decode/apply/shape-
//! validate step itself (`import_update` + `semantic_snapshot` + `collab_core::limits::
//! check_snapshot`) runs inside a resource-ceilinged worker process spawned by
//! `collab_core::isolation::isolated_apply` (`ADR-0014`; see `crates/collab-core/src/isolation/
//! host.rs`'s module doc), not in this process at all. The only work [`run_locked_phase`] does is
//! the epoch fence, the row lock, the head-match recheck, and the fixed, parameterized
//! inserts/updates — no engine call, no cache call, and no broadcast happen inside it or between
//! its `begin`/`commit`.
//!
//! Broadcasting `accepted` happens in [`accept_update`] itself, strictly after commit but still
//! before this function returns — i.e. still while the caller's [`DocumentCoordinator`] permit is
//! held (`accept_update`'s own doc comment on why `_permit` stays alive for its whole body). This
//! is deliberate, not incidental: `collab-protocol-v1.md`'s "accepted 出站顺序" requires broadcasts
//! for one document to reach [`super::registry::SessionRegistry`] in commit order, and the
//! coordinator permit is the only thing in this instance that actually serializes writers for one
//! `document_id`. Broadcasting *after* `accept_update` returns — the shape this module shipped
//! with through v0.4's early builds — drops that serialization exactly where it matters: two
//! commits for the same document can each finish (commit + release the permit) before either one
//! reaches the registry, and normal async scheduling gives no guarantee the one that committed
//! first also broadcasts first. Enqueuing to [`super::registry::SessionRegistry`]'s
//! `mpsc::UnboundedSender` is a fast, synchronous, in-memory operation, not the network I/O or
//! blocking work the lock-content discipline above forbids inside the *database* row lock — the
//! coordinator permit is a separate, lighter-weight admission gate `coordinator.rs`'s own doc
//! comment already says exists "purely to serialize same-instance writers", so extending its hold
//! this far is within its documented purpose.

#![allow(clippy::items_after_statements, clippy::too_long_first_doc_paragraph)]

use crate::flow::block_registry::RegistrationAllowance;
use std::time::{Duration, Instant};

use std::sync::Arc;

#[cfg(test)]
use parking_lot::Mutex;
#[cfg(test)]
use std::sync::LazyLock;

use collab_core::{CollabEngine, CollabError, InputLimits, LoroCollabEngine};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, FromQueryResult, Statement, TransactionTrait,
};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{ApiError, ApiErrorKind};
use crate::flow::event_origin::CommandOrigin;
use crate::flow::projection;

use super::authz::fence_epoch_for_share;
use super::bootstrap::{self, content_hash};
use super::cache::{HeadKey, WarmCache};
use super::coordinator::DocumentCoordinator;
use super::frame::{
    Frame, PROTOCOL_VERSION, RejectedCode, SERVER_REJECTED_REASON_BASE_LOAD_FAILED,
    SERVER_REJECTED_REASON_CANDIDATE_DERIVATION_FAILED, SERVER_REJECTED_REASON_DATABASE,
    SERVER_REJECTED_REASON_ISOLATED_APPLY_FAILED, SERVER_REJECTED_REASON_UNSUPPORTED_PLATFORM,
    SERVER_REJECTED_REASON_WINDOW_DIVERGENCE, WriteState, encode_bytes,
};
use super::limits::{DOCUMENT_LOCK_HOLD_MS_MAX, MAX_REBASE_ATTEMPTS};
use super::registry::SessionRegistry;
use super::snapshot::{self, SnapshotAdvancer, Trigger};

pub(crate) mod refusal;
pub use refusal::RebasePolicy;

/// Wall-clock budget for the *staged* portion of the locked phase (everything between `begin` and
/// `COMMIT`). Four times `document_lock_hold_ms_max` because that constant is a single-statement
/// deadline — it is already enforced per statement server-side by `SET LOCAL statement_timeout`,
/// and this is the belt-and-braces bound on their sum, which a handful of statements can legally
/// approach without any of them individually exceeding it.
///
/// Deliberately does **not** cover `COMMIT`: see [`run_locked_phase`].
pub(crate) const LOCKED_PHASE_STAGING_BUDGET: Duration =
    Duration::from_millis(DOCUMENT_LOCK_HOLD_MS_MAX.saturating_mul(4));

/// Debug-level timing of one step of the write path, for attributing a write's wall clock to its
/// steps (`scripts/flow-bench/window-attribution.sh` parses these events). Created at the start of
/// a step; the step ends when the value is finished or dropped, including on an early return, and
/// one `flow write step` event with the step name and `elapsed_us` is emitted inside the step's
/// `flow_write_step` span. Observation only: it changes no control flow and costs one clock read
/// per end when debug logging is off.
pub(crate) struct WriteStep {
    name: &'static str,
    started: Instant,
    span: tracing::Span,
}

impl WriteStep {
    pub(crate) fn start(name: &'static str) -> Self {
        Self {
            name,
            started: Instant::now(),
            span: tracing::debug_span!("flow_write_step", step = name),
        }
    }

    pub(crate) fn finish(self) {
        drop(self);
    }
}

impl Drop for WriteStep {
    fn drop(&mut self) {
        let elapsed_us = u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let name = self.name;
        self.span
            .in_scope(|| tracing::debug!(step = name, elapsed_us, "flow write step"));
    }
}

#[cfg(test)]
struct PreparedPause {
    document_id: Uuid,
    remaining: u8,
    barrier: Arc<tokio::sync::Barrier>,
}

#[cfg(test)]
static PREPARED_PAUSE: LazyLock<Mutex<Option<PreparedPause>>> = LazyLock::new(|| Mutex::new(None));

#[cfg(test)]
fn install_two_writer_prepared_pause(document_id: Uuid) {
    *PREPARED_PAUSE.lock() = Some(PreparedPause {
        document_id,
        remaining: 2,
        barrier: Arc::new(tokio::sync::Barrier::new(2)),
    });
}

#[cfg(test)]
async fn pause_two_writers_after_prepare(document_id: Uuid) {
    let barrier = {
        let mut slot = PREPARED_PAUSE.lock();
        let Some(pause) = slot.as_mut().filter(|pause| pause.document_id == document_id) else {
            return;
        };
        let barrier = Arc::clone(&pause.barrier);
        pause.remaining -= 1;
        if pause.remaining == 0 {
            *slot = None;
        }
        barrier
    };
    barrier.wait().await;
}

pub struct UpdateRequest {
    pub document_id: Uuid,
    pub update_id: Uuid,
    pub bytes: Vec<u8>,
    /// The per-document replay key persisted on `collab_updates.idempotency_key`
    /// (`idx_collab_updates_idempotency`, unique per `document_id`). Free-form caller input.
    pub idempotency_key: Option<String>,
    /// The key this write's `flow.content.accepted` business event is recorded under, if the
    /// surface wants `business_events`' own workspace-scoped replay guard
    /// (`flow::repository::find_idempotent_event`) to cover it.
    ///
    /// Separate from [`Self::idempotency_key`] on purpose, and `None` for the WebSocket surface.
    /// `business_events`' unique index is `(workspace_id, idempotency_key)` — *workspace*-scoped,
    /// not document-scoped — and `insert_flow_event` resolves a conflict by returning the existing
    /// event instead of inserting. A WebSocket client that reused one `update` frame's
    /// `idempotency_key` across two documents in the same workspace would therefore have its
    /// second update silently linked to the first document's event and written with no
    /// `event_dispatch` row at all. The REST command surface has no such exposure: it checks
    /// `find_idempotent_event` (event type *and* aggregate) before it ever gets here, so a reuse
    /// across objects is refused as a `Conflict` rather than reaching this insert. WebSocket
    /// replay protection is `update_id` (`find_prior_update`), which the protocol already requires
    /// a retrying client to reuse.
    pub event_idempotency_key: Option<String>,
    pub origin_client_id: Option<String>,
    pub message: Option<String>,
    pub actor_id: Uuid,
    /// Whether [`Self::actor_id`] is a `workspace_bots` id rather than a `users` id.
    ///
    /// Both of this function's "who" columns — `collab_updates.actor_id` and the
    /// `business_events.actor_id` of the `flow.content.accepted` it writes — are
    /// `REFERENCES users(id)`. A bot token's actor *is* its bot id, so without this flag every
    /// bot-issued content command violated the FK, the locked phase rolled back, and the write
    /// path reported it as `server_draining`/`contention` — a **retryable** rejection for a write
    /// that could never succeed. See `flow::command::actor_user_id`.
    pub actor_is_bot: bool,
    pub workspace_id: Uuid,
    /// The `authz_epoch` the caller's effective permission was last verified against (`open` time,
    /// or the most recent successful write). See [`fence_epoch_for_share`].
    pub checked_epoch: i64,
    /// Optimistic-concurrency guard some callers (the `POST .../commands` REST surface) supply:
    /// when `Some`, the update is rejected `stale_frontier` unless it equals the document's
    /// observed `head_frontier` at hydrate time (re-checked on every bounded-rebase attempt, so a
    /// caller cannot straddle a concurrent commit the way a single pre-check would). WebSocket
    /// `update` frames never set this — a directly-typed CRDT edit merges commutatively regardless
    /// of the frontier it was locally based on, which is the whole point of shipping a CRDT; this
    /// guard exists only for callers that explicitly want strict optimistic locking instead.
    pub expected_frontier: Option<Vec<u8>>,
    /// Where this write came from, declared by the surface that accepted it
    /// (`flow::event_origin::CommandOrigin`): `source.surface` and the optional `session`/`tool`/
    /// `request`/`client_id`/`service` keys of the `flow.content.accepted` envelope, the
    /// `collab_updates.origin_surface` column, and the event's `correlation_id`/`causation_id`.
    ///
    /// Previously a `&'static str` parameter threaded down to [`stage_one_document`], which
    /// [`stage_locked_writes`] filled with the literal `"web"` for **every** caller of
    /// [`accept_update`] — so the REST `POST .../commands` content path was recorded as a
    /// WebSocket write. It belongs on the request because it is a property of the request, and
    /// because a derived write (`flow::move_object`'s navigator head advances) needs to carry a
    /// *different* origin from a first-request one: same surface and correlation, but a
    /// `causation_id` naming the `flow.object.moved` event that caused it.
    pub origin: CommandOrigin,
    /// Whether the surface that submitted this update can follow a `retry_mode = rebase` answer:
    /// the WebSocket `update` frame (the client re-encodes its unsent edits) and the REST content
    /// command (the server rebuilds the update from the head). Every other caller sets
    /// [`RebasePolicy::None`] and gets the content answer where a sequential update would have been
    /// needed. See [`refusal::classify`].
    pub rebase_policy: RebasePolicy,
}

#[derive(Debug, Clone)]
pub struct Accepted {
    pub update_id: Uuid,
    pub head_seq: i64,
    pub head_frontier: Vec<u8>,
    pub projection_seq: i64,
    pub event_id: Uuid,
    /// The document's `head_frontier` immediately before this update was applied
    /// (`collab_updates.before_frontier`). Callers that relay this update's `bytes` to other
    /// sessions (`collab-protocol-v1.md`'s `update` frame) need it for that frame's
    /// `base_frontier` field.
    pub before_frontier: Vec<u8>,
    /// `true` when this document's tail crossed a soft snapshot-advancement threshold
    /// (`flow::collab::snapshot::Trigger::Soft`) as observed *before* this write was applied —
    /// callers that hold a `'static`-reachable [`SnapshotAdvancer`] (`flow::collab::session`,
    /// `flow::command`) should call [`snapshot::spawn_background`] when this is `true`. Always
    /// `false` on an idempotent replay ([`find_prior_update`]): replaying an already-accepted
    /// update observes nothing new about the tail.
    pub should_advance_snapshot: bool,
}

#[derive(Debug, Clone)]
pub struct Rejected {
    pub update_id: Option<Uuid>,
    pub code: RejectedCode,
    pub recoverable: bool,
    /// `collab-protocol-v1.md`'s required `rejected.write_state`. Every construction below states
    /// it explicitly; there is no default, and [`WriteState::Unknown`] is used at exactly one
    /// place in this module (see [`LockedOutcome::CommitUnknown`]).
    pub write_state: WriteState,
    pub details: Option<Value>,
    pub current_seq: Option<i64>,
    pub current_frontier: Option<Vec<u8>>,
}

pub enum AcceptOutcome {
    Accepted(Accepted),
    Rejected(Rejected),
}

const fn rejected(
    code: RejectedCode,
    recoverable: bool,
    update_id: Option<Uuid>,
    write_state: WriteState,
) -> AcceptOutcome {
    AcceptOutcome::Rejected(Rejected {
        update_id,
        code,
        recoverable,
        write_state,
        details: None,
        current_seq: None,
        current_frontier: None,
    })
}

/// `write_state` is a required argument, not an inferred one: `contention` has several producers
/// in this module and `collab-protocol-v1.md` (2026-08-30) forbids collapsing them onto one
/// answer — "服务端不得用 `unknown` 兜底一切不确定". All but one of them can prove nothing was
/// written; each states so at its own call site.
fn contention(update_id: Option<Uuid>, reason: &str, write_state: WriteState) -> AcceptOutcome {
    AcceptOutcome::Rejected(Rejected {
        update_id,
        code: RejectedCode::ServerDraining,
        recoverable: true,
        write_state,
        details: Some(serde_json::json!({"reason": "contention", "retry_after_ms": 200})),
        current_seq: None,
        current_frontier: None,
    })
    .tap_reason(reason)
}

// Small local extension so `contention`'s `tracing` call reads naturally at the call site without
// a second statement.
trait TapReason {
    fn tap_reason(self, reason: &str) -> Self;
}
impl TapReason for AcceptOutcome {
    fn tap_reason(self, reason: &str) -> Self {
        tracing::warn!(reason, "collab write: contention, returning a recoverable rejection");
        self
    }
}

/// `error-mapping-v1.md`'s `server_rejected` row: a **deterministic, permanent** server-side
/// refusal. This update will be refused identically on every attempt, so the wire says so once
/// instead of dressing it as [`contention`] and instructing the client to keep trying — the exact
/// disguise the contract's "永远不可能成功的失败,不得报成可重试" forbids.
///
/// `recoverable` is read off [`ApiErrorKind::ServerRejected`] rather than written as a literal
/// here. The contract fixes it at `false`, and taking it from the one table that encodes the
/// contract means this producer cannot drift away from what REST/MCP/CLI report for the same code.
///
/// `write_state` is an explicit argument for the same reason [`contention`]'s is: only the call
/// site knows how far this update got before the refusal, and `collab-protocol-v1.md` forbids
/// guessing it. `details` carries the safe classification `reason` and nothing else — never the
/// driver's own error text, which is logged server-side instead.
fn server_rejected(update_id: Option<Uuid>, reason: &'static str, write_state: WriteState) -> AcceptOutcome {
    tracing::warn!(
        reason,
        "collab write: permanent server-side refusal; this update can never be accepted"
    );
    AcceptOutcome::Rejected(Rejected {
        update_id,
        code: RejectedCode::ServerRejected,
        recoverable: ApiErrorKind::ServerRejected.recoverable(),
        write_state,
        details: Some(serde_json::json!({"reason": reason})),
        current_seq: None,
        current_frontier: None,
    })
}

/// `server_draining{apply_busy}`: the isolated write window could not decide this update for a load
/// reason, nothing was applied (every busy answer is produced before any transaction opens, so
/// `write_state` is always `not_applied`). `retry_mode` tells the caller whether to send the same
/// update again or to rebase its edit onto the head and send a new one; `retry_after_ms` is a lower
/// bound on the next attempt; `cause` is a diagnostic.
fn apply_busy(
    update_id: Uuid,
    cause: refusal::BusyCause,
    mode: refusal::RetryMode,
    retry_after_ms: u64,
) -> AcceptOutcome {
    AcceptOutcome::Rejected(Rejected {
        update_id: Some(update_id),
        code: RejectedCode::ServerDraining,
        recoverable: true,
        write_state: WriteState::NotApplied,
        details: Some(serde_json::json!({
            "reason": "apply_busy",
            "retry_after_ms": retry_after_ms,
            "retry_mode": mode.wire_value(),
            "cause": cause.wire_value(),
        })),
        current_seq: None,
        current_frontier: None,
    })
}

fn reject_from_collab_error(update_id: Option<Uuid>, err: &CollabError) -> AcceptOutcome {
    // `error-mapping-v1.md`'s `limit_exceeded` row: `details={limit_kind,limit,observed?,...}` --
    // `limit_kind` alone is not enough, `limit`/`observed` must also be recoverable from the
    // caller-visible rejection, not just logged server-side.
    let details = match err {
        CollabError::LimitExceeded {
            limit_kind,
            limit,
            observed,
        } => Some(serde_json::json!({"limit_kind": limit_kind, "limit": limit, "observed": observed})),
        CollabError::InputTooLarge {
            input: "update",
            actual_bytes,
            max_bytes,
        } => Some(serde_json::json!({"limit_kind": "update_bytes", "limit": max_bytes, "observed": actual_bytes})),
        _ => None,
    };
    if matches!(err, CollabError::CausalDependencyMissing) {
        return AcceptOutcome::Rejected(Rejected {
            update_id,
            code: RejectedCode::InvalidUpdate,
            recoverable: false,
            // Refused inside `hydrate_and_apply`, before any transaction is opened: no seq.
            write_state: WriteState::NotApplied,
            details: Some(serde_json::json!({"reason": crate::error::CAUSAL_DEPENDENCY_MISSING_REASON})),
            current_seq: None,
            current_frontier: None,
        });
    }
    // A new shadow root (a reserved root container with the wrong type), an update whose ops
    // could not all be inspected, or a write of an existing node's logical id: `invalid_update`,
    // with the reason a caller can branch on. All three are properties of the update's content, so
    // a retry cannot succeed.
    if let CollabError::OperationFailed { reason } = err
        && (reason == collab_core::reserved_roots::SHADOW_ROOT_REASON
            || reason == collab_core::reserved_roots::SCAN_INCOMPLETE_REASON
            || reason == collab_core::window_check::ID_REWRITE_REASON
            || collab_core::tree_refs::is_tree_reference_reason(reason))
    {
        return AcceptOutcome::Rejected(Rejected {
            update_id,
            code: RejectedCode::InvalidUpdate,
            recoverable: false,
            write_state: WriteState::NotApplied,
            details: Some(serde_json::json!({"reason": reason})),
            current_seq: None,
            current_frontier: None,
        });
    }
    if let Some(details) = details {
        return AcceptOutcome::Rejected(Rejected {
            update_id,
            code: RejectedCode::LimitExceeded,
            recoverable: false,
            // Decode/apply/shape validation runs in `hydrate_and_apply`, before any transaction
            // is opened.
            write_state: WriteState::NotApplied,
            details: Some(details),
            current_seq: None,
            current_frontier: None,
        });
    }
    rejected(RejectedCode::InvalidUpdate, false, update_id, WriteState::NotApplied)
}

pub(crate) struct ObservedHead {
    pub(crate) object_id: Uuid,
    pub(crate) format_version: String,
    pub(crate) head_seq: i64,
    pub(crate) head_frontier: Vec<u8>,
    snapshot_seq: i64,
    tail_updates: i64,
    tail_bytes: i64,
    snapshot_bytes: i64,
}

impl ObservedHead {
    pub(crate) const fn tail_stats(&self) -> snapshot::TailStats {
        snapshot::TailStats {
            snapshot_seq: self.snapshot_seq,
            head_seq: self.head_seq,
            tail_updates: self.tail_updates,
            tail_bytes: self.tail_bytes,
            snapshot_bytes: self.snapshot_bytes,
        }
    }
}

/// `collab_documents.engine` is not selected here: the `collab_documents_engine_check` CHECK
/// constraint already guarantees it is always `'loro'` for every row this package can ever read
/// (`INSERT`s all hardcode it, see `flow::repository::insert_collab_document`), so a runtime
/// branch on it here would be dead code the moment it was written, not defensive programming.
async fn read_observed_head<C: ConnectionTrait>(conn: &C, document_id: Uuid) -> Result<Option<ObservedHead>, ApiError> {
    #[derive(FromQueryResult)]
    struct Row {
        object_id: Uuid,
        format_version: String,
        head_seq: i64,
        head_frontier: Vec<u8>,
        snapshot_seq: i64,
        tail_updates: i64,
        tail_bytes: i64,
        snapshot_bytes: i64,
    }
    let row = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT d.object_id, d.format_version, d.head_seq, d.head_frontier, d.snapshot_seq, \
                (d.head_seq - d.snapshot_seq) AS tail_updates, \
                COALESCE((SELECT sum(octet_length(u.bytes)) FROM collab_updates u \
                          WHERE u.document_id = d.id AND u.seq > d.snapshot_seq), 0)::bigint AS tail_bytes, \
                octet_length(d.snapshot)::bigint AS snapshot_bytes \
         FROM collab_documents d WHERE d.id = $1",
        vec![document_id.into()],
    ))
    .one(conn)
    .await?;
    Ok(row.map(|r| ObservedHead {
        object_id: r.object_id,
        format_version: r.format_version,
        head_seq: r.head_seq,
        head_frontier: r.head_frontier,
        snapshot_seq: r.snapshot_seq,
        tail_updates: r.tail_updates,
        tail_bytes: r.tail_bytes,
        snapshot_bytes: r.snapshot_bytes,
    }))
}

/// A prior accepted update with this `update_id`, if any (idempotent replay: `collab_updates`'s
/// `(document_id, update_id)` unique constraint is what this pre-empts hitting as a raw conflict).
async fn find_prior_update<C: ConnectionTrait>(
    conn: &C,
    document_id: Uuid,
    update_id: Uuid,
) -> Result<Option<Accepted>, ApiError> {
    #[derive(FromQueryResult)]
    struct Row {
        seq: i64,
        before_frontier: Vec<u8>,
        after_frontier: Vec<u8>,
        projection_seq: i64,
        event_id: Uuid,
    }
    let row = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT seq, before_frontier, after_frontier, projection_seq, event_id FROM collab_updates \
         WHERE document_id = $1 AND update_id = $2",
        vec![document_id.into(), update_id.into()],
    ))
    .one(conn)
    .await?;
    Ok(row.map(|r| Accepted {
        update_id,
        head_seq: r.seq,
        head_frontier: r.after_frontier,
        projection_seq: r.projection_seq,
        event_id: r.event_id,
        before_frontier: r.before_frontier,
        should_advance_snapshot: false,
    }))
}

/// Namespace for [`replay_stable_update_id`]. A fixed, arbitrary v4 UUID: its only job is to keep
/// derived ids from colliding with ids derived elsewhere for a different purpose. Changing it
/// would silently break replay dedup for every in-flight retry, so it never changes.
const REPLAY_UPDATE_ID_NAMESPACE: Uuid = Uuid::from_u128(0x6b34_fa90_ca46_4fb1_ac67_5425_d606_8c97);

/// The `update_id` a surface that has no `update_id` field of its own must use, derived
/// deterministically from `(document_id, idempotency_key)`.
///
/// `update_id` is this module's replay key: [`find_prior_update`] and `collab_updates`'
/// `(document_id, update_id)` unique constraint are what make submitting the same logical
/// operation twice idempotent, and `collab-protocol-v1.md` obliges a client that saw
/// `write_state: "unknown"` to retry under *the same* `update_id`. The WebSocket surface satisfies
/// that directly — `update_id` is a field of the `update` frame, owned by the client. The REST
/// command surface has no such field: it used to mint `Uuid::new_v4()` inside the request handler,
/// so every retry of one logical command arrived under a fresh id, walked straight past
/// `find_prior_update`, and — because it also re-exported its bytes from the new head, changing
/// `content_hash` — past `collab_updates_content_hash_key` as well. Both dedup keys bypassed, the
/// same operations applied twice: duplicated text for `semantic_patch`, and for `insert_block` a
/// second `CreateNode` that fails `DuplicateNode` and reports a *permanent* `invalid_update` for a
/// write that had in fact already succeeded.
///
/// Deriving the id from the `idempotency_key` the REST contract already requires on every write
/// (`rest-api-v1.md`) makes "retry with the same `idempotency_key`" mean exactly "retry with the
/// same `update_id`", with no new wire field. Scoped by `document_id` because that is what
/// `collab_updates`' constraint is scoped by.
#[must_use]
pub fn replay_stable_update_id(document_id: Uuid, idempotency_key: &str) -> Uuid {
    let mut name = Vec::with_capacity(16 + idempotency_key.len());
    name.extend_from_slice(document_id.as_bytes());
    name.extend_from_slice(idempotency_key.as_bytes());
    Uuid::new_v5(&REPLAY_UPDATE_ID_NAMESPACE, &name)
}

/// Everything `ADR-0010`'s write algorithm requires to happen *outside* any lock: hydrate the
/// warm cache to the observed DB head (or rebuild from the bootstrap loader on a miss/stale
/// entry), fork an isolated candidate, apply the update, and prepare the projection. Never opens a
/// database transaction and never touches `WarmCache::put` for anything but re-seeding the
/// observed-head base it just built (not the post-update candidate — that only happens after
/// commit, in [`accept_update`]).
pub(crate) struct Prepared {
    pub(crate) observed: ObservedHead,
    pub(crate) candidate: LoroCollabEngine,
    /// The exact snapshot bytes the isolated worker returned for the candidate (`candidate` was
    /// loaded from them). Handed to the warm cache with the committed candidate, so the next write
    /// to this document sends them as its base instead of exporting again.
    pub(crate) candidate_snapshot: Arc<Vec<u8>>,
    pub(crate) after_frontier: Vec<u8>,
    pub(crate) content_hash_hex: String,
    pub(crate) title: String,
    pub(crate) state_json: Value,
    pub(crate) plain_text: String,
    pub(crate) decoded_bytes_hint: u64,
    pub(crate) asset_references: Vec<crate::flow::body_assets::AssetReference>,
    pub(crate) child_references: Vec<crate::flow::child_pages::ChildReference>,
    pub(crate) logical_blocks: Vec<crate::flow::block_registry::PreparedBlock>,
}
/// How many accepted updates the worker's incremental window check decided differently from the
/// host's full projection of the accepted document, since the process started. Exported as the
/// `flow_window_check_divergence_total` field of the error log line of [`log_window_divergence`];
/// the API has no metrics endpoint or other exported counters, so the log line is where it shows.
pub(crate) static WINDOW_CHECK_DIVERGENCES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many attempts the worker decided with the full computation because its setup guard fired
/// (the base, or one of its texts, cost more setup work than `collab_core::setup_guard` allows),
/// since the process started. Exported as the `flow_window_setup_guard_total` field of the log line of
/// [`note_setup_guard`].
pub(crate) static WINDOW_SETUP_GUARDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts and logs a window that the worker's setup guard sent to the full computation, whether the
/// full window then accepted or refused the write. An ordinary outcome (the write is decided like any
/// other, nothing counts toward the document's cooldown), so the line is a warning for the operator,
/// not an error.
fn note_setup_guard(document_id: Uuid, fired: collab_core::setup_guard::Fired) {
    let total = WINDOW_SETUP_GUARDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    tracing::warn!(
        flow_window_setup_guard_total = total,
        guard = fired.name(),
        document_id = %document_id,
        "window_setup_guard: the page's setup cost more work than the guard allows, so this write was decided by the full window"
    );
}

/// The identifiers that reproduce a window decision: the document, the update and the head it was
/// applied to. Never content.
#[derive(Clone, Copy)]
struct WindowIds {
    document_id: Uuid,
    update_id: Uuid,
    base_head_seq: i64,
}

/// The host's oracle for the worker's window: compares what the worker established about the
/// accepted document with the full projection the host just computed from the document it received.
///
/// With a `report` (the incremental check decided) the report must agree with the projection. With
/// none (the full computation decided) there is nothing to compare, but the host's projection of
/// the document must still be within every limit: the worker's full computation read its own id
/// caches, the host reads the document it loads, and the write is never accepted on the worker's
/// word alone. A document the host's projection finds over a limit after the worker accepted it is
/// a disagreement like any other.
///
/// # Errors
/// The first field in which the two disagree. The caller does not accept the write on this
/// worker's word (see [`decide_window`]).
fn verify_window_report(
    report: Option<&collab_core::window_check::WindowReport>,
    projection: &collab_core::SemanticSnapshot,
) -> Result<(), collab_core::window_check::WindowDivergence> {
    if let Some(report) = report {
        return collab_core::window_check::compare_with_projection(report, projection);
    }
    #[cfg(test)]
    if mutant_is(WindowMutant::NoHostCheckWithoutReport) {
        return Ok(());
    }
    collab_core::limits::check_snapshot(projection, &collab_core::limits::DocumentLimits::default()).map_err(
        |violation| collab_core::window_check::WindowDivergence {
            field: violation.limit_kind,
            reported: violation.limit,
            projected: violation.observed,
        },
    )
}

/// Deliberate faults of the host's decision, for the mutant tests: each is a way the decision goes
/// wrong that a test must catch. Thread-local, so tests do not see each other's.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowMutant {
    /// The host does not look at the document of a window that reported nothing.
    NoHostCheckWithoutReport,
    /// A divergence that survives the full window is accepted.
    AcceptsSecondDivergence,
    /// A setup that timed out having used its CPU budget is answered as it is (no second attempt
    /// with the full window, and no cooldown).
    SetupBackstopSkipped,
}

#[cfg(test)]
thread_local! {
    static WINDOW_MUTANT: std::cell::Cell<Option<WindowMutant>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn mutant_is(mutant: WindowMutant) -> bool {
    WINDOW_MUTANT.with(std::cell::Cell::get) == Some(mutant)
}

/// The documents for which the host does not measure the texts of the candidate document against the
/// per-text budget (the mutant of R9-1). Keyed by document, not by thread: the window runs on a
/// blocking thread of its own.
#[cfg(test)]
static TEXT_BUDGET_CHECK_SKIPPED: LazyLock<Mutex<std::collections::HashSet<Uuid>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(test)]
fn text_budget_check_skipped_for(document_id: Uuid) -> bool {
    TEXT_BUDGET_CHECK_SKIPPED.lock().contains(&document_id)
}

/// The documents whose per-text CPU cost the host's text measure takes from a fixed rate (cost =
/// operations of the candidate document times the rate) instead of the thread's CPU clock, so the
/// scenarios that grow a text up to its budget do not depend on the speed of the machine. Keyed by
/// document: the window runs on a blocking thread of its own. Test builds only.
#[cfg(test)]
static TEXT_COST_METERS: LazyLock<Mutex<std::collections::HashMap<Uuid, collab_core::setup_guard::FixedRateMeter>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
fn text_cost_meter_for(document_id: Uuid) -> Option<collab_core::setup_guard::FixedRateMeter> {
    TEXT_COST_METERS.lock().get(&document_id).copied()
}

/// Whether a text of one of `blocks` is over the per-text decode budget in `candidate` (a fresh
/// load of the candidate document): the measure of the thread's CPU clock. Under `cfg(test)` a
/// document registered in [`TEXT_COST_METERS`] is measured at its fixed rate instead.
fn candidate_text_over_budget(candidate: &LoroCollabEngine, blocks: &[String], document_id: Uuid) -> bool {
    #[cfg(test)]
    if let Some(meter) = text_cost_meter_for(document_id) {
        return candidate.first_text_over_budget_metered(blocks, &meter).is_some();
    }
    #[cfg(not(test))]
    let _ = document_id;
    candidate.first_text_over_budget(blocks).is_some()
}

/// How a disagreement is answered, for the log line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DivergenceAnswer {
    /// The first attempt: the decision is made again by the full window.
    DecideAgain,
    /// The full window's result is contradicted as well, or was the first attempt: the write is
    /// refused.
    Refuse,
}

/// Counts and logs a disagreement at error level with the identifiers that reproduce it (never
/// content).
fn log_window_divergence(
    divergence: &collab_core::window_check::WindowDivergence,
    ids: WindowIds,
    answer: DivergenceAnswer,
) {
    let total = WINDOW_CHECK_DIVERGENCES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    match answer {
        DivergenceAnswer::DecideAgain => tracing::error!(
            flow_window_check_divergence_total = total,
            field = divergence.field,
            reported = divergence.reported,
            projected = divergence.projected,
            document_id = %ids.document_id,
            update_id = %ids.update_id,
            base_head_seq = ids.base_head_seq,
            "incremental_check_divergence: the worker's window check disagrees with the full projection; deciding again with the full window"
        ),
        DivergenceAnswer::Refuse => tracing::error!(
            flow_window_check_divergence_total = total,
            field = divergence.field,
            reported = divergence.reported,
            projected = divergence.projected,
            document_id = %ids.document_id,
            update_id = %ids.update_id,
            base_head_seq = ids.base_head_seq,
            "window_divergence_refused: the host's projection of the document the full window accepted is not within the limits; the write is refused"
        ),
    }
}

/// How many disagreements for one document, within [`COOLDOWN_WINDOW`], put it on the full window
/// directly.
const COOLDOWN_THRESHOLD: usize = 3;
/// The period in which [`COOLDOWN_THRESHOLD`] disagreements count.
const COOLDOWN_WINDOW: std::time::Duration = std::time::Duration::from_mins(10);
/// How long a document that crossed the threshold is decided by the full window directly.
const COOLDOWN_PERIOD: std::time::Duration = std::time::Duration::from_mins(10);
/// The most documents the tracker holds. When it is full, entries with nothing recent are dropped
/// first, and then the one whose last disagreement is oldest.
const COOLDOWN_MAX_DOCUMENTS: usize = 1_024;

#[derive(Default)]
struct DocumentDisagreements {
    /// The times of the last disagreements, newest last, at most [`COOLDOWN_THRESHOLD`].
    recent: std::collections::VecDeque<std::time::Instant>,
    /// The document is decided by the full window directly until this time.
    full_until: Option<std::time::Instant>,
}

/// The per-document record of disagreements between the worker's window and the host's projection.
///
/// A page that keeps disagreeing pays two windows and two host projections per write, under the
/// document's coordinator permit. Past [`COOLDOWN_THRESHOLD`] disagreements within
/// [`COOLDOWN_WINDOW`] the host asks for the full window directly for [`COOLDOWN_PERIOD`], so the
/// page pays one. Process-local state, bounded by [`COOLDOWN_MAX_DOCUMENTS`] entries of at most
/// [`COOLDOWN_THRESHOLD`] instants each; a restart forgets it, which only costs a few more retries.
#[derive(Default)]
struct DisagreementTracker {
    by_document: std::collections::HashMap<Uuid, DocumentDisagreements>,
}

impl DisagreementTracker {
    /// Whether `document` is decided by the full window directly at `now`.
    fn cooling(&self, document: Uuid, now: std::time::Instant) -> bool {
        self.by_document
            .get(&document)
            .and_then(|entry| entry.full_until)
            .is_some_and(|until| now < until)
    }

    /// Records a disagreement. True when this one puts the document on the full window (the
    /// caller logs that once).
    fn record(&mut self, document: Uuid, now: std::time::Instant) -> bool {
        if !self.by_document.contains_key(&document) && self.by_document.len() >= COOLDOWN_MAX_DOCUMENTS {
            self.make_room(now);
        }
        let entry = self.by_document.entry(document).or_default();
        entry.recent.push_back(now);
        while entry
            .recent
            .front()
            .is_some_and(|oldest| now.saturating_duration_since(*oldest) > COOLDOWN_WINDOW)
        {
            entry.recent.pop_front();
        }
        while entry.recent.len() > COOLDOWN_THRESHOLD {
            entry.recent.pop_front();
        }
        let already = entry.full_until.is_some_and(|until| now < until);
        if !already && entry.recent.len() >= COOLDOWN_THRESHOLD {
            entry.full_until = Some(now + COOLDOWN_PERIOD);
            entry.recent.clear();
            return true;
        }
        false
    }

    /// Puts `document` on the full window directly for [`COOLDOWN_PERIOD`] without waiting for
    /// [`COOLDOWN_THRESHOLD`] disagreements: the worker's setup for it ran out of its budget
    /// (the backstop of [`decide_window_with`]). True when it was not cooling already (the caller
    /// logs that once).
    fn enter_full(&mut self, document: Uuid, now: std::time::Instant) -> bool {
        if !self.by_document.contains_key(&document) && self.by_document.len() >= COOLDOWN_MAX_DOCUMENTS {
            self.make_room(now);
        }
        let entry = self.by_document.entry(document).or_default();
        let already = entry.full_until.is_some_and(|until| now < until);
        entry.full_until = Some(now + COOLDOWN_PERIOD);
        entry.recent.clear();
        !already
    }

    /// Drops what has nothing recent and nothing cooling; if that frees nothing, the entry whose
    /// last activity is oldest.
    fn make_room(&mut self, now: std::time::Instant) {
        self.by_document.retain(|_, entry| {
            entry.full_until.is_some_and(|until| now < until)
                || entry
                    .recent
                    .back()
                    .is_some_and(|last| now.saturating_duration_since(*last) <= COOLDOWN_WINDOW)
        });
        if self.by_document.len() >= COOLDOWN_MAX_DOCUMENTS {
            let oldest = self
                .by_document
                .iter()
                .min_by_key(|(_, entry)| entry.recent.back().copied().or(entry.full_until))
                .map(|(document, _)| *document);
            if let Some(document) = oldest {
                self.by_document.remove(&document);
            }
        }
    }
}

fn disagreements() -> &'static parking_lot::Mutex<DisagreementTracker> {
    static TRACKER: std::sync::LazyLock<parking_lot::Mutex<DisagreementTracker>> =
        std::sync::LazyLock::new(|| parking_lot::Mutex::new(DisagreementTracker::default()));
    &TRACKER
}

/// What one attempt of the isolated window produced.
enum WindowAttempt {
    /// The worker refused, or did not finish: the rejection is `isolated_apply_rejection`'s.
    Rejected(RefusedAttempt),
    /// The worker accepted with a result the host's projection contradicts. `from_report` is true
    /// when the worker's incremental check decided (it reported), false when the full computation
    /// did; only the first counts toward the document's cooldown.
    Diverged {
        divergence: collab_core::window_check::WindowDivergence,
        from_report: bool,
        /// The setup guard that fired in the worker of this attempt, if one did.
        setup_guard: Option<collab_core::setup_guard::Fired>,
    },
    /// The worker accepted, and the host's projection agrees with whatever it reported.
    Prepared(Box<WindowPrepared>),
}

/// One refused attempt of the isolated window with what the host knows about it, which is what the
/// answer is classified from (`refusal::classify`).
struct RefusedAttempt {
    error: collab_core::isolation::IsolatedApplyError,
    /// What the host observed of the worker: its CPU, and its decision record.
    observation: collab_core::isolation::WorkerObservation,
    /// The mode the host asked the worker for in this attempt.
    mode: collab_core::isolation::WindowMode,
    /// Whether the document was on the full window because its incremental checks kept
    /// disagreeing (per-document cooling). Set by `decide_window_with`; for the log only.
    cooling: bool,
}

/// An accepted window with everything the host derived from it.
struct WindowPrepared {
    candidate: LoroCollabEngine,
    candidate_snapshot: Vec<u8>,
    semantic: collab_core::SemanticSnapshot,
    window_cpu_us: Option<u64>,
    incremental: bool,
    /// The setup guard that fired in the worker of this attempt, if one did.
    setup_guard: Option<collab_core::setup_guard::Fired>,
}

impl WindowAttempt {
    /// The setup guard that fired in the worker of this attempt, whether the attempt was accepted,
    /// refused or killed.
    fn setup_guard(&self) -> Option<collab_core::setup_guard::Fired> {
        match self {
            Self::Rejected(refused) => refused.observation.setup_guard,
            Self::Diverged { setup_guard, .. } => *setup_guard,
            Self::Prepared(prepared) => prepared.setup_guard,
        }
    }
}

/// The error of a defect of the isolated apply path that is not a refusal of the worker: its result
/// does not load or does not project. Permanent for this update (`server_rejected`), never the
/// retryable `contention` that an unclassified internal error is reported as on the WebSocket.
fn isolated_apply_defect() -> ApiError {
    ApiError::server_rejected(SERVER_REJECTED_REASON_ISOLATED_APPLY_FAILED)
}

/// The error of a document whose accepted state cannot be read back for a write (its snapshot does
/// not decode, its tail does not re-apply, the loaded base cannot be exported): deterministic for the
/// document, so `server_rejected` with a stable reason on every attempt, never the retryable
/// `contention` that an unclassified internal error is reported as on the WebSocket.
fn base_load_defect() -> ApiError {
    ApiError::server_rejected(SERVER_REJECTED_REASON_BASE_LOAD_FAILED)
}

/// The error of an accepted window whose result the API cannot derive its stored fields from (the
/// title, the projection to JSON): deterministic for the base and the update, so `server_rejected`
/// with a stable reason on every attempt, never the retryable `contention`.
fn candidate_derivation_defect() -> ApiError {
    ApiError::server_rejected(SERVER_REJECTED_REASON_CANDIDATE_DERIVATION_FAILED)
}

/// The refusal of an update that would leave a text whose decode costs more than the per-text budget
/// (`collab_core::setup_guard::TEXT_CPU_BUDGET_NANOS`, the window's own CPU ceiling): a content limit,
/// `limit_exceeded{text_decode_cost}`, with the budget in milliseconds as its limit. Nothing is
/// applied, so the page stays writable.
const fn text_decode_cost_refusal() -> CollabError {
    let limit = collab_core::setup_guard::TEXT_CPU_BUDGET_NANOS / 1_000_000;
    CollabError::LimitExceeded {
        limit_kind: "text_decode_cost",
        limit,
        observed: limit + 1,
    }
}

/// One attempt: the isolated window in `mode`, then the host's load and projection of the document
/// it returned, compared with the worker's report. Blocking and CPU heavy (process spawn, pipe I/O,
/// load, a full projection): run it on a blocking thread, never on an async worker.
fn window_attempt(
    document_id: Uuid,
    base_snapshot: &[u8],
    update: &[u8],
    mode: collab_core::isolation::WindowMode,
) -> Result<WindowAttempt, ApiError> {
    let isolated_step = WriteStep::start("isolated_apply");
    let (isolated, observation) = apply_isolated(document_id, base_snapshot, update, mode);
    isolated_step.finish();
    // The guard is reported for every attempt whose worker opened its window, refused or killed
    // ones included: a refusal that follows a fired guard is the answer of the full window.
    if let Some(fired) = observation.setup_guard {
        note_setup_guard(document_id, fired);
    }
    let success = match isolated {
        Ok(success) => success,
        Err(error) => {
            return Ok(WindowAttempt::Rejected(RefusedAttempt {
                error,
                observation,
                mode,
                cooling: false,
            }));
        }
    };
    // Reconstructing `LoroCollabEngine` from the isolated worker's already-shape-validated result
    // is cheap and safe: the worker already bounded this document's tree depth/container
    // count/block count/text volume inside the metered window, so this load and the
    // `semantic_snapshot`/`title` reads below operate on state with a known worst-case size, not
    // on attacker-controlled input directly.
    let candidate_load_step = WriteStep::start("candidate_load");
    let candidate = LoroCollabEngine::load(&success.snapshot).map_err(|err| {
        tracing::error!(error = %err, "collab write: reload of isolated-apply result snapshot failed");
        isolated_apply_defect()
    })?;
    candidate_load_step.finish();
    // A wrong worker must not be able to commit an update whose tree ops name a parent that does
    // not exist when they run (it panics every subscribed client): the host reads the ops the
    // document gained over the base with the parent rules the window applies (the worker's import
    // already refused a placement that is cyclic in its author's version). The base's version comes
    // from the blob header, so the base is not loaded a second time.
    if let Err(err) = candidate.refuse_unresolved_tree_parents_over(base_snapshot) {
        return Ok(WindowAttempt::Rejected(RefusedAttempt {
            error: collab_core::isolation::IsolatedApplyError::Collab(err),
            observation,
            mode,
            cooling: false,
        }));
    }
    // R9-1: an update the incremental window accepted must not leave a text in the document whose
    // decode costs more than the per-text budget, or the next setup would find it and every later
    // write would be refused by the full window, which decodes it inside its ceiling. The texts of
    // the blocks the update touched are decoded here from the fresh load of the candidate, with the
    // same clock and budget as the setup. This is the decode the projection below performs anyway
    // (the texts are memoised in the candidate afterwards), measured, not an additional one; the
    // full window needs no such check because it decodes every text inside its own ceiling. The
    // measure cannot sit in the worker: its response is held to the window's 100 ms wall deadline
    // from the marker, and loading the candidate again there would spend that on large pages.
    #[cfg(test)]
    let text_budget_check = !text_budget_check_skipped_for(document_id);
    #[cfg(not(test))]
    let text_budget_check = true;
    if text_budget_check
        && success.window_report.is_some()
        && !success.touched_blocks.is_empty()
        && candidate_text_over_budget(&candidate, &success.touched_blocks, document_id)
    {
        return Ok(WindowAttempt::Rejected(RefusedAttempt {
            error: collab_core::isolation::IsolatedApplyError::Collab(text_decode_cost_refusal()),
            observation,
            mode,
            cooling: false,
        }));
    }
    let host_snapshot_step = WriteStep::start("host_semantic_snapshot");
    let semantic = candidate.semantic_snapshot().map_err(|err| {
        tracing::error!(error = %err, "collab write: semantic_snapshot failed after a successful isolated apply");
        isolated_apply_defect()
    })?;
    host_snapshot_step.finish();
    if let Err(divergence) = verify_window_report(success.window_report.as_ref(), &semantic) {
        return Ok(WindowAttempt::Diverged {
            divergence,
            from_report: success.window_report.is_some(),
            setup_guard: observation.setup_guard,
        });
    }
    Ok(WindowAttempt::Prepared(Box::new(WindowPrepared {
        candidate,
        candidate_snapshot: success.snapshot,
        semantic,
        window_cpu_us: success.window_cpu_us,
        incremental: success.window_report.is_some(),
        setup_guard: observation.setup_guard,
    })))
}

/// Decides one write's window with `attempt`, which runs the isolated window in a given mode.
///
/// The first attempt runs in `mode`, or in the full mode directly for a document that keeps
/// disagreeing (see [`DisagreementTracker`]). If the worker's result is contradicted by the host's
/// own projection of the document it returned (`verify_window_report`: an incremental report that
/// disagrees, or a full window's document that the host's projection finds over a limit), the
/// worker's word is not taken: the disagreement is counted and logged at error level, and the
/// decision is made once more by the full window. If that result is contradicted too, or the first
/// attempt was the full window already, the write is refused as `server_rejected` with the reason
/// `window_divergence` and never accepted. The retry is the one decided by the full computation, so
/// a wrong incremental check can neither commit a document the full computation would refuse nor turn into a plain failure the
/// client retries forever, and no worker result the host's projection contradicts is committed.
fn decide_window(
    ids: WindowIds,
    mode: collab_core::isolation::WindowMode,
    attempt: impl FnMut(collab_core::isolation::WindowMode) -> Result<WindowAttempt, ApiError>,
) -> Result<WindowAttempt, ApiError> {
    decide_window_with(disagreements(), ids, mode, attempt)
}

/// [`decide_window`] against a given tracker. The tracker is locked only for the instant of each
/// read or update, never across an attempt.
fn decide_window_with(
    tracker: &parking_lot::Mutex<DisagreementTracker>,
    ids: WindowIds,
    mode: collab_core::isolation::WindowMode,
    mut attempt: impl FnMut(collab_core::isolation::WindowMode) -> Result<WindowAttempt, ApiError>,
) -> Result<WindowAttempt, ApiError> {
    use collab_core::isolation::WindowMode;
    let mut cooling = tracker.lock().cooling(ids.document_id, std::time::Instant::now());
    let mut first_mode = if cooling { WindowMode::Full } else { mode };
    let mut first = attempt(first_mode)?;
    // A setup guard that fired is deterministic for the base (the allocation and the per-text budget)
    // or for the host (the CPU budget), and the next write would pay the same unmetered setup
    // again, up to the budget plus one text, before the full window that follows it. The document
    // goes on the full window for the cooldown period instead, so the next writes pay one metered
    // window each. This is not a disagreement and is not counted as one: the cooldown ends by
    // itself after the period, and a later divergence is counted from zero.
    if first_mode == WindowMode::Incremental
        && let Some(fired) = first.setup_guard()
    {
        let entered = tracker.lock().enter_full(ids.document_id, std::time::Instant::now());
        tracing::warn!(
            document_id = %ids.document_id,
            update_id = %ids.update_id,
            guard = fired.name(),
            newly_cooling = entered,
            cooldown_seconds = COOLDOWN_PERIOD.as_secs(),
            "window_setup_cooldown: the worker's setup guard fired; deciding the document's next writes by the full window directly"
        );
    }
    // The backstop of the setup guards: an incremental attempt whose setup timed out having consumed
    // its CPU budget (the guards could not stop it: one library call of a base that predates the
    // per-text guard, or any other call they do not interrupt). It is neither starvation nor a
    // defect to answer on every write: the write is decided once more with the worker told to skip
    // the facts, which is the full window and meters the decode again, and the document stays on the
    // full window for the cooldown period, so the next writes pay one window and not a timeout. The
    // answer is then the full window's: its acceptance, or its content limit.
    #[cfg(test)]
    let backstop = !mutant_is(WindowMutant::SetupBackstopSkipped);
    #[cfg(not(test))]
    let backstop = true;
    if backstop
        && first_mode == WindowMode::Incremental
        && let WindowAttempt::Rejected(refused) = &first
        && refusal::is_setup_exhausted(&refused.error, &refused.observation, setup_cpu_budget_ms())
    {
        let entered = tracker.lock().enter_full(ids.document_id, std::time::Instant::now());
        tracing::warn!(
            document_id = %ids.document_id,
            update_id = %ids.update_id,
            setup_cpu_us = refused.observation.setup_cpu_us,
            newly_cooling = entered,
            cooldown_seconds = COOLDOWN_PERIOD.as_secs(),
            "window_setup_backstop: the worker's setup timed out having used its CPU budget; deciding this write with the full window and the document's next writes by the full window directly"
        );
        cooling = true;
        first_mode = WindowMode::Full;
        first = attempt(WindowMode::Full)?;
    }
    let WindowAttempt::Diverged {
        divergence,
        from_report,
        ..
    } = first
    else {
        return Ok(first.cooling(cooling));
    };
    // Only a contradicted incremental check counts toward the cooldown. A full computation that
    // the host's projection contradicts is not a fault of the incremental check, and switching to
    // the full window would not change it: counting it would let a writer keep a large page on
    // the full window, which its CPU limit refuses, for as long as it likes.
    let entered = from_report && tracker.lock().record(ids.document_id, std::time::Instant::now());
    if entered {
        tracing::warn!(
            document_id = %ids.document_id,
            threshold = COOLDOWN_THRESHOLD,
            cooldown_seconds = COOLDOWN_PERIOD.as_secs(),
            "window_cooldown: the document's windows keep disagreeing with the host's projection; deciding its writes by the full window directly"
        );
    }
    // A full first attempt, or one that carried no report (facts absent, or a fallback), ran the
    // full computation already: a second one repeats it and diverges again, so it is refused here.
    if first_mode == WindowMode::Full || !from_report {
        log_window_divergence(&divergence, ids, DivergenceAnswer::Refuse);
        return Err(window_divergence_refusal());
    }
    log_window_divergence(&divergence, ids, DivergenceAnswer::DecideAgain);
    match attempt(WindowMode::Full)? {
        WindowAttempt::Diverged { divergence: second, .. } => {
            log_window_divergence(&second, ids, DivergenceAnswer::Refuse);
            #[cfg(test)]
            if mutant_is(WindowMutant::AcceptsSecondDivergence) {
                return Ok(WindowAttempt::Prepared(Box::new(WindowPrepared {
                    candidate: LoroCollabEngine::new_empty(1),
                    candidate_snapshot: Vec::new(),
                    semantic: collab_core::SemanticSnapshot::default(),
                    window_cpu_us: None,
                    incremental: false,
                    setup_guard: None,
                })));
            }
            Err(window_divergence_refusal())
        }
        decided => Ok(decided.cooling(cooling)),
    }
}

/// The refusal of a write whose worker result the host's projection contradicts and that no second
/// computation can change: `server_rejected{window_divergence}`, permanent (every resend is refused
/// identically), where it used to be an internal error that the WebSocket reported as the
/// retryable `contention`.
fn window_divergence_refusal() -> ApiError {
    ApiError::server_rejected(SERVER_REJECTED_REASON_WINDOW_DIVERGENCE)
}

impl WindowAttempt {
    /// Records on a refused attempt whether the document was cooling (for the log line).
    fn cooling(self, cooling: bool) -> Self {
        match self {
            Self::Rejected(refused) => Self::Rejected(RefusedAttempt { cooling, ..refused }),
            other => other,
        }
    }
}

#[cfg(test)]
mod window_oracle_tests;

/// Maps a refused isolated attempt to the rejection `hydrate_and_apply` reports.
///
/// The classification is [`refusal::classify`] (see its table); this builds the answer, counts it
/// and writes its log line (`flow::apply_refusal`):
///
/// - `Collab` -- the worker's in-band rejection, built exactly as a direct in-process call's.
/// - A resource ceiling the content reached -- `limit_exceeded` with its frozen `limit_kind`
///   (`contracts/limits-v1.md`'s "Isolated decode/apply" table), not retryable.
/// - A load refusal -- `server_draining` with the reason `apply_busy`, `write_state: not_applied`,
///   `retry_mode` and `retry_after_ms` (see [`apply_busy`]).
/// - A defect of the isolation host -- `server_rejected` with a named reason, `not_applied`.
/// - `UnsupportedPlatform` -- this build has no isolation boundary (`ADR-0014`'s platform matrix
///   is Linux). `server_rejected` with `write_state: not_applied` (nothing was decoded, so nothing
///   can have been written) and the safe classification
///   [`SERVER_REJECTED_REASON_UNSUPPORTED_PLATFORM`]: every retry would be refused identically.
fn isolated_apply_rejection(ids: WindowIds, refused: RefusedAttempt, policy: RebasePolicy) -> AcceptOutcome {
    use collab_core::isolation::IsolatedApplyError;

    let RefusedAttempt {
        error,
        observation,
        mode,
        cooling,
    } = refused;
    let stopped = refusal::Stopped::of(&error);
    if let IsolatedApplyError::HostFailure(failure) = &error {
        tracing::warn!(
            detail = failure.detail.as_str(),
            document_id = %ids.document_id,
            "collab write: isolated apply host failure"
        );
    }
    let classified = refusal::classify(error, &observation, mode, policy, setup_cpu_budget_ms());
    refusal::record(
        &refusal::AttemptLog {
            document_id: ids.document_id,
            update_id: Some(ids.update_id),
            base_head_seq: Some(ids.base_head_seq),
            requested: mode,
            cooling,
            observation: &observation,
        },
        stopped,
        &classified,
    );
    let update_id = ids.update_id;
    let document_id = ids.document_id;
    match classified {
        refusal::Refusal::Collab(err) => {
            if matches!(&err, CollabError::OperationFailed { reason } if reason == collab_core::window_check::ID_REWRITE_REASON)
            {
                tracing::warn!(
                    document_id = %document_id,
                    update_id = %update_id,
                    reason = collab_core::window_check::ID_REWRITE_REASON,
                    "collab write: refused, the update writes the logical id of a node that already exists"
                );
            }
            if let CollabError::OperationFailed { reason } = &err
                && collab_core::tree_refs::is_tree_reference_reason(reason)
            {
                tracing::warn!(
                    document_id = %document_id,
                    update_id = %update_id,
                    reason = reason.as_str(),
                    "collab write: refused, the update names a tree parent that does not exist when the op runs or moves a node below itself"
                );
            }
            reject_from_collab_error(Some(update_id), &err)
        }
        refusal::Refusal::Content { limit_kind, limit } => reject_from_collab_error(
            Some(update_id),
            &CollabError::LimitExceeded {
                limit_kind,
                limit,
                observed: limit + 1,
            },
        ),
        refusal::Refusal::Busy {
            cause,
            mode,
            retry_after_ms,
        } => apply_busy(update_id, cause, mode, retry_after_ms),
        refusal::Refusal::Defect { reason } => server_rejected(Some(update_id), reason, WriteState::NotApplied),
        refusal::Refusal::Unsupported { os } => {
            tracing::error!(
                os,
                document_id = %document_id,
                "collab write: refused, the isolated-apply boundary requires Linux (ADR-0014)"
            );
            server_rejected(
                Some(update_id),
                SERVER_REJECTED_REASON_UNSUPPORTED_PLATFORM,
                WriteState::NotApplied,
            )
        }
    }
}

pub(crate) enum HydrateOutcome {
    Prepared(Box<Prepared>),
    Rejected(AcceptOutcome),
}

/// A document base resolved at one observed database head: the head itself, the exact snapshot
/// bytes of the state that head names and, when asked for, a private engine at that state.
///
/// It is valid for exactly the head it carries and is never kept across calls: every caller
/// resolves it afresh from a head it has just read, so there is nothing to go stale.
pub(crate) struct ResolvedBase {
    observed: ObservedHead,
    snapshot_bytes: Arc<Vec<u8>>,
    /// An independent engine at the base's state, for a caller that builds an update on it.
    engine: Option<LoroCollabEngine>,
}

/// What [`resolve_base`] produced. One short-lived value per call, so the size of the ready
/// variant (it carries an engine) is not worth a heap allocation.
#[allow(clippy::large_enum_variant)]
enum BaseOutcome {
    Ready(ResolvedBase),
    Rejected(AcceptOutcome),
}

/// Test-only switch that makes one document behave as if the warm cache did not exist: never
/// read, never seeded. The forced cold path of the differential tests and the negative control of
/// the counting tests.
#[cfg(test)]
pub(crate) mod cold_cache {
    use super::{LazyLock, Mutex, Uuid};
    use std::collections::HashSet;

    static DOCUMENTS: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

    pub fn enable(document_id: Uuid) {
        DOCUMENTS.lock().insert(document_id);
    }

    pub(super) fn is_enabled(document_id: Uuid) -> bool {
        DOCUMENTS.lock().contains(&document_id)
    }
}

#[cfg(test)]
fn cache_disabled(document_id: Uuid) -> bool {
    cold_cache::is_enabled(document_id)
}

#[cfg(not(test))]
const fn cache_disabled(_document_id: Uuid) -> bool {
    false
}

/// Test-only per-document counters of the expensive base steps, so a test can state how many full
/// loads from the database and snapshot exports N writes cost. Keyed by document id: tests in one
/// process use distinct documents.
#[cfg(test)]
pub(crate) mod base_counters {
    use super::{LazyLock, Mutex};
    use std::collections::HashMap;
    use uuid::Uuid;

    #[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Counts {
        pub database_loads: usize,
        pub snapshot_exports: usize,
    }

    static COUNTS: LazyLock<Mutex<HashMap<Uuid, Counts>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

    pub fn database_load(document_id: Uuid) {
        COUNTS.lock().entry(document_id).or_default().database_loads += 1;
    }

    pub fn snapshot_export(document_id: Uuid) {
        COUNTS.lock().entry(document_id).or_default().snapshot_exports += 1;
    }

    pub fn of(document_id: Uuid) -> Counts {
        COUNTS.lock().get(&document_id).copied().unwrap_or_default()
    }
}

/// Reads the observed database head and applies the two refusals that depend only on it: no such
/// document, and the caller's optimistic-concurrency `expected_frontier`.
async fn observe_head(
    db: &DatabaseConnection,
    document_id: Uuid,
    update_id: Uuid,
    expected_frontier: Option<&[u8]>,
) -> Result<Result<ObservedHead, AcceptOutcome>, ApiError> {
    let observed_head_step = WriteStep::start("read_observed_head");
    let Some(observed) = read_observed_head(db, document_id).await? else {
        return Ok(Err(rejected(
            RejectedCode::NotFound,
            false,
            Some(update_id),
            WriteState::NotApplied,
        )));
    };
    observed_head_step.finish();

    // Optimistic-concurrency guard (`UpdateRequest::expected_frontier`'s doc comment): checked
    // against the *observed* head on every hydrate/rebase attempt, never a value read once
    // before the coordinator permit or before a rebase — so a caller cannot straddle a concurrent
    // commit the way a single pre-check would.
    // Compared as version vectors: the observed head may be stored in a legacy byte order while
    // the caller's expectation came from a canonical rebuild of the same version.
    if let Some(expected) = expected_frontier
        && !crate::flow::frontier::client_matches(expected, &observed.head_frontier)?
    {
        return Ok(Err(AcceptOutcome::Rejected(Rejected {
            update_id: Some(update_id),
            code: RejectedCode::StaleFrontier,
            recoverable: true,
            // The optimistic-concurrency guard refuses on the *observed* head, before this
            // request has opened a transaction: exactly the `{recoverable:true}` case the
            // contract cites as needing to be distinguishable from `contention`.
            write_state: WriteState::NotApplied,
            details: None,
            current_seq: Some(observed.head_seq),
            current_frontier: Some(observed.head_frontier),
        })));
    }
    Ok(Ok(observed))
}

/// Resolves the base bytes (and, when `want_engine`, a private engine) for `observed`: from the
/// warm cache when its entry has exactly this head, otherwise from the database (snapshot row plus
/// the whole tail), seeding the cache with what it loaded.
///
/// The cache is only an optimisation of reading the same committed state. Its key is the observed
/// head sequence, frontier and format version (see [`HeadKey`]); anything else is a miss and a
/// load from the database. A bootstrap failure is returned as `Err` unchanged.
async fn resolve_base(
    db: &DatabaseConnection,
    cache: &WarmCache,
    document_id: Uuid,
    update_id: Uuid,
    observed: ObservedHead,
    want_engine: bool,
) -> Result<BaseOutcome, ApiError> {
    let base_load_step = WriteStep::start("base_load");
    let key = HeadKey {
        head_seq: observed.head_seq,
        frontier: &observed.head_frontier,
        format_version: &observed.format_version,
    };
    let use_cache = !cache_disabled(document_id);
    let checkout = match if use_cache {
        cache.checkout(document_id, &key, want_engine)
    } else {
        Ok(None)
    } {
        Ok(checkout) => checkout,
        Err(err) => {
            return Ok(BaseOutcome::Rejected(AcceptOutcome::Rejected(
                match reject_from_collab_error(Some(update_id), &err) {
                    AcceptOutcome::Rejected(rejected) => rejected,
                    AcceptOutcome::Accepted(_) => return Err(ApiError::internal()),
                },
            )));
        }
    };

    if let Some(hit) = checkout {
        base_load_step.finish();
        let mut engine = hit.engine;
        let snapshot_bytes = if let Some(bytes) = hit.base_bytes {
            bytes
        } else {
            // A hit without cached bytes (an entry another path seeded): export once and keep the
            // bytes on the entry, for as long as it still has this exact head.
            let Some(source) = engine.as_ref() else {
                return Err(ApiError::internal());
            };
            let bytes = Arc::new(export_base_snapshot(source, document_id)?);
            cache.attach_base_bytes(document_id, &key, bytes.clone());
            bytes
        };
        if !want_engine {
            engine = None;
        }
        return Ok(BaseOutcome::Ready(ResolvedBase {
            observed,
            snapshot_bytes,
            engine,
        }));
    }

    #[cfg(test)]
    base_counters::database_load(document_id);
    let boot = bootstrap::load(db, document_id).await?;
    // `observe_head` and `bootstrap::load` are two reads: another process can commit between
    // them. The loaded state then belongs to a newer head than the one `observed` names, and
    // caching it under `observed`'s key would serve a state the key does not describe. Such a
    // load is used for this one write (the locked phase rebases it against the database) and
    // never cached. Compared bytewise, like the cache key itself: a difference can only cost a
    // cache seed, never produce a false match.
    let loaded_head_is_observed = boot.head_seq == observed.head_seq
        && boot.format_version == observed.format_version
        && boot.head_frontier == observed.head_frontier;
    let mut engine = LoroCollabEngine::load(&boot.snapshot).map_err(|err| {
        tracing::error!(error = %err, "collab write: bootstrap snapshot failed to decode");
        base_load_defect()
    })?;
    for tail in &boot.tail_updates {
        engine.import_update(&tail.bytes).map_err(|err| {
            tracing::error!(error = %err, "collab write: bootstrap tail update failed to re-apply");
            base_load_defect()
        })?;
    }
    base_load_step.finish();

    let snapshot_bytes = Arc::new(export_base_snapshot(&engine, document_id)?);
    // Seed the observed-head base into the cache so a hot document's next write hits it even
    // after this one started from a miss. A caller that wants no engine donates its own.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let decoded_bytes_hint = snapshot_bytes.len() as u64;
    let seed_cache_step = WriteStep::start("seed_cache_fork");
    let seed = |engine: LoroCollabEngine| {
        // Never replaces an entry that is already ahead of this head: a build that loaded outside
        // the document permit must not undo a commit that landed while it loaded.
        cache.seed_with_base(
            document_id,
            engine,
            observed.format_version.clone(),
            observed.head_seq,
            observed.head_frontier.clone(),
            decoded_bytes_hint,
            Some(snapshot_bytes.clone()),
        );
    };
    let working = if !use_cache || !loaded_head_is_observed {
        Some(engine)
    } else if want_engine {
        if let Ok(forked) = engine.fork() {
            seed(forked);
        }
        Some(engine)
    } else {
        seed(engine);
        None
    };
    seed_cache_step.finish();
    Ok(BaseOutcome::Ready(ResolvedBase {
        observed,
        snapshot_bytes,
        engine: working,
    }))
}

fn export_base_snapshot(engine: &LoroCollabEngine, document_id: Uuid) -> Result<Vec<u8>, ApiError> {
    #[cfg(test)]
    base_counters::snapshot_export(document_id);
    #[cfg(not(test))]
    let _ = document_id;
    let export_base_step = WriteStep::start("export_base_snapshot");
    let bytes = engine.export_snapshot().map_err(|err| {
        tracing::error!(error = %err, "collab write: base engine export_snapshot failed before isolated apply");
        base_load_defect()
    })?;
    export_base_step.finish();
    Ok(bytes)
}

/// Reads the observed head and hands a caller that builds an update (the REST content command) a
/// private engine at exactly that head: forked from the warm cache when its entry has the head,
/// otherwise loaded from the database (seeding the cache). The caller holds no coordinator permit
/// and builds in parallel with other writers of the document; the update it then submits through
/// [`accept_update`] is applied to whatever the head is by then (the CRDT merges it), after the
/// head re-read in [`hydrate_and_apply`] and under the locked phase's `FOR UPDATE` comparison.
///
/// A refusal that depends only on the head (no such document, a stale `expected_frontier`) comes
/// back as `Ok(Err(..))` and nothing is built.
///
/// # Errors
/// A database failure, or a bootstrap failure, unchanged.
pub(crate) async fn prepare_build_engine(
    db: &DatabaseConnection,
    cache: &WarmCache,
    document_id: Uuid,
    update_id: Uuid,
    expected_frontier: Option<&[u8]>,
) -> Result<Result<LoroCollabEngine, AcceptOutcome>, ApiError> {
    let observed = match observe_head(db, document_id, update_id, expected_frontier).await? {
        Ok(observed) => observed,
        Err(outcome) => return Ok(Err(outcome)),
    };
    match resolve_base(db, cache, document_id, update_id, observed, true).await? {
        BaseOutcome::Ready(ResolvedBase {
            engine: Some(engine), ..
        }) => Ok(Ok(engine)),
        BaseOutcome::Ready(ResolvedBase { engine: None, .. }) => Err(ApiError::internal()),
        BaseOutcome::Rejected(outcome) => Ok(Err(outcome)),
    }
}

/// The window mode the configuration asks for: `[flow] incremental_window` (experimental, off by
/// default) makes it [`WindowMode::Incremental`]; otherwise every window is the full computation,
/// which is what the worker did before the incremental window existed.
fn configured_window_mode() -> collab_core::isolation::WindowMode {
    if crate::config::incremental_window() {
        collab_core::isolation::WindowMode::Incremental
    } else {
        collab_core::isolation::WindowMode::Full
    }
}

/// The configured CPU budget of the worker's setup (`[flow] setup_cpu_budget_ms`), in milliseconds.
fn setup_cpu_budget_ms() -> u64 {
    crate::config::runtime().flow.setup_cpu_budget_ms
}

/// The isolated apply of `update` onto `base`, with the host's observation of the worker.
/// Production always runs the real worker. Under `cfg(test)` a document a test registered with
/// [`scripted_attempts::enable`] gets its scripted answers first, and one registered with
/// [`in_process_apply::enable`] is applied in this process instead (the worker's own sequence:
/// `import_client_update`, `semantic_snapshot`, `check_snapshot`, `export_snapshot`, without the
/// process boundary and its resource ceilings), so tests of the base and cache handling run on every
/// platform; every other document, and every existing test, still goes through the worker.
// Not `const` on every target: the worker host is Linux-only and a stub elsewhere.
#[allow(clippy::missing_const_for_fn)]
fn apply_isolated(
    document_id: Uuid,
    base: &[u8],
    update: &[u8],
    mode: collab_core::isolation::WindowMode,
) -> (
    Result<collab_core::isolation::IsolatedApplySuccess, collab_core::isolation::IsolatedApplyError>,
    collab_core::isolation::WorkerObservation,
) {
    #[cfg(test)]
    if let Some(scripted) = scripted_attempts::next(document_id, mode) {
        return match scripted {
            scripted_attempts::Scripted::Refuse(error, observation) => (Err(error), observation),
            scripted_attempts::Scripted::Applied(success) => {
                (Ok(*success), collab_core::isolation::WorkerObservation::default())
            }
            scripted_attempts::Scripted::InProcess => (
                in_process_apply::apply(base, update),
                collab_core::isolation::WorkerObservation::default(),
            ),
            #[allow(clippy::panic)]
            scripted_attempts::Scripted::Panic => panic!("scripted panic in the isolated window"),
            scripted_attempts::Scripted::InProcessReporting(report) => (
                in_process_apply::apply(base, update).map(|success| collab_core::isolation::IsolatedApplySuccess {
                    window_report: Some(report),
                    ..success
                }),
                collab_core::isolation::WorkerObservation::default(),
            ),
        };
    }
    #[cfg(test)]
    if in_process_apply::is_enabled(document_id) {
        return (
            in_process_apply::apply(base, update),
            collab_core::isolation::WorkerObservation::default(),
        );
    }
    #[cfg(all(test, target_os = "linux"))]
    if let Some(inject) = injected_window_burn_for(document_id, base) {
        return collab_core::isolation::isolated_apply_injected_observed(
            base,
            update,
            mode,
            setup_cpu_budget_ms(),
            &inject,
        );
    }
    #[cfg(not(test))]
    let _ = document_id;
    collab_core::isolation::isolated_apply_with_observed(base, update, mode, setup_cpu_budget_ms())
}

/// The worker's synthetic workload for a window on `base`, for a document registered in
/// [`TEXT_COST_METERS`] whose text is over its decode budget at the registered rate: a burn of twice
/// the window's CPU ceiling. It is what the full window does to a page whose text costs more than
/// its ceiling to decode, made exact: the real decode of the few marks such a test writes costs next
/// to nothing, and the page that the measure keeps out of the document must not depend on how fast
/// the machine decodes. The debug build of the worker runs the burn in its metered window, where the
/// real ceiling kills it. Test builds on Linux only.
#[cfg(all(test, target_os = "linux"))]
fn injected_window_burn_for(document_id: Uuid, base: &[u8]) -> Option<String> {
    let meter = text_cost_meter_for(document_id)?;
    let doc = loro::LoroDoc::new();
    doc.import(base).ok()?;
    (meter.text_nanos(doc.len_ops()) > collab_core::setup_guard::TEXT_CPU_BUDGET_NANOS).then(|| {
        format!(
            "cpu_burn_micros={}",
            collab_core::isolation::DECODE_APPLY_CPU_MS_MAX * 2_000
        )
    })
}

/// Scripted answers of the isolated apply for the tests of the write path: each attempt on a
/// registered document takes the next entry, so a test can make the first attempt a refusal with a
/// chosen observation (a starved wall kill, a CPU kill after a `NotSequential` decision, ...) and
/// the next one an acceptance. Once the script is used up the document is applied in process.
#[cfg(test)]
pub(crate) mod scripted_attempts;

#[cfg(test)]
pub(crate) mod in_process_apply {
    use super::{LazyLock, Mutex, Uuid};
    use collab_core::isolation::{IsolatedApplyError, IsolatedApplySuccess};
    use collab_core::{CollabEngine, CollabError, LoroCollabEngine};
    use std::collections::HashSet;

    static DOCUMENTS: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

    pub fn enable(document_id: Uuid) {
        DOCUMENTS.lock().insert(document_id);
    }

    pub(super) fn is_enabled(document_id: Uuid) -> bool {
        DOCUMENTS.lock().contains(&document_id)
    }

    /// The window mode is not passed: this applies the worker's full sequence and reports no
    /// incremental result, so a test that enables it never exercises the report path. Tests of the
    /// decision itself go through `decide_window` with a given attempt.
    pub(super) fn apply(base: &[u8], update: &[u8]) -> Result<IsolatedApplySuccess, IsolatedApplyError> {
        let mut engine = LoroCollabEngine::load(base).map_err(IsolatedApplyError::Collab)?;
        // The entry point the worker calls (`isolated_apply_worker::decode_apply_and_check`), so
        // a causally incomplete update or a shadow root is refused here exactly as there.
        engine
            .import_client_update(update)
            .map_err(IsolatedApplyError::Collab)?;
        let snapshot = engine.semantic_snapshot().map_err(IsolatedApplyError::Collab)?;
        collab_core::limits::check_snapshot(&snapshot, &collab_core::DocumentLimits::default())
            .map_err(|violation| IsolatedApplyError::Collab(CollabError::from(violation)))?;
        let snapshot = engine.export_snapshot().map_err(IsolatedApplyError::Collab)?;
        Ok(IsolatedApplySuccess {
            snapshot,
            window_cpu_us: None,
            window_report: None,
            touched_blocks: Vec::new(),
        })
    }
}

/// [`hydrate_and_apply_with_policy`] for a caller that cannot follow a `rebase` answer
/// ([`RebasePolicy::None`]): everything that is not the WebSocket `update` frame or the REST content
/// command. A resend of such a write is the same bytes against whatever the head is, so a refusal
/// that would need a sequential update is the content answer, and a load refusal is `resend`.
pub(crate) async fn hydrate_and_apply(
    db: &DatabaseConnection,
    cache: &WarmCache,
    document_id: Uuid,
    update_id: Uuid,
    bytes: &[u8],
    expected_frontier: Option<&[u8]>,
) -> Result<HydrateOutcome, ApiError> {
    hydrate_and_apply_with_policy(
        db,
        cache,
        document_id,
        update_id,
        bytes,
        expected_frontier,
        RebasePolicy::None,
    )
    .await
}

pub(crate) async fn hydrate_and_apply_with_policy(
    db: &DatabaseConnection,
    cache: &WarmCache,
    document_id: Uuid,
    update_id: Uuid,
    bytes: &[u8],
    expected_frontier: Option<&[u8]>,
    rebase_policy: RebasePolicy,
) -> Result<HydrateOutcome, ApiError> {
    let observed = match observe_head(db, document_id, update_id, expected_frontier).await? {
        Ok(observed) => observed,
        Err(outcome) => return Ok(HydrateOutcome::Rejected(outcome)),
    };

    let (observed, base_snapshot_bytes) = match resolve_base(db, cache, document_id, update_id, observed, false).await {
        Ok(BaseOutcome::Ready(base)) => (base.observed, base.snapshot_bytes),
        Ok(BaseOutcome::Rejected(outcome)) => return Ok(HydrateOutcome::Rejected(outcome)),
        Err(err) if err.kind() == ApiErrorKind::ResyncRequired => {
            return Ok(HydrateOutcome::Rejected(rejected(
                RejectedCode::ResyncRequired,
                true,
                Some(update_id),
                WriteState::NotApplied,
            )));
        }
        Err(other) => return Err(other),
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let decoded_bytes_hint = base_snapshot_bytes.len() as u64;

    // `ADR-0010`'s write algorithm: decode -> limit -> diff -> policy -> projection prepare, all
    // outside any lock and before the DB transaction begins. Unlike `hydrate_and_apply`'s
    // predecessor (which called `LoroCollabEngine::import_update`/`semantic_snapshot`/
    // `collab_core::limits::check_snapshot` directly, in-process, with no resource ceiling
    // enforced at all), decode, apply, and shape validation now happen inside
    // [`collab_core::isolation::isolated_apply`] -- a freshly spawned, CPU/wall/memory-ceilinged
    // worker process (`ADR-0014`, `contracts/limits-v1.md`'s "Isolated decode/apply" table; see
    // `crates/collab-core/src/isolation/host.rs`'s module doc for the full design). It performs
    // the identical `import_update` + `semantic_snapshot` + `check_snapshot` sequence this
    // function used to run directly, and returns either the resulting document snapshot or the
    // same `CollabError` shape a direct in-process call would have produced; only the resource
    // ceilings (CPU/wall/memory) are new outcomes, mapped below to the matching `limit_kind`.
    //
    // `spawn_blocking`: `isolated_apply` performs blocking process spawn/pipe I/O/`wait`
    // synchronously, which must never run directly on a Tokio worker thread.
    let update_bytes_owned = bytes.to_vec();
    let ids = WindowIds {
        document_id,
        update_id,
        base_head_seq: observed.head_seq,
    };
    let mode = configured_window_mode();
    // The whole decision runs on one blocking thread: the isolated window, the load and projection
    // of the document it returns, the comparison with the worker's report and, if they disagree,
    // the second decision by the full window (see `decide_window`).
    let window = tokio::task::spawn_blocking(move || {
        decide_window(ids, mode, |mode| {
            window_attempt(document_id, &base_snapshot_bytes, &update_bytes_owned, mode)
        })
    })
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "collab write: isolated apply task panicked or was cancelled");
        isolated_apply_defect()
    })??;

    let WindowPrepared {
        candidate,
        candidate_snapshot,
        semantic,
        window_cpu_us,
        incremental,
        setup_guard: _,
    } = match window {
        WindowAttempt::Prepared(window) => *window,
        WindowAttempt::Rejected(refused) => {
            return Ok(HydrateOutcome::Rejected(isolated_apply_rejection(
                ids,
                refused,
                rebase_policy,
            )));
        }
        // `decide_window` retries a divergence with the full window and never returns one.
        WindowAttempt::Diverged { .. } => return Err(window_divergence_refusal()),
    };
    tracing::debug!(
        window_cpu_us,
        base_bytes = decoded_bytes_hint,
        update_bytes = bytes.len(),
        incremental_window = incremental,
        "flow write isolated window"
    );
    let after_frontier = candidate.frontier().as_bytes().to_vec();

    let title = candidate.title().map_err(|err| {
        tracing::error!(error = %err, "collab write: title read failed after a successful isolated apply");
        candidate_derivation_defect()
    })?;
    let registry_prepare_step = WriteStep::start("registry_prepare");
    let logical_blocks = crate::flow::block_registry::prepare(&semantic)?;
    registry_prepare_step.finish();
    let references_step = WriteStep::start("typed_references");
    let asset_references = crate::flow::body_assets::typed_references(&semantic)?;
    let child_references = crate::flow::child_pages::typed_references(&semantic)?;
    references_step.finish();
    let projection_step = WriteStep::start("projection_json_and_text");
    let state_json = projection::state_json(&semantic).map_err(|err| {
        tracing::error!(error = %err, "collab write: state_json failed after a successful isolated apply");
        candidate_derivation_defect()
    })?;
    let plain_text = projection::plain_text(&semantic);
    projection_step.finish();
    let content_hash_hex = content_hash(bytes);

    Ok(HydrateOutcome::Prepared(Box::new(Prepared {
        observed,
        candidate,
        candidate_snapshot: Arc::new(candidate_snapshot),
        after_frontier,
        content_hash_hex,
        title,
        state_json,
        plain_text,
        decoded_bytes_hint,
        asset_references,
        child_references,
        logical_blocks,
    })))
}

/// What one attempt at the locked phase concluded, *and* what it can prove about the document's
/// canonical state — `collab-protocol-v1.md`'s required `rejected.write_state` is derived from
/// this enum, never guessed at the call site.
enum LockedOutcome {
    Committed(Accepted),
    /// `authz_epoch` moved past `checked_epoch`: rolled back, nothing written.
    EpochMismatch,
    /// The transaction was never opened, or was opened and explicitly rolled back before `COMMIT`
    /// was ever issued. The document provably still holds its pre-write head. The `&'static str`
    /// is the reason, for the `contention` log line and nothing else.
    NotApplied(&'static str),
    /// `COMMIT` itself returned an error. `PostgreSQL` may or may not have made this write durable —
    /// the one place in this module that cannot answer the contract's question, and therefore the
    /// only producer of [`WriteState::Unknown`].
    CommitUnknown,
    /// The staging phase hit a database error that **retrying cannot fix** — a constraint
    /// violation, a data exception, a schema error (`ApiError::is_deterministic_database_failure`).
    /// Rolled back, nothing written, and deliberately *not* a [`Self::NotApplied`]: that variant
    /// feeds the bounded-rebase loop, and a deterministic refusal must leave the loop at once
    /// rather than be spent `MAX_REBASE_ATTEMPTS` times and then dressed up as `contention`.
    ///
    /// Carries no payload: the driver's error is logged where it is classified
    /// ([`run_locked_phase`]) and must not travel any further, because the only thing left to do
    /// with it is put it on a wire that `error-mapping-v1.md` forbids echoing it onto.
    DeterministicRefusal,
    /// The staging phase refused this update for a domain reason (a typed `ApiError` other than
    /// `server_draining`): a policy refusal on a child reference, an
    /// invalid registry input. Rolled back, nothing written. Like [`Self::DeterministicRefusal`],
    /// it leaves the bounded-rebase loop at once and carries its real cause to the caller, because
    /// the head is fixed under the row lock and the same refusal would repeat on every attempt.
    Refused(ApiError),
}

/// A refusal the staging logic decided, as opposed to a database or internal failure that a
/// fresh attempt might not repeat. Only those two (and `server_draining`) keep the retry
/// behaviour.
const fn is_domain_refusal(err: &ApiError) -> bool {
    !err.is_database_failure() && !err.is_internal_failure() && !matches!(err.kind(), ApiErrorKind::ServerDraining(_))
}

/// What [`stage_locked_writes`] concluded, before `COMMIT` is issued.
pub(crate) enum StagedOutcome {
    Ready(StagedWrite),
    /// The locked head moved past the head this update was prepared against.
    Rebase,
    EpochMismatch,
}

/// The values [`run_locked_phase`] needs from the staged writes once `COMMIT` succeeds.
pub(crate) struct StagedWrite {
    pub(crate) event_id: Uuid,
    pub(crate) new_head_seq: i64,
    pub(crate) after_frontier: Vec<u8>,
}

/// Everything between `begin` and `commit`, exclusive of both. No engine call, no cache call, no
/// network I/O, no `.await` on anything but the database itself.
///
/// Split out of [`run_locked_phase`] so the wall-clock budget can wrap *these* statements without
/// wrapping `COMMIT` — see that function for why that distinction is the whole point.
async fn stage_locked_writes(
    tx: &DatabaseTransaction,
    request: &UpdateRequest,
    prepared: &Prepared,
    dispatch_max_attempts: i32,
    registration: RegistrationAllowance,
) -> Result<StagedOutcome, ApiError> {
    set_locked_phase_statement_budgets(tx, 1).await?;

    // [layer 1] the commit-time epoch fence, held to commit. Only a genuine epoch mismatch
    // (the fence's `policy_rejected` -- `authz_epoch` really did move past `checked_epoch`) means the
    // caller's permission is stale and must come back as a permanent, non-recoverable
    // `PolicyRejected`. Any other error here (a `lock_timeout`/`statement_timeout` hit while
    // waiting on the `FOR SHARE`, a dropped connection, ...) says nothing about authorization at
    // all -- it must propagate as a real `Err` so the caller's existing rebase/contention retry
    // handles it, exactly like every other database error in this function already does.
    // Conflating the two used to report ordinary transient contention as a false, permanent
    // policy rejection (never retried, since `EpochMismatch` is a terminal branch below).
    match fence_epoch_for_share(tx, request.workspace_id, request.checked_epoch).await {
        Ok(()) => {}
        Err(err) if err.kind() == ApiErrorKind::PolicyRejected => return Ok(StagedOutcome::EpochMismatch),
        Err(err) => return Err(err),
    }

    stage_one_document(tx, request, prepared, dispatch_max_attempts, registration).await
}

/// `limits-v1.md`'s `document_lock_wait_ms_max` / `document_lock_hold_ms_max`, applied
/// server-side to every statement of a locked phase. `ADR-0018` LB-1 assigns 100 ms to each
/// contended document, while LB-2 keeps the row-lock deadline 20 ms below that statement budget
/// so a wait timeout cannot race a generic statement timeout.
///
/// # Errors
/// Propagates a database failure.
pub(crate) async fn set_locked_phase_statement_budgets(
    tx: &DatabaseTransaction,
    contended_document_count: usize,
) -> Result<(), ApiError> {
    let statement_timeout_ms = super::limits::document_lock_statement_timeout_ms(contended_document_count);
    let lock_timeout_ms = super::limits::document_lock_timeout_ms(contended_document_count);
    debug_assert!(lock_timeout_ms < statement_timeout_ms);
    tx.execute_unprepared(&format!("SET LOCAL lock_timeout = '{lock_timeout_ms}ms'"))
        .await?;
    tx.execute_unprepared(&format!("SET LOCAL statement_timeout = '{statement_timeout_ms}ms'"))
        .await?;
    Ok(())
}

/// Advances **one** existing document's canonical head inside an already-open, already-fenced
/// transaction: `SELECT ... FOR UPDATE` the `collab_documents` row, re-verify the head this update
/// was prepared against, allocate `head_seq + 1`, and write the `flow.content.accepted` event, the
/// `collab_updates` row, the new head, and the projection.
///
/// Factored out of [`stage_locked_writes`] so `flow::move_object` advances a navigator head
/// through the *identical* statements a content write does, rather than a second, parallel
/// implementation that could drift on seq allocation, byte/update accounting, or projection
/// freshness. The caller owns everything above this level: the epoch fence, the `ADR-0013` §2.1
/// document lock **order**, and the decision to commit or roll back.
///
/// `request.origin` is stamped on `collab_updates.origin_surface` and on the event's
/// `source`/`correlation_id`/`causation_id`. It is the *caller's* declaration
/// (`UpdateRequest::origin`), never decided here: this function has no way to know whether it is
/// serving a WebSocket frame, a REST command, an MCP tool call or a CLI invocation, and guessing
/// is how an audit stream ends up recording every surface as one.
///
/// # Errors
/// Propagates a database failure. A head that moved past the prepared head is
/// [`StagedOutcome::Rebase`], not an error.
pub(crate) async fn stage_one_document(
    tx: &DatabaseTransaction,
    request: &UpdateRequest,
    prepared: &Prepared,
    dispatch_max_attempts: i32,
    registration: RegistrationAllowance,
) -> Result<StagedOutcome, ApiError> {
    #[derive(FromQueryResult)]
    struct LockedHead {
        head_seq: i64,
        byte_count: i64,
        update_count: i64,
    }
    let locked = LockedHead::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT head_seq, byte_count, update_count FROM collab_documents WHERE id = $1 FOR UPDATE",
        vec![request.document_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(ApiError::internal)?;

    if locked.head_seq != prepared.observed.head_seq {
        return Ok(StagedOutcome::Rebase);
    }

    let new_head_seq = locked.head_seq + 1;
    let before_frontier = prepared.observed.head_frontier.clone();
    let after_frontier = prepared.after_frontier.clone();

    #[allow(clippy::cast_possible_wrap)]
    let new_byte_count = locked.byte_count + request.bytes.len() as i64;
    let new_update_count = locked.update_count + 1;
    let actor_id = crate::flow::command::actor_user_id(request.actor_id, request.actor_is_bot);
    let event_id = Uuid::new_v4();
    let dispatch_id = Uuid::new_v4();
    let event_payload = serde_json::json!({
        "object_id": prepared.observed.object_id,
        "document_id": request.document_id,
        "accepted_seq": new_head_seq,
        "projection_seq": new_head_seq,
        "changed_block_ids": Vec::<Uuid>::new(),
    });
    let event_metadata = serde_json::json!({
        "message": request.message,
        "before_frontier": encode_bytes(&before_frontier),
        "after_frontier": encode_bytes(&after_frontier),
        // Audit metadata is deliberately a structural summary, never document content.
        "semantic_summary": { "action": "content_update" },
    });

    #[derive(FromQueryResult)]
    struct AcceptedEventRow {
        event_id: Uuid,
    }

    // Once the head row is locked, all five canonical writes are one fixed PostgreSQL statement.
    // The old implementation awaited business_events, event_dispatch, collab_updates, the head
    // update, and the projection update separately. Those round trips were tiny in isolation but
    // sat inside the single-document coordinator, so 50 clients multiplied them into hundreds of
    // milliseconds of queueing. The data-modifying CTE keeps the same transaction and constraints;
    // dependencies flow through RETURNING rows, and any failing branch aborts the whole statement.
    let cte_step = WriteStep::start("locked_write_cte");
    let accepted_event = AcceptedEventRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            WITH inserted_event AS (
                INSERT INTO business_events (
                    id, workspace_id, project_id, event_type, aggregate_type, aggregate_id,
                    actor_id, source, payload, metadata, correlation_id, causation_id,
                    idempotency_key, created_at
                )
                VALUES ($23, $16, NULL, 'flow.content.accepted', 'flow_document', $1::text,
                        $9, $17, $18, $19, $20, $21, $22, now())
                ON CONFLICT (workspace_id, idempotency_key)
                    WHERE idempotency_key IS NOT NULL DO NOTHING
                RETURNING id
            ), event_row AS (
                SELECT id FROM inserted_event
                UNION ALL
                SELECT id FROM business_events
                 WHERE workspace_id = $16 AND idempotency_key = $22
                   AND NOT EXISTS (SELECT 1 FROM inserted_event)
                LIMIT 1
            ), inserted_dispatch AS (
                INSERT INTO event_dispatch
                    (id, event_id, workspace_id, event_type, document_id, accepted_seq, max_attempts)
                SELECT $24, id, $16, 'flow.content.accepted', $1, $2, $25 FROM inserted_event
                RETURNING event_id
            ), inserted_update AS (
                INSERT INTO collab_updates
                    (document_id, seq, update_id, content_hash, idempotency_key,
                     before_frontier, after_frontier, bytes, actor_id, origin_surface,
                     origin_client_id, projection_seq, event_id)
                SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $11, $10, $2, id
                  FROM event_row
                RETURNING event_id
            ), updated_document AS (
                UPDATE collab_documents
                   SET head_seq = $2, head_frontier = $7, byte_count = $26,
                       update_count = $27, updated_at = now()
                 WHERE id = $1
                RETURNING id
            ), updated_projection AS (
                UPDATE flow_object_projections
                   SET document_seq = $2, document_frontier = $7, title = $13,
                       state = $14, plain_text = $15, updated_at = now()
                 WHERE object_id = $12
                RETURNING object_id
            )
            SELECT iu.event_id
              FROM inserted_update iu
              CROSS JOIN updated_document
              CROSS JOIN updated_projection
        ",
        vec![
            request.document_id.into(),
            new_head_seq.into(),
            request.update_id.into(),
            prepared.content_hash_hex.clone().into(),
            request.idempotency_key.clone().into(),
            before_frontier.into(),
            after_frontier.clone().into(),
            request.bytes.clone().into(),
            actor_id.into(),
            request.origin_client_id.clone().into(),
            request.origin.surface().as_wire().into(),
            prepared.observed.object_id.into(),
            prepared.title.clone().into(),
            prepared.state_json.clone().into(),
            prepared.plain_text.clone().into(),
            request.workspace_id.into(),
            request.origin.source_json().into(),
            event_payload.into(),
            event_metadata.into(),
            Some(request.origin.correlation_id).into(),
            request.origin.causation_id.into(),
            request.event_idempotency_key.clone().into(),
            event_id.into(),
            dispatch_id.into(),
            dispatch_max_attempts.into(),
            new_byte_count.into(),
            new_update_count.into(),
        ],
    ))
    .one(tx)
    .await?
    .ok_or_else(ApiError::internal)?;

    cte_step.finish();

    let reconcile_assets_step = WriteStep::start("reconcile_body_assets");
    crate::flow::body_assets::reconcile_accepted(
        tx,
        prepared.observed.object_id,
        new_head_seq,
        &prepared.asset_references,
    )
    .await?;
    reconcile_assets_step.finish();
    let reconcile_children_step = WriteStep::start("reconcile_child_pages");
    crate::flow::child_pages::reconcile_accepted(
        tx,
        prepared.observed.object_id,
        if request.actor_is_bot {
            None
        } else {
            Some(request.actor_id)
        },
        new_head_seq,
        &prepared.child_references,
    )
    .await?;
    reconcile_children_step.finish();
    let reconcile_registry_step = WriteStep::start("reconcile_block_registry");
    crate::flow::block_registry::reconcile_accepted(
        tx,
        prepared.observed.object_id,
        new_head_seq,
        &prepared.logical_blocks,
        registration,
    )
    .await?;
    reconcile_registry_step.finish();
    Ok(StagedOutcome::Ready(StagedWrite {
        event_id: accepted_event.event_id,
        new_head_seq,
        after_frontier,
    }))
}

/// `begin` -> [`stage_locked_writes`] under `staging_budget` -> `COMMIT`.
///
/// **The budget covers the staged writes only, never `COMMIT`.** `tokio::time::timeout` enforces a
/// deadline by *dropping* the future it wraps, and dropping a future that has already put `COMMIT`
/// on the wire cannot un-commit it: `PostgreSQL` goes on to commit, and only the Rust side gives up.
/// The previous shape wrapped the whole phase, so a commit landing on the timeout boundary was
/// reported to the caller as recoverable `server_draining{contention}` — which
/// `collab-protocol-v1.md` ("head mismatch、lock wait/hold 超时与三次 rebase exhaustion 必须
/// rollback...不得留下 seq/event/dispatch gap") and `limits-v1.md` ("达到即 rollback,canonical
/// head/event/dispatch work 不变") both define as *nothing was written*. It was a lie the client
/// then acted on, by re-encoding and resubmitting under a fresh id.
///
/// With the budget stopping short of `COMMIT`, a timeout is a real, explicit `ROLLBACK` of a
/// transaction that never issued `COMMIT`, so the contract's "canonical head 不变" holds
/// literally, and the rejection can honestly say [`WriteState::NotApplied`]. What is left is not a
/// timeout problem at all: `tx.commit()` returning an `Err` (a connection lost mid-commit) is
/// genuinely unknowable to any client of any database, and is the single [`WriteState::Unknown`]
/// producer in this module.
///
/// Dropping the budget does not make the phase unbounded: every staged statement is already capped
/// server-side by `SET LOCAL lock_timeout`/`statement_timeout`, and the budget above still bounds
/// their sum. `COMMIT` is deliberately uncapped — measured against this database, `statement_timeout`
/// does not abort a `COMMIT` anyway, and cancelling the client's wait would not release the row
/// lock any sooner (the server keeps executing regardless). The old timeout therefore bought no
/// real bound over `COMMIT`; it only produced a false answer.
async fn run_locked_phase(
    db: &DatabaseConnection,
    request: &UpdateRequest,
    prepared: &Prepared,
    dispatch_max_attempts: i32,
    staging_budget: Duration,
) -> LockedOutcome {
    // The architecture harness reconstructs this same `BEGIN` -> `COMMIT` span from PostgreSQL's
    // statement log. The test hook deliberately brackets the production function at those same
    // endpoints (starting just before the `BEGIN` round trip and ending after commit/rollback), so
    // it is a conservative in-process superset rather than a newly chosen, narrower timer.
    #[cfg(test)]
    let _locked_phase_measurement = begin_locked_phase_measurement(request.document_id);
    let started = Instant::now();
    let begin_step = WriteStep::start("begin");
    let tx = match db.begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::warn!(error = %err, "collab write: could not open the write transaction");
            return LockedOutcome::NotApplied("write transaction could not be opened");
        }
    };
    begin_step.finish();

    // Bound to its own statement so the borrow of `tx` taken by `stage_locked_writes` ends here,
    // before the arms below move `tx` into `rollback`/`commit`.
    let staging_step = WriteStep::start("locked_staging");
    let staged = tokio::time::timeout(
        staging_budget,
        stage_locked_writes(
            &tx,
            request,
            prepared,
            dispatch_max_attempts,
            RegistrationAllowance::within(started, staging_budget),
        ),
    )
    .await;
    staging_step.finish();

    let staged = match staged {
        Ok(Ok(StagedOutcome::Ready(staged))) => staged,
        Ok(Ok(StagedOutcome::Rebase)) => {
            let _ = tx.rollback().await;
            return LockedOutcome::NotApplied("locked head moved past the prepared head");
        }
        Ok(Ok(StagedOutcome::EpochMismatch)) => {
            let _ = tx.rollback().await;
            return LockedOutcome::EpochMismatch;
        }
        Ok(Err(err)) => {
            let _ = tx.rollback().await;
            // The two questions a retry loop must not conflate: "can this error change?" and
            // "have I tried enough times?". A constraint violation answers the first with *no*,
            // so it leaves here immediately, carrying its real cause, instead of being retried
            // `MAX_REBASE_ATTEMPTS` times and reported as `server_draining`/`contention` — a
            // *retryable* verdict that told MCP clients to keep hammering a write the database
            // will refuse identically forever, and erased the FK name while doing it.
            if err.is_deterministic_database_failure() {
                tracing::warn!(
                    error = %err,
                    "collab write: locked phase hit a deterministic database refusal, not retrying"
                );
                return LockedOutcome::DeterministicRefusal;
            }
            if is_domain_refusal(&err) {
                tracing::info!(kind = ?err.kind(), "collab write: locked phase refused the update, not retrying");
                return LockedOutcome::Refused(err);
            }
            tracing::warn!(
                error = %err,
                sqlstate = ?err.database_sqlstate(),
                "collab write: locked phase failed before commit, rolling back"
            );
            return LockedOutcome::NotApplied("locked phase failed before commit");
        }
        Err(_elapsed) => {
            // `document_lock_hold_ms_max`'s "达到即 rollback". Reached here it is a real rollback:
            // no `COMMIT` was issued for this transaction, and none can be after `rollback`.
            let _ = tx.rollback().await;
            return LockedOutcome::NotApplied("lock hold budget exceeded before commit");
        }
    };

    let commit_step = WriteStep::start("commit");
    let commit_result = tx.commit().await;
    commit_step.finish();
    match commit_result {
        Ok(()) => LockedOutcome::Committed(Accepted {
            update_id: request.update_id,
            head_seq: staged.new_head_seq,
            head_frontier: staged.after_frontier,
            projection_seq: staged.new_head_seq,
            event_id: staged.event_id,
            before_frontier: prepared.observed.head_frontier.clone(),
            // Overwritten by `accept_update` from the tail-trigger reading it took before this
            // locked phase ever ran; `run_locked_phase` has no business computing this itself (it
            // would mean an extra query inside the lock, which lock discipline forbids).
            should_advance_snapshot: false,
        }),
        Err(err) => {
            tracing::error!(
                error = %err,
                document_id = %request.document_id,
                update_id = %request.update_id,
                "collab write: COMMIT failed; whether this update is durable is unknown"
            );
            LockedOutcome::CommitUnknown
        }
    }
}

/// One test's lock-hold measurements, activated only within that test's Tokio task-local scope.
/// The document filter prevents unrelated writes inside the same test from entering the sample;
/// the task-local session keeps parallel tests from sharing or draining one process-wide vector.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct LockedPhaseProbe {
    document_id: Uuid,
    samples_ms: std::sync::Arc<parking_lot::Mutex<Vec<f64>>>,
}

#[cfg(test)]
tokio::task_local! {
    static LOCKED_PHASE_PROBE: LockedPhaseProbe;
}

#[cfg(test)]
impl LockedPhaseProbe {
    pub(crate) fn new(document_id: Uuid) -> Self {
        Self {
            document_id,
            samples_ms: std::sync::Arc::new(parking_lot::Mutex::new(Vec::new())),
        }
    }

    pub(crate) async fn scope<F>(&self, future: F) -> F::Output
    where
        F: std::future::Future,
    {
        LOCKED_PHASE_PROBE.scope(self.clone(), future).await
    }

    pub(crate) fn take_samples(&self) -> Vec<f64> {
        std::mem::take(&mut *self.samples_ms.lock())
    }
}

#[cfg(test)]
struct LockedPhaseMeasurement {
    document_id: Uuid,
    started: std::time::Instant,
}

#[cfg(test)]
impl Drop for LockedPhaseMeasurement {
    fn drop(&mut self) {
        record_locked_phase_sample(self.document_id, self.started.elapsed().as_secs_f64() * 1000.0);
    }
}

#[cfg(test)]
fn begin_locked_phase_measurement(document_id: Uuid) -> Option<LockedPhaseMeasurement> {
    LOCKED_PHASE_PROBE
        .try_with(|probe| {
            (probe.document_id == document_id).then(|| LockedPhaseMeasurement {
                document_id,
                started: std::time::Instant::now(),
            })
        })
        .ok()
        .flatten()
}

#[cfg(test)]
fn record_locked_phase_sample(document_id: Uuid, elapsed_ms: f64) {
    let _ = LOCKED_PHASE_PROBE.try_with(|probe| {
        if probe.document_id == document_id {
            probe.samples_ms.lock().push(elapsed_ms);
        }
    });
}

/// Wall-clock bound on [`resubmit_unwritten_database_timeouts`]: long enough that a stall of the
/// shared test database is over, short enough that a failure that never clears still fails.
#[cfg(test)]
const UNWRITTEN_TIMEOUT_RESUBMIT_DEADLINE: Duration = Duration::from_mins(1);
/// Attempt bound on [`resubmit_unwritten_database_timeouts`], independent of the deadline.
#[cfg(test)]
const UNWRITTEN_TIMEOUT_RESUBMIT_MAX_ATTEMPTS: u32 = 64;

/// Runs `attempt` and resubmits it only while it fails with a raw database error whose
/// `SQLSTATE` is one of `sqlstates` — a lock-wait timeout (`55P03`) or statement timeout
/// (`57014`) the server raised against the short budgets a locked phase sets for itself — and
/// only after `assert_unwritten` has proved that the failed attempt left nothing behind.
///
/// For logically sequential test scenarios whose verdict must not depend on how long an
/// unrelated commit elsewhere on the same `PostgreSQL` server takes. The case that motivated it:
/// a transaction that called `pg_notify` takes a server-wide lock on the notification queue
/// while it commits, so its `COMMIT` waits behind every other notifying commit on the server,
/// in any database, and that wait is cut off by the transaction's own `lock_timeout`.
///
/// Deliberately narrow. Anything else `attempt` returns is handed back on the spot, unretried:
/// a typed `server_draining`, a deadlock (`40P01`), a serialization failure, any other error.
/// So is the last timeout once the attempt or wall-clock bound is spent. No waiting between
/// attempts: a failing attempt has already spent its whole lock or statement budget waiting.
///
/// Returns the final result and how many attempts were resubmitted.
#[cfg(test)]
pub(crate) async fn resubmit_unwritten_database_timeouts<T, Attempt, AttemptFuture, Unwritten, UnwrittenFuture>(
    sqlstates: &[&str],
    mut attempt: Attempt,
    mut assert_unwritten: Unwritten,
) -> (Result<T, ApiError>, u32)
where
    Attempt: FnMut() -> AttemptFuture,
    AttemptFuture: std::future::Future<Output = Result<T, ApiError>>,
    Unwritten: FnMut() -> UnwrittenFuture,
    UnwrittenFuture: std::future::Future<Output = ()>,
{
    let started = std::time::Instant::now();
    let mut resubmissions = 0u32;
    loop {
        let error = match attempt().await {
            Ok(value) => return (Ok(value), resubmissions),
            Err(error) => error,
        };
        let is_listed_timeout = error
            .database_sqlstate()
            .is_some_and(|code| sqlstates.contains(&code.as_str()));
        if !is_listed_timeout
            || resubmissions >= UNWRITTEN_TIMEOUT_RESUBMIT_MAX_ATTEMPTS
            || started.elapsed() >= UNWRITTEN_TIMEOUT_RESUBMIT_DEADLINE
        {
            return (Err(error), resubmissions);
        }
        assert_unwritten().await;
        resubmissions += 1;
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod probe_isolation_tests;

/// Runs [`hydrate_and_apply`] + [`run_locked_phase`] with bounded rebase, inside one coordinator
/// permit for `request.document_id`.
///
/// # Errors
/// Only for a database failure with no decided verdict for the caller to act on. Every failure
/// this path *has* classified — recoverable (contention, epoch mismatch, limit/decode rejection)
/// and permanent alike (a deterministic database refusal, `RejectedCode::ServerRejected`) — comes
/// back as `Ok(AcceptOutcome::Rejected(..))` carrying that verdict, because the surfaces above
/// need the frozen `code`/`recoverable`/`write_state` triple and cannot re-derive it from an
/// `ApiError`.
/// The exception is a typed refusal decided while staging (a policy
/// refusal on a child reference): it leaves the loop on its first occurrence as `Err`, which every
/// surface already renders as itself (`feature_disabled`, `policy_rejected`, ...).
// `_permit` is intentionally held for the entire bounded-rebase loop below, not dropped as soon
// as it is last read: releasing it between rebase attempts would let a second writer for the same
// document interleave mid-retry, which is exactly what the coordinator exists to prevent.
#[allow(clippy::significant_drop_tightening)]
pub async fn accept_update(
    db: &DatabaseConnection,
    cache: &WarmCache,
    coordinator: &DocumentCoordinator,
    registry: &SessionRegistry,
    snapshot_advancer: &SnapshotAdvancer,
    dispatch_max_attempts: i32,
    exclude_session_id: Option<Uuid>,
    request: UpdateRequest,
) -> Result<AcceptOutcome, ApiError> {
    accept_update_model(
        db,
        cache,
        coordinator,
        registry,
        snapshot_advancer,
        dispatch_max_attempts,
        exclude_session_id,
        request,
        5,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn accept_update_model(
    db: &DatabaseConnection,
    cache: &WarmCache,
    coordinator: &DocumentCoordinator,
    registry: &SessionRegistry,
    snapshot_advancer: &SnapshotAdvancer,
    dispatch_max_attempts: i32,
    exclude_session_id: Option<Uuid>,
    request: UpdateRequest,
    editor_model: u32,
) -> Result<AcceptOutcome, ApiError> {
    if let Err(err) = InputLimits::default().validate_update(&request.bytes) {
        return Ok(reject_from_collab_error(Some(request.update_id), &err));
    }

    // No broadcast on this path: `prior` is an already-committed, already-broadcast seq (this is
    // exactly the request-retried-after-a-lost-response case), so re-broadcasting it would only
    // ever produce a `SeqDecision::Duplicate` a receiving session's `egress::EgressSequencer`
    // drops anyway (`collab-protocol-v1.md`: "seq<=last_applied_seq 是幂等重复,忽略") — wasted work
    // on every other open session's channel for no observable effect.
    let prior_lookup_step = WriteStep::start("find_prior_update");
    if let Some(prior) = find_prior_update(db, request.document_id, request.update_id).await? {
        return Ok(AcceptOutcome::Accepted(prior));
    }
    prior_lookup_step.finish();

    let coordinator_step = WriteStep::start("coordinator_acquire");
    let Ok(_permit) = coordinator.acquire(request.document_id).await else {
        // Nothing has been opened, let alone written: this attempt never got past the
        // instance-local admission gate.
        return Ok(contention(
            Some(request.update_id),
            "coordinator acquisition timed out",
            WriteState::NotApplied,
        ));
    };
    coordinator_step.finish();

    let mut should_advance_snapshot = false;
    let mut prepared_before_first_attempt = {
        let prepared = match hydrate_and_apply_with_policy(
            db,
            cache,
            request.document_id,
            request.update_id,
            &request.bytes,
            request.expected_frontier.as_deref(),
            request.rebase_policy,
        )
        .await?
        {
            HydrateOutcome::Prepared(prepared) => prepared,
            HydrateOutcome::Rejected(outcome) => return Ok(outcome),
        };

        // Gate 7's tail counters come from the same unlocked, consistent document-head read that
        // prepared this update. Previously `read_tail_stats` added two serialized SQL round trips
        // before every hot-document write and then `hydrate_and_apply` immediately read the same
        // document head again. At 50 closed-loop clients those redundant round trips sat behind the
        // per-document coordinator and dominated queueing latency. Keeping the trigger data on the
        // observed head removes that N+1 seam without narrowing the safety check: a hard trigger is
        // still handled before this update opens its write transaction.
        match snapshot::evaluate(
            &prepared.observed.tail_stats(),
            snapshot_advancer.last_rebuild_wall_ms(request.document_id),
        ) {
            Trigger::Hard => match snapshot::advance(db, request.document_id, snapshot_advancer).await {
                Ok(snapshot::AdvanceOutcome::Advanced | snapshot::AdvanceOutcome::NothingToAdvance) => {}
                Ok(snapshot::AdvanceOutcome::Contended) => {
                    return Ok(contention(
                        Some(request.update_id),
                        "snapshot checkpoint required before this document's tail can grow further",
                        WriteState::NotApplied,
                    ));
                }
                Err(err) => {
                    // Same rule as the locked phase below: a deterministic refusal is reported as
                    // itself, never as a retryable `contention`.
                    //
                    // ⚠️ **No test executes this branch, and its behaviour changed on
                    // 2026-09-01.** Reaching it needs a document already at a *hard* snapshot
                    // boundary (`SNAPSHOT_TAIL_UPDATES_HARD_MAX` = 1,024 tail rows, or
                    // `SNAPSHOT_TAIL_BYTES_HARD_MAX` = 4 MiB) **and** a database error out of
                    // `snapshot::advance` on top of that; a fabricated tail cheap enough to build
                    // fails inside the candidate *build* (a decode error, not a database one)
                    // before it can reach the write this arm is about. Verified by injecting an
                    // unconditional `panic!` here: the full suite stayed green.
                    //
                    // **What changed**: this arm used to `return Err(err)`, which the WebSocket
                    // surface then dressed as retryable `server_draining{contention}` and the REST
                    // surface rendered as an untyped `500 database error`. It now returns a
                    // decided `Ok(server_rejected(..))` — a different `code`, a different
                    // `recoverable`, a different REST envelope, and a contribution to the
                    // connection's `server_rejected` streak that it never used to make. The
                    // coverage did not change with it: it was zero before and it is zero now, so
                    // this is a **behaviour change shipped unproven**, not merely an old blind
                    // spot carried forward. Re-verified by mutation on 2026-09-01 (swapping this
                    // back to `contention`): the whole suite stayed green.
                    //
                    // It is kept rather than dropped because the classification it applies is the
                    // same one the locked phase applies, and *that* one is proven end to end
                    // (`a_deterministic_constraint_violation_is_reported_once_not_retried_as_contention`
                    // plus the live WebSocket tests). Production-reachable, not structurally dead:
                    // a real `advance` failure at a real hard boundary lands here.
                    if err.is_deterministic_database_failure() {
                        tracing::warn!(
                            error = %err,
                            document_id = %request.document_id,
                            "collab write: forced snapshot checkpoint hit a deterministic database refusal"
                        );
                        // Nothing of *this* update was staged: the hard trigger runs before the
                        // update is even hydrated, and snapshot advancement never touches the
                        // canonical head or the `collab_updates` tail.
                        return Ok(server_rejected(
                            Some(request.update_id),
                            SERVER_REJECTED_REASON_DATABASE,
                            WriteState::NotApplied,
                        ));
                    }
                    tracing::warn!(
                        error = %err,
                        document_id = %request.document_id,
                        "collab write: forced snapshot checkpoint failed, treating as recoverable contention"
                    );
                    return Ok(contention(
                        Some(request.update_id),
                        "forced snapshot checkpoint failed",
                        WriteState::NotApplied,
                    ));
                }
            },
            Trigger::Soft => should_advance_snapshot = true,
            Trigger::None => {}
        }
        Some(prepared)
    };

    let mut attempts = 0u32;
    loop {
        attempts += 1;

        // Re-check the dedup key before every *retry* (the pre-loop check above covers the first
        // attempt, and does so before the coordinator permit is even taken). A previous attempt
        // failing to commit is not proof that this `update_id` is still unwritten: a concurrent
        // submission of the same logical operation -- which is exactly what the REST surface
        // produces now that one `idempotency_key` deterministically maps to one `update_id` --
        // can have committed it in between. Without this, the retry re-inserts, violates
        // `collab_updates_update_id_key`, and reports contention for a write that is already in
        // the document. No broadcast here: whoever committed it already sent the pair.
        if attempts > 1
            && let Some(prior) = find_prior_update(db, request.document_id, request.update_id).await?
        {
            return Ok(AcceptOutcome::Accepted(prior));
        }

        let prepared = if let Some(prepared) = prepared_before_first_attempt.take() {
            prepared
        } else {
            match hydrate_and_apply_with_policy(
                db,
                cache,
                request.document_id,
                request.update_id,
                &request.bytes,
                request.expected_frontier.as_deref(),
                request.rebase_policy,
            )
            .await?
            {
                HydrateOutcome::Prepared(prepared) => prepared,
                HydrateOutcome::Rejected(outcome) => return Ok(outcome),
            }
        };

        let minimum = prepared
            .candidate
            .minimum_editor_model()
            .map_err(|e| crate::flow::command::map_collab_error(&e))?;
        if editor_model < minimum {
            return Err(crate::flow::scope_editor::model_error(editor_model, minimum));
        }

        #[cfg(test)]
        pause_two_writers_after_prepare(request.document_id).await;

        match run_locked_phase(
            db,
            &request,
            &prepared,
            dispatch_max_attempts,
            LOCKED_PHASE_STAGING_BUDGET,
        )
        .await
        {
            LockedOutcome::Committed(accepted) => {
                super::fanout::note_local_delivery(request.document_id, accepted.head_seq);
                if let Err(error) = super::fanout::publish_document_update(
                    db,
                    request.workspace_id,
                    request.document_id,
                    accepted.head_seq,
                )
                .await
                {
                    tracing::warn!(%error, document_id = %request.document_id, head_seq = accepted.head_seq,
                        "committed update fanout publication failed; canonical write remains accepted");
                }
                return Ok(AcceptOutcome::Accepted(finish_committed(
                    cache,
                    registry,
                    exclude_session_id,
                    &request,
                    prepared,
                    accepted,
                    should_advance_snapshot,
                )));
            }
            LockedOutcome::EpochMismatch => {
                return Ok(rejected(
                    RejectedCode::PolicyRejected,
                    false,
                    Some(request.update_id),
                    // The fence runs before any of the five staged writes, and its transaction is
                    // rolled back.
                    WriteState::NotApplied,
                ));
            }
            LockedOutcome::CommitUnknown => {
                // `COMMIT` gave no answer. Ask the database instead of guessing: if the row is
                // visible, the commit did land and this request owns it -- finish it exactly as
                // the committed path would, including the broadcast the lost `COMMIT` response
                // never got to send.
                if let Some(prior) = find_prior_update(db, request.document_id, request.update_id).await? {
                    super::fanout::note_local_delivery(request.document_id, prior.head_seq);
                    if let Err(error) = super::fanout::publish_document_update(
                        db,
                        request.workspace_id,
                        request.document_id,
                        prior.head_seq,
                    )
                    .await
                    {
                        tracing::warn!(%error, document_id = %request.document_id, head_seq = prior.head_seq,
                            "recovered committed update fanout publication failed; canonical write remains accepted");
                    }
                    return Ok(AcceptOutcome::Accepted(finish_committed(
                        cache,
                        registry,
                        exclude_session_id,
                        &request,
                        prepared,
                        prior,
                        should_advance_snapshot,
                    )));
                }
                // Not visible -- which is *not* proof it will not become visible: a commit still
                // in flight on a broken connection can land after this read. This is the one
                // rejection in this module that must say so. Returning immediately rather than
                // retrying is the point: a retry that re-inserted under the same `update_id`
                // would hit the unique constraint, roll back, and then be able to report
                // `not_applied` for a write that had meanwhile landed.
                return Ok(contention(
                    Some(request.update_id),
                    "commit outcome unknown",
                    WriteState::Unknown,
                ));
            }
            LockedOutcome::DeterministicRefusal => {
                // Leaves the bounded-rebase loop on the *first* occurrence, by construction: this
                // arm returns rather than falling through to the `attempts >= MAX_REBASE_ATTEMPTS`
                // check the way `NotApplied` does. Retrying a constraint violation is pure loss,
                // and spending the attempts first is what used to turn it into `contention`.
                return Ok(server_rejected(
                    Some(request.update_id),
                    SERVER_REJECTED_REASON_DATABASE,
                    // `run_locked_phase` issued an explicit `ROLLBACK` before returning this, and
                    // no `COMMIT` was ever put on the wire for that transaction.
                    WriteState::NotApplied,
                ));
            }
            LockedOutcome::Refused(err) => return Err(err),
            LockedOutcome::NotApplied(reason) => {
                if attempts >= MAX_REBASE_ATTEMPTS {
                    return Ok(contention(Some(request.update_id), reason, WriteState::NotApplied));
                }
            }
        }
    }
}

/// Cache seed + ordered broadcast for one committed write — the tail shared by the normal commit
/// path and by [`LockedOutcome::CommitUnknown`]'s recovery, so a write whose `COMMIT` response was
/// lost still reaches other sessions exactly once and in commit order, inside the same coordinator
/// permit its committer holds.
pub(crate) fn finish_committed(
    cache: &WarmCache,
    registry: &SessionRegistry,
    exclude_session_id: Option<Uuid>,
    request: &UpdateRequest,
    prepared: Box<Prepared>,
    mut accepted: Accepted,
    should_advance_snapshot: bool,
) -> Accepted {
    let prepared = *prepared;
    if !cache_disabled(request.document_id) {
        // The candidate is cached under the head that was committed, so it may only be cached when
        // that commit is the one it was built for: the very next sequence after the head it was
        // built on, with exactly its frontier. A `CommitUnknown` recovery finds the row by
        // `update_id`, and that row can be another process's commit of the same logical update
        // (a client retry that reached it) over a base this candidate does not share; caching
        // this candidate under that row's head would make the next write build on a state the
        // database does not have. In that case cache nothing and drop the entry, which now
        // describes an older head. (Compared bytewise: a difference only costs a miss.)
        let committed_what_was_built = accepted.head_seq == prepared.observed.head_seq.saturating_add(1)
            && accepted.head_frontier == prepared.after_frontier;
        if committed_what_was_built {
            cache.put_with_base(
                request.document_id,
                prepared.candidate,
                prepared.observed.format_version,
                accepted.head_seq,
                accepted.head_frontier.clone(),
                prepared.decoded_bytes_hint,
                Some(prepared.candidate_snapshot),
            );
        } else {
            cache.invalidate(request.document_id);
        }
    }
    accepted.should_advance_snapshot = should_advance_snapshot;
    // Still inside the coordinator permit `accept_update` acquired -- see this module's doc
    // comment on why that is what makes this broadcast's order match commit order.
    broadcast_committed_update(registry, exclude_session_id, request, &accepted);
    accepted
}

/// Sends the `update`+`accepted` frame pair `collab-protocol-v1.md` requires for one committed
/// content write, to every other session with `request.document_id` open. The single call site
/// both `flow::collab::session`'s WebSocket path and `flow::command::execute_content_command`'s
/// REST path route through (via [`accept_update`]) — see this module's top doc comment for why
/// this runs here, still inside the caller's coordinator permit, rather than after
/// [`accept_update`] returns as earlier builds of this module did.
pub(crate) fn broadcast_committed_update(
    registry: &SessionRegistry,
    exclude_session_id: Option<Uuid>,
    request: &UpdateRequest,
    accepted: &Accepted,
) {
    super::fanout::note_local_delivery(request.document_id, accepted.head_seq);
    let update_frame = Frame::Update {
        protocol_version: PROTOCOL_VERSION,
        document_id: request.document_id,
        update_id: accepted.update_id,
        base_frontier: encode_bytes(&accepted.before_frontier),
        bytes: encode_bytes(&request.bytes),
        idempotency_key: request.idempotency_key.clone(),
        origin: request.origin_client_id.clone().unwrap_or_default(),
        message: request.message.clone(),
    };
    let accepted_frame = Frame::Accepted {
        protocol_version: PROTOCOL_VERSION,
        document_id: request.document_id,
        update_id: accepted.update_id,
        head_seq: accepted.head_seq,
        head_frontier: encode_bytes(&accepted.head_frontier),
        projection_seq: accepted.projection_seq,
        event_id: accepted.event_id,
    };
    registry.broadcast(request.document_id, &update_frame, exclude_session_id);
    registry.broadcast(request.document_id, &accepted_frame, exclude_session_id);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod isolation_rejection_tests;

// ---- Real-database tests (opt-in via `SYLVODE_TEST_DATABASE_URL`) ----
//
// Mirrors the scratch-database convention `apps/api/src/routes/flow.rs::flow_database_tests` and
// `apps/api/src/migrate/db_tests.rs` already use: own throwaway database per
// run, migrated from `migrations/*.sql` on disk, dropped on the way out.
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]
mod database_tests;
