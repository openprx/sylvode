//! The per-connection WebSocket actor loop: `hello` → `open` → `snapshot`, then a
//! `select!` between inbound client frames and this document's outbound broadcast channel, until
//! the socket closes.

#![allow(clippy::items_after_statements, clippy::too_long_first_doc_paragraph)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use platform::app::AppState;
use sea_orm::{DbBackend, FromQueryResult, Statement};
use uuid::Uuid;

use super::authz::{self, PermissionLevel};
use super::bootstrap;
use super::egress::{EgressSequencer, SeqDecision};
use super::frame::{
    DrainSignal, Frame, PROTOCOL_VERSION, PresenceActor, RejectedCode, SERVER_REJECTED_REASON_DATABASE, TailUpdate,
    WriteState,
};
use super::limits::{
    CONNECTION_LIMIT_RETRY_AFTER_MS, FRAME_BURST_MAX, FRAMES_PER_CONNECTION_PER_SECOND,
    OPEN_DOCUMENTS_PER_CONNECTION_MAX, PRESENCE_PAYLOAD_BYTES_MAX, PRESENCE_TTL_SECONDS_DEFAULT,
    PRESENCE_TTL_SECONDS_MAX, RATE_LIMIT_RETRY_AFTER_MS, UPDATE_BURST_MAX, UPDATES_PER_CONNECTION_PER_SECOND,
    WEBSOCKET_FRAME_BYTES_MAX,
};
use super::registry::{ConnectionLimit, OutboundEvent, PresenceLimit, RegistrationError};
use super::runtime;
use super::socket::SessionSocket;
use super::ticket::{ConsumedTicket, workspace_member_role};
use super::write::{self, AcceptOutcome, UpdateRequest};
use super::{COLLAB_SESSION_PRINCIPAL_KIND, MINIMUM_COLLAB_SESSION_LEVEL, MINIMUM_COLLAB_WRITE_LEVEL};
use crate::error::{ApiError, ApiErrorKind, REPEATED_FAILURE_CLOSE_STREAK};
use crate::flow::event_origin::{CommandOrigin, EventSource, EventSurface};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const STALE_OPEN_RECHECK_ATTEMPTS: usize = 3;

pub(super) fn permission_admits_session(level: PermissionLevel) -> bool {
    level >= MINIMUM_COLLAB_SESSION_LEVEL
}

/// How long a connection may go without producing an inbound frame before the server sends its
/// own `ping`, and — once that `ping` is outstanding — how long it then waits for any inbound
/// frame before hanging up (`collab-protocol-v1.md`'s `ping/pong nonce/time` heartbeat).
///
/// **Not a `limits-v1.md` row**: that contract freezes no heartbeat interval or pong deadline (the
/// same status [`super::limits::CONNECTION_LIMIT_RETRY_AFTER_MS`] and
/// [`super::limits::PROCESS_DRAIN_GRACE_MS`] carry, and recorded as a contract to-do rather than
/// invented here). The *number* is taken verbatim from the one frozen value that already defines
/// this system's crash-detection budget, [`PRESENCE_TTL_SECONDS_MAX`] = 30 s — `limits-v1.md`
/// justifies that value as "使 crash 后 cursor/selection 最迟 30 秒消失". A dead peer's presence
/// entry is therefore already gone by the time the first heartbeat fires, and the socket itself is
/// reclaimed within one further interval; picking anything larger would leave sockets outliving
/// the ephemeral state the contract says they own, and anything smaller would be a number this
/// package made up.
const HEARTBEAT_IDLE: Duration = Duration::from_secs(PRESENCE_TTL_SECONDS_MAX as u64);

/// RFC 6455's registered "going away" code, used when a peer stops answering the heartbeat. Not an
/// application close code: `error-mapping-v1.md` freezes the 44xx range for contract rejections,
/// and an unresponsive transport is not one of them — nothing was rejected, the peer simply
/// stopped being reachable.
const CLOSE_GOING_AWAY: u16 = 1001;

/// A close code this module owns: policy violation, matching RFC 6455's registered meaning
/// closely enough (protocol error / auth failure at handshake) without colliding with the
/// contract's own frozen 4410 drain code. Used as [`ws_close_code_for`]'s fallback for every
/// `RejectedCode` `error-mapping-v1.md` leaves as "control frame, connection stays open"
/// (`invalid_update`, `stale_frontier`, `resync_required`, `server_draining{contention}`) when this
/// module still has to hang up on it anyway, at handshake time, before a steady-state loop exists
/// to keep the connection open for.
const CLOSE_POLICY_VIOLATION: u16 = 1008;

/// `limits-v1.md`'s connection/rate/slow-consumer close code — computed once from
/// [`ApiErrorKind::LimitExceeded`] so it can never drift from `error-mapping-v1.md`'s frozen table
/// (`flow::collab::registry` computes the identical value independently for its own slow-consumer
/// close path — both derive from this one source of truth, so they cannot disagree even though
/// each module owns its own constant).
const LIMIT_EXCEEDED_CLOSE_CODE: u16 = match ApiErrorKind::LimitExceeded.ws_close_code() {
    Some(code) => code,
    None => CLOSE_POLICY_VIOLATION,
};

/// `collab-protocol-v1.md`'s `server_rejected` close code, taken from `error-mapping-v1.md`'s one
/// table the same way [`LIMIT_EXCEEDED_CLOSE_CODE`] is, so the frozen `4500` exists in exactly one
/// place in this repository. Reached only after [`REPEATED_FAILURE_CLOSE_STREAK`] consecutive
/// permanently-refused updates — a single `server_rejected` never closes anything.
const SERVER_REJECTED_CLOSE_CODE: u16 = match ApiErrorKind::ServerRejected.repeated_failure_close_code() {
    Some(code) => code,
    None => CLOSE_POLICY_VIOLATION,
};

/// What one inbound text message does to [`ServerRejectedStreak`].
///
/// `collab-protocol-v1.md` (2026-09-01) freezes the meaning of "连续" as **每一个被答复的 `update`
/// 帧**, and calls out that "「被答复的」这个限定词是承重的": the first implementation of this rule
/// scattered a reset at each early return, and the paths that returned *before* producing an
/// answer — a rate-limited update, an unparseable one — simply had no such line, so a permanent
/// refusal run walked straight across them and closed a connection the rule says to keep. "缺一行
/// 而非写错一行，所以任何变异都测不出来" is exactly right, which is why this is now a value the
/// message loop must produce **once, on every path**, rather than a side effect each path may
/// forget: the default below is what an early return gets, and it is the safe one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreakEffect {
    /// This message was answered `server_rejected`. Extends the run.
    PermanentRefusal,
    /// This message was answered some other way — accepted, or refused with any other code, at
    /// any layer. Ends the run.
    ///
    /// Also the answer for every refusal produced **before this connection can know the frame's
    /// type**: an over-long frame and a rate-limited one are refused before parsing, and a frame
    /// whose JSON does not parse has no type at all. The type is genuinely unknowable there, and
    /// the contract's stated default is to keep the connection ("杀掉健康会话会把局部失败放大成
    /// 全量重连"), so an undecidable refusal breaks the run rather than being carried across it.
    OtherAnswer,
    /// This message was identified as something other than an `update` (`presence`, `ack`,
    /// `ping`/`pong`, a post-handshake `open`, a binary frame — which this protocol's "every frame
    /// is one JSON text message" rule means can never be an update). Contract: those "完全不参与"
    /// — a `ping` is not evidence that the client recovered, and it is not evidence that it did
    /// not either.
    NotAnUpdate,
}

/// Counts **consecutive** `update` frames this connection answered with `server_rejected`.
///
/// `collab-protocol-v1.md`: "**默认保持连接**：被永久拒绝的是**那一条 update，不是那个会话**...
/// **连续 3 次**（与 `invalid_update` 同一模式）才以 **close 4500** 关闭". Both halves are load
/// bearing, and each is the other's failure mode: closing on the first refusal amplifies one bad
/// update into a full reconnect for a session that is otherwise healthy, while never closing lets
/// a client that ignores `recoverable=false` hammer a write that can never land.
///
/// The count lives only inside one connection, never decays, and is never shared across
/// connections. When it reaches the threshold the third `rejected` frame has **already been
/// sent** — the close happens after it, so the client can see the refusal it is being hung up
/// for.
#[derive(Debug, Clone, Copy)]
struct ServerRejectedStreak {
    consecutive: u32,
}

impl ServerRejectedStreak {
    const fn new() -> Self {
        Self { consecutive: 0 }
    }

    /// Applies one message's [`StreakEffect`]. The single mutation point: every inbound text
    /// message reaches exactly this call, whichever layer answered it, so a future early return
    /// cannot leak a run across itself by forgetting a line.
    const fn apply(&mut self, effect: StreakEffect) {
        match effect {
            StreakEffect::PermanentRefusal => self.consecutive = self.consecutive.saturating_add(1),
            StreakEffect::OtherAnswer => self.consecutive = 0,
            StreakEffect::NotAnUpdate => {}
        }
    }

    /// [`SERVER_REJECTED_CLOSE_CODE`] once the streak reaches the frozen threshold, `None` before
    /// that — so the caller's close is expressed as "the contract says close now, with this code",
    /// never as a local `if count == 3` with a hand-written number next to it.
    const fn close_code_if_exhausted(self) -> Option<u16> {
        if self.consecutive >= REPEATED_FAILURE_CLOSE_STREAK {
            Some(SERVER_REJECTED_CLOSE_CODE)
        } else {
            None
        }
    }
}

/// How an `Err` out of [`write::accept_update`] is reported on the wire.
///
/// `accept_update` returns `Err` only for a database failure it reached no verdict on — every
/// failure it *did* classify, permanent ones included, comes back as `Ok(AcceptOutcome::Rejected)`
/// carrying that verdict. An unclassified failure is therefore reported as recoverable
/// contention, which is the honest answer: "this may well work next time" is exactly what not
/// knowing means, and `classify_db_failure` deliberately defaults the same way.
///
/// The one exception is a database error that *is* classifiable as deterministic but reached this
/// path from outside the locked phase (a `?` on a read, say). Retrying it can no more help than
/// retrying the locked-phase one, so it must not be dressed as contention either — this is the
/// same rule `write::accept_update` applies internally, applied once more at the surface so a
/// future `?` cannot quietly re-open the hole `server_rejected` exists to close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WsRejectionAction {
    RejectKeepOpen,
    Close(u16),
}

impl WsRejectionAction {
    const fn contract_code(self) -> &'static str {
        match self {
            Self::RejectKeepOpen => "reject_keep_open",
            Self::Close(4410) => "close_4410",
            Self::Close(_) => "close_other",
        }
    }
}

const fn ws_rejection_action(kind: ApiErrorKind) -> WsRejectionAction {
    match kind.ws_close_code() {
        Some(code) => WsRejectionAction::Close(code),
        None => WsRejectionAction::RejectKeepOpen,
    }
}

struct WriteErrorRejection {
    code: RejectedCode,
    recoverable: bool,
    details: serde_json::Value,
    action: WsRejectionAction,
}

fn write_error_rejection(err: &ApiError) -> WriteErrorRejection {
    if err.kind() == ApiErrorKind::UnsupportedProtocol {
        let details = match err {
            ApiError::Typed {
                details: Some(details), ..
            } => details.clone(),
            _ => serde_json::json!({"reason":"unsupported_protocol"}),
        };
        return WriteErrorRejection {
            code: RejectedCode::UnsupportedProtocol,
            recoverable: false,
            details,
            action: ws_rejection_action(ApiErrorKind::UnsupportedProtocol),
        };
    }
    let domain = match err.kind() {
        ApiErrorKind::InvalidUpdate => Some(RejectedCode::InvalidUpdate),
        ApiErrorKind::PolicyRejected => Some(RejectedCode::PolicyRejected),
        ApiErrorKind::FeatureDisabled => Some(RejectedCode::FeatureDisabled),
        ApiErrorKind::LimitExceeded => Some(RejectedCode::LimitExceeded),
        _ => None,
    };
    if let Some(code) = domain {
        return WriteErrorRejection {
            code,
            recoverable: err.kind().recoverable(),
            details: match err {
                ApiError::Typed {
                    details: Some(details), ..
                } => details.clone(),
                _ => serde_json::json!({}),
            },
            action: ws_rejection_action(err.kind()),
        };
    }
    if err.kind() == ApiErrorKind::ServerRejected || err.is_deterministic_database_failure() {
        // A typed `server_rejected` names its own reason (`window_divergence`,
        // `isolated_apply_failed`, ...); a deterministic database failure is the database one.
        let details = match err {
            ApiError::Typed {
                kind: ApiErrorKind::ServerRejected,
                details: Some(details),
                ..
            } => details.clone(),
            _ => serde_json::json!({"reason": SERVER_REJECTED_REASON_DATABASE}),
        };
        return WriteErrorRejection {
            code: RejectedCode::ServerRejected,
            recoverable: ApiErrorKind::ServerRejected.recoverable(),
            details,
            action: ws_rejection_action(ApiErrorKind::ServerRejected),
        };
    }
    WriteErrorRejection {
        code: RejectedCode::ServerDraining,
        recoverable: true,
        details: serde_json::json!({"reason": "contention", "retry_after_ms": 500}),
        action: ws_rejection_action(ApiErrorKind::ServerDraining(
            crate::error::ServerDrainingReason::Contention,
        )),
    }
}

/// `hello.capabilities` this server understands (`collab-protocol-v1.md`: "未知 required
/// capability... 必须失败关闭,不得部分应用"). The wire shape carries no required/optional
/// distinction, so every capability a client declares is treated as required — an empty list
/// (every real client today, and this module's own tests) trivially passes.
const KNOWN_CAPABILITIES: &[&str] = &["presence", "rich_page_v4", "rich_page_v5"];

/// The first capability in `capabilities` this server does not recognize, if any.
fn first_unknown_capability(capabilities: &[String]) -> Option<&str> {
    capabilities
        .iter()
        .map(String::as_str)
        .find(|capability| !KNOWN_CAPABILITIES.contains(capability))
}

/// `limits-v1.md`'s `open_documents_per_connection_max` (8) is met **structurally** in v0.4, not
/// by counting: `ADR-0007`'s `collab_tickets` row -- and therefore this connection's
/// `ConsumedTicket` -- already carries exactly one `document_id`; [`run`] consumes exactly one
/// ticket per socket and binds `document_id` once from it (`run`'s own `document_id =
/// consumed.document_id`, never reassigned for the life of the connection); `run`'s handshake
/// itself rejects an `open.document_id` that disagrees with the ticket's
/// (`RejectedCode::Forbidden`, before this function ever runs); and this function rejects every
/// `Frame::Open` a client sends afterward, in the steady-state loop, as `invalid_update` instead of
/// letting it register a second document. The real, enforced open-document count for any v0.4
/// connection is therefore always exactly `1` -- never approaching, let alone exceeding,
/// `OPEN_DOCUMENTS_PER_CONNECTION_MAX` -- so there is no runtime scenario a counter could reject
/// that this structural bound does not already foreclose (`limits-v1.md`'s own row: "v0.4 UI 主路径
/// 一次一个 object,保留少量 tab/prefetch 余量但禁止一连接扫描 workspace"; `frame.rs`'s doc comment:
/// "v0.4...scopes one WebSocket connection to exactly the one `document_id` its ticket was issued
/// for"). `open_documents_per_connection_is_bounded_to_one_by_rejecting_a_client_reopen` (below) is
/// this invariant's regression test: it goes red the moment a future change stops classifying a
/// steady-state `Frame::Open` as a reopen attempt.
const fn is_reopen_attempt(frame: &Frame) -> bool {
    matches!(frame, Frame::Open { .. })
}

/// A v0.4 connection's structural open-document bound (see [`is_reopen_attempt`]) can never exceed
/// the contract's counted ceiling -- checked once, at compile time, so this module would fail to
/// build before ever silently drifting past it.
const _: () = assert!(
    1 <= super::limits::OPEN_DOCUMENTS_PER_CONNECTION_MAX,
    "the structural open-document bound must never exceed OPEN_DOCUMENTS_PER_CONNECTION_MAX"
);

/// Maps this module's own wire [`RejectedCode`] to the richer [`ApiErrorKind`] so a close can use
/// [`ApiErrorKind::ws_close_code`] instead of a second, hand-maintained close-code table
/// (`error-mapping-v1.md`'s frozen mapping lives in exactly one place: `error.rs`).
const fn rejected_code_to_api_kind(code: RejectedCode) -> ApiErrorKind {
    match code {
        RejectedCode::Unauthenticated => ApiErrorKind::Unauthenticated,
        RejectedCode::Forbidden => ApiErrorKind::Forbidden,
        RejectedCode::FeatureDisabled => ApiErrorKind::FeatureDisabled,
        RejectedCode::NotFound => ApiErrorKind::NotFound,
        RejectedCode::UnsupportedProtocol => ApiErrorKind::UnsupportedProtocol,
        RejectedCode::StaleFrontier => ApiErrorKind::StaleFrontier,
        RejectedCode::InvalidUpdate => ApiErrorKind::InvalidUpdate,
        RejectedCode::PolicyRejected => ApiErrorKind::PolicyRejected,
        RejectedCode::LimitExceeded => ApiErrorKind::LimitExceeded,
        RejectedCode::ResyncRequired => ApiErrorKind::ResyncRequired,
        RejectedCode::AuthorizationChurn => ApiErrorKind::AuthorizationChurn,
        RejectedCode::ServerRejected => ApiErrorKind::ServerRejected,
        // A handshake-time close always reports `drain`, never `contention`: there is no document
        // lock/rebase/snapshot contention to report about a session that has not reached `open`
        // yet (`collab-protocol-v1.md`: "两者不得互换"). The one real `contention` rejection this
        // package sends (`write::accept_update`'s error branch, below) never calls this mapping —
        // it stays a `rejected` control frame and never closes the socket.
        RejectedCode::ServerDraining => ApiErrorKind::ServerDraining(crate::error::ServerDrainingReason::Drain),
    }
}

/// The WS close code to send right after a `rejected`/failed-handshake `code` when this connection
/// is being closed (`error-mapping-v1.md` via [`ApiErrorKind::ws_close_code`]).
const fn ws_close_code_for(code: RejectedCode) -> u16 {
    match ws_rejection_action(rejected_code_to_api_kind(code)) {
        WsRejectionAction::Close(code) => code,
        WsRejectionAction::RejectKeepOpen => CLOSE_POLICY_VIOLATION,
    }
}

/// Sends a `rejected` frame for `code` and immediately closes with the matching close code
/// (`ws_close_code_for`) — the shared shape every handshake-phase failure in [`run`]/
/// [`reverify_open`] uses. `recoverable` comes from [`ApiErrorKind::recoverable`], not a
/// per-call-site literal, so it stays in lockstep with `error-mapping-v1.md`'s own table (e.g.
/// `resync_required` is `true` there even though this module always closes right after sending it
/// during the handshake).
async fn reject_and_close(socket: &mut SessionSocket, document_id: Uuid, code: RejectedCode, reason: &str) {
    let recoverable = rejected_code_to_api_kind(code).recoverable();
    send(socket, &rejected_frame(document_id, code, recoverable, None)).await;
    close(socket, ws_close_code_for(code), reason).await;
}

/// Sends the structured drain discriminator before the frozen 4410 close. Active sessions receive
/// the same frame through [`super::registry::SessionRegistry::drain_workspace`]; using it during
/// handshake too ensures a UI never has to infer maintenance from close prose.
pub(super) async fn reject_drain_and_close(socket: &mut SessionSocket, document_id: Uuid, signal: DrainSignal) {
    send(
        socket,
        &Frame::Rejected {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            update_id: None,
            code: RejectedCode::ServerDraining,
            recoverable: true,
            // Handshake-phase drain: the connection is refused before any `update` frame can
            // even be read, so no write of this session's was attempted.
            write_state: WriteState::NotApplied,
            details: Some(signal.details()),
            current_seq: None,
            current_frontier: None,
            audit_event_id: None,
        },
    )
    .await;
    close(
        socket,
        ws_close_code_for(RejectedCode::ServerDraining),
        &signal.close_reason(),
    )
    .await;
}

/// Builds a `limit_exceeded` `rejected` frame carrying the contract-mandated `details.limit_kind`
/// (`limits-v1.md`: "`limit_kind` 全集正是上表第三列的唯一值... 未知 kind 违反 contract") plus
/// `limit` and, when meaningful, `observed`/`retry_after_ms`.
fn limit_exceeded_frame(
    document_id: Uuid,
    limit_kind: &str,
    limit: u64,
    observed: Option<u64>,
    retry_after_ms: Option<u64>,
) -> Frame {
    let mut details = serde_json::Map::new();
    details.insert("limit_kind".to_string(), serde_json::json!(limit_kind));
    details.insert("limit".to_string(), serde_json::json!(limit));
    if let Some(observed) = observed {
        details.insert("observed".to_string(), serde_json::json!(observed));
    }
    if let Some(retry_after_ms) = retry_after_ms {
        details.insert("retry_after_ms".to_string(), serde_json::json!(retry_after_ms));
    }
    let details = serde_json::Value::Object(details);
    Frame::Rejected {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: None,
        code: RejectedCode::LimitExceeded,
        recoverable: true,
        // Every producer of this frame refuses *before* the payload reaches the write path: an
        // oversized/over-rate frame is rejected on the raw bytes before decode, and a registry
        // admission refusal happens before the session is even registered. None of them can have
        // written canonical state.
        write_state: WriteState::NotApplied,
        details: Some(details),
        current_seq: None,
        current_frontier: None,
        audit_event_id: None,
    }
}

/// `frame` (a `rejected`) addressed to the `update` it answers (`collab-protocol-v1.md`,
/// 2026-10-10: a `rejected` answering an `update` carries its `update_id`, rate refusals included).
const fn answering_update(mut frame: Frame, refused_update_id: Option<Uuid>) -> Frame {
    if let Frame::Rejected { update_id, .. } = &mut frame {
        *update_id = refused_update_id;
    }
    frame
}

/// The `update_id` of a text frame that is an `update`, for answering it when the frame itself is
/// refused before (`frame_rate`) or instead of (malformed) being decoded as a [`Frame`]. Reads only
/// the `type` and `update_id` members: every other member, the base64 payload included, is
/// skipped without being allocated. Callers bound `text` by `websocket_frame_bytes` first; an
/// oversized frame is refused on its length alone and is never scanned.
fn peek_update_id(text: &str) -> Option<Uuid> {
    #[derive(serde::Deserialize)]
    struct Peek<'a> {
        #[serde(rename = "type", borrow)]
        kind: Option<std::borrow::Cow<'a, str>>,
        update_id: Option<Uuid>,
    }
    let peek: Peek<'_> = serde_json::from_str(text).ok()?;
    if peek.kind.as_deref() == Some("update") {
        peek.update_id
    } else {
        None
    }
}

/// The `limit_exceeded` frame a [`SessionRegistry::try_register`] refusal becomes on the wire.
///
/// No `observed`: `limits-v1.md`'s `limit_exceeded` details rule says "`observed` 只允许安全数值,
/// 不返回 content、bytes、**其他用户连接** 或过滤前结果" — `document_connections`/
/// `workspace_connections` are counts of *other people's* sessions, so reporting them back to the
/// refused client is exactly what that sentence forbids. `retry_after_ms` is what a connection
/// ceiling gives a caller instead ("rate/connection/queue 可按 `retry_after_ms` 重试").
fn connection_limit_frame(document_id: Uuid, limit: ConnectionLimit) -> Frame {
    limit_exceeded_frame(
        document_id,
        limit.limit_kind(),
        limit.limit(),
        None,
        Some(CONNECTION_LIMIT_RETRY_AFTER_MS),
    )
}

/// The `limit_exceeded` frame a refused `presence` upsert becomes on the wire. `observed` is
/// omitted for the same reason as [`connection_limit_frame`]: both presence ceilings count
/// entries owned by other sessions. Neither is retryable on a timer — the client must drop a
/// presence entry, not wait — so no `retry_after_ms` either.
fn presence_limit_frame(document_id: Uuid, limit: PresenceLimit) -> Frame {
    limit_exceeded_frame(document_id, limit.limit_kind(), limit.limit(), None, None)
}

/// A fixed sustained-rate token bucket with burst capacity (`limits-v1.md`: "Rate 使用 token
/// bucket"). Also tracks the "3 consecutive 1-second enforcement intervals over limit" close
/// trigger the same paragraph requires ("连续 3 个 1-second enforcement interval 超限...则关闭连接为
/// 4408") — a single denied request only ever produces a `limit_exceeded` control frame; only
/// sustained abuse across three whole enforcement windows escalates to a close.
struct RateLimiter {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last_refill: Instant,
    window_start: Instant,
    window_exceeded: bool,
    consecutive_exceeded_windows: u32,
}

/// One [`RateLimiter::take`] outcome.
struct RateOutcome {
    /// Whether the just-evaluated frame consumed a token (and should proceed).
    admitted: bool,
    /// Whether 3 consecutive 1-second enforcement windows have now been over limit — the caller
    /// must close the connection at [`LIMIT_EXCEEDED_CLOSE_CODE`] regardless of `admitted`.
    force_close: bool,
}

impl RateLimiter {
    #[allow(clippy::cast_precision_loss)] // sustained/burst are small fixed contract constants
    fn new(sustained_per_sec: u64, burst: u64) -> Self {
        let now = Instant::now();
        Self {
            capacity: burst as f64,
            tokens: burst as f64,
            refill_per_sec: sustained_per_sec as f64,
            last_refill: now,
            window_start: now,
            window_exceeded: false,
            consecutive_exceeded_windows: 0,
        }
    }

    fn take(&mut self) -> RateOutcome {
        self.take_at(Instant::now())
    }

    /// Pure-logic core of [`take`](Self::take), parameterized on "now" instead of always reading
    /// the real monotonic clock. `take()` delegates here with `Instant::now()`; tests call this
    /// directly with deterministically-advanced `Instant`s (`t + Duration::from_secs(n)`, no real
    /// waiting) so the token-bucket refill and the 1-second enforcement-window rollover are fully
    /// controllable without `tokio::time::sleep` or any wall-clock dependency.
    fn take_at(&mut self, now: Instant) -> RateOutcome {
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.last_refill = now;
        self.tokens = elapsed.mul_add(self.refill_per_sec, self.tokens).min(self.capacity);

        let admitted = if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            self.window_exceeded = true;
            false
        };

        let force_close = if now.duration_since(self.window_start).as_secs_f64() >= 1.0 {
            self.consecutive_exceeded_windows = if self.window_exceeded {
                self.consecutive_exceeded_windows + 1
            } else {
                0
            };
            self.window_exceeded = false;
            self.window_start = now;
            self.consecutive_exceeded_windows >= 3
        } else {
            false
        };

        RateOutcome { admitted, force_close }
    }
}

/// What [`Heartbeat::evaluate_at`] wants the session loop to do at this instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeartbeatAction {
    /// The peer has been heard from recently enough, or an outstanding `ping` has not yet timed
    /// out. Do nothing.
    Idle,
    /// The connection has been silent for a full [`HEARTBEAT_IDLE`]. Send a server `ping`; the
    /// peer's `pong` (or literally any other inbound frame) clears it.
    SendPing,
    /// A `ping` has been outstanding for a full [`HEARTBEAT_IDLE`] with no inbound frame at all.
    /// The peer is gone; close at [`CLOSE_GOING_AWAY`].
    Close,
}

/// The server half of `collab-protocol-v1.md`'s `ping/pong` heartbeat: liveness detection for a
/// peer that has stopped sending anything at all (a half-open TCP connection produces no `Close`
/// frame and no read error, so the session loop would otherwise hold the connection slot — and the
/// `limits-v1.md` `user_connections`/`document_connections`/`workspace_connections` budget it
/// occupies — indefinitely).
///
/// Deliberately keyed on *any* inbound frame, not only `pong`: an actively editing client that
/// never implements `ping` handling is provably alive, and hanging up on it would be a regression
/// dressed up as a health check.
///
/// Split out as pure logic parameterized on "now", exactly like [`RateLimiter::take_at`], so the
/// 30-second interval is testable in microseconds with manually advanced `Instant`s instead of
/// real sleeping.
struct Heartbeat {
    idle_after: Duration,
    last_inbound: Instant,
    /// When the currently-outstanding server `ping` was sent, if one is outstanding.
    ping_sent_at: Option<Instant>,
}

impl Heartbeat {
    const fn new(idle_after: Duration, now: Instant) -> Self {
        Self {
            idle_after,
            last_inbound: now,
            ping_sent_at: None,
        }
    }

    /// Any inbound frame — `pong` included — proves the peer is alive and clears an outstanding
    /// heartbeat.
    const fn record_inbound(&mut self, now: Instant) {
        self.last_inbound = now;
        self.ping_sent_at = None;
    }

    fn evaluate_at(&mut self, now: Instant) -> HeartbeatAction {
        if let Some(sent_at) = self.ping_sent_at {
            if now.duration_since(sent_at) >= self.idle_after {
                return HeartbeatAction::Close;
            }
            return HeartbeatAction::Idle;
        }
        if now.duration_since(self.last_inbound) >= self.idle_after {
            self.ping_sent_at = Some(now);
            return HeartbeatAction::SendPing;
        }
        HeartbeatAction::Idle
    }
}

struct DocumentContext {
    object_id: Uuid,
    checked_epoch: i64,
    permission_level: PermissionLevel,
}

/// What an open connection currently believes about its own authorization: the epoch its
/// permission was evaluated at and whether that permission writes. Both are re-sourced in place by
/// [`resource_connection_authorization`] once the workspace epoch moves.
struct ConnectionAuthorization {
    checked_epoch: i64,
    may_write: bool,
    editor_model: u32,
}

/// How many times one `update` may be re-sourced and retried after its commit-time epoch fence
/// refused it. Each retry is caused by a further authorization change committing while the update
/// was being applied, so this only bounds sustained authorization churn.
const EPOCH_RESOURCE_ATTEMPTS: usize = 3;

/// Re-evaluates this connection's authorization when the workspace `authz_epoch` no longer
/// matches the one it recorded (`domain-model-v1.md`: a WebSocket connection is a permission
/// cache, and an epoch mismatch means "回源", not "拒绝"). Reads the epoch before the permission,
/// exactly as [`reverify_open`] does, so the commit-time fence still closes the race with a
/// concurrent revocation.
///
/// Returns `true` when `authorization` was refreshed. A refused re-verification (no longer a
/// member, permission below `view`, Flow disabled) refreshes it to "may not write". A database
/// failure leaves it untouched and returns `false`, so the update is answered as before.
async fn resource_connection_authorization(
    state: &AppState,
    consumed: &ConsumedTicket,
    authorization: &mut ConnectionAuthorization,
) -> bool {
    let current = match authz::read_epoch(&state.db, consumed.workspace_id).await {
        Ok(epoch) => epoch,
        Err(err) => {
            tracing::warn!(workspace_id = %consumed.workspace_id, %err, "collab epoch re-source read failed");
            return false;
        }
    };
    if current == authorization.checked_epoch {
        return false;
    }
    match reverify_open(state, consumed).await {
        Ok(context) => {
            authorization.checked_epoch = context.checked_epoch;
            authorization.may_write = context.permission_level >= MINIMUM_COLLAB_WRITE_LEVEL;
            true
        }
        Err(OpenReverifyFailure::Rejected { .. }) => {
            authorization.checked_epoch = current;
            authorization.may_write = false;
            true
        }
        Err(OpenReverifyFailure::Draining(_) | OpenReverifyFailure::Indeterminate(_)) => false,
    }
}

enum OpenReverifyFailure {
    Rejected { code: RejectedCode, reason: &'static str },
    Draining(DrainSignal),
    Indeterminate(&'static str),
}

enum RegisterAfterBootstrapFailure {
    Limit(ConnectionLimit),
    Reverify(OpenReverifyFailure),
    RepeatedStale,
}

async fn fetch_document_object_id(
    db: &sea_orm::DatabaseConnection,
    document_id: Uuid,
) -> Result<Option<Uuid>, sea_orm::DbErr> {
    #[derive(FromQueryResult)]
    struct Row {
        object_id: Uuid,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT object_id FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(db)
    .await
    .map(|row| row.map(|r| r.object_id))
}

fn encode(frame: &Frame) -> Option<Message> {
    serde_json::to_string(frame).ok().map(Message::text)
}

async fn send(socket: &mut SessionSocket, frame: &Frame) {
    if let Some(msg) = encode(frame)
        && let Err(err) = socket.send(msg).await
    {
        tracing::debug!(error = %err, "collab session: send failed, connection is likely already gone");
    }
}

async fn close(socket: &mut SessionSocket, code: u16, reason: &str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.to_string().into(),
        })))
        .await;
}

/// The bare `rejected` frame for every *pre-write* refusal this module produces: handshake and
/// authorization failures, protocol/decode errors, and payload validation that runs before
/// `write::accept_update` is ever called. All of them are
/// [`WriteState::NotApplied`](super::frame::WriteState::NotApplied) by construction, which is why
/// this constructor pins the field rather than taking it as a parameter — a rejection produced
/// *after* a write attempt must not be built here at all, it must carry the `write_state` the
/// write path itself computed (see [`write::Rejected`](super::write::Rejected)).
const fn rejected_frame(document_id: Uuid, code: RejectedCode, recoverable: bool, update_id: Option<Uuid>) -> Frame {
    Frame::Rejected {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id,
        code,
        recoverable,
        write_state: WriteState::NotApplied,
        details: None,
        current_seq: None,
        current_frontier: None,
        audit_event_id: None,
    }
}

fn authorization_churn_frame(document_id: Uuid) -> Frame {
    Frame::Rejected {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: None,
        code: RejectedCode::AuthorizationChurn,
        recoverable: true,
        write_state: WriteState::NotApplied,
        details: Some(serde_json::json!({
            "retry_after_ms": crate::flow::policy::AUTHORIZATION_CHURN_RETRY_AFTER_MS,
        })),
        current_seq: None,
        current_frontier: None,
        audit_event_id: None,
    }
}

/// Runs one WebSocket session end to end. Consumes `socket` and never returns an error: every
/// failure this function can observe is either a clean protocol-level `rejected`/close (sent on
/// the wire) or a best-effort log, because by the time this runs the HTTP upgrade has already
/// completed and there is no more "the request failed" response left to give.
pub(in crate::flow) async fn run(
    socket: &mut SessionSocket,
    state: AppState,
    consumed: ConsumedTicket,
    authorization_notifications: bool,
    ready: tokio::sync::oneshot::Sender<()>,
) {
    let session_id = Uuid::new_v4();
    let document_id = consumed.document_id;
    let collab = runtime::runtime();

    // ---- hello ----
    let Some(hello) = read_handshake_frame(socket, document_id, HandshakePhase::Hello).await else {
        return;
    };
    let Frame::Hello {
        protocol_version,
        capabilities,
        ..
    } = hello
    else {
        reject_and_close(socket, document_id, RejectedCode::UnsupportedProtocol, "expected hello").await;
        return;
    };
    if protocol_version != PROTOCOL_VERSION {
        reject_and_close(
            socket,
            document_id,
            RejectedCode::UnsupportedProtocol,
            "unsupported protocol_version",
        )
        .await;
        return;
    }
    if let Some(unknown) = first_unknown_capability(&capabilities) {
        tracing::debug!(capability = %unknown, "collab session: rejecting hello with an unknown capability");
        reject_and_close(
            socket,
            document_id,
            RejectedCode::UnsupportedProtocol,
            "unknown hello capability",
        )
        .await;
        return;
    }
    let editor_model = if capabilities.iter().any(|c| c == "rich_page_v5") {
        5
    } else if capabilities.iter().any(|c| c == "rich_page_v4") {
        4
    } else {
        1
    };
    send(
        socket,
        &Frame::Hello {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec!["presence".to_string(), "rich_page_v4".into(), "rich_page_v5".into()],
            client_id: "server".to_string(),
            session_id,
        },
    )
    .await;

    // ---- open ----
    // Repeated epoch churn rejects this one `open`, not the connection. The client can wait for
    // the supplied backoff and send `open` again without spending a new one-shot ticket.
    let (mut registered, ctx, boot) = loop {
        let Some(open) = read_handshake_frame(socket, document_id, HandshakePhase::Open).await else {
            return;
        };
        if !socket.sign_in_is_live(&state.db, consumed.console_session_id).await {
            return;
        }
        let Frame::Open {
            document_id: opened_document_id,
            known_seq,
            known_frontier,
            ..
        } = open
        else {
            reject_and_close(socket, document_id, RejectedCode::InvalidUpdate, "expected open").await;
            return;
        };
        if opened_document_id != document_id {
            reject_and_close(
                socket,
                document_id,
                RejectedCode::Forbidden,
                "open.document_id does not match the ticket",
            )
            .await;
            return;
        }

        let ctx = match reverify_open(&state, &consumed).await {
            Ok(ctx) => ctx,
            Err(failure) => {
                if socket.sign_in_is_live(&state.db, consumed.console_session_id).await {
                    reject_open_failure(socket, document_id, failure).await;
                }
                return;
            }
        };

        let Ok(boot) = bootstrap::load(&state.db, document_id).await else {
            reject_and_close(socket, document_id, RejectedCode::ResyncRequired, "bootstrap failed").await;
            return;
        };

        if editor_model < 5 {
            let value = serde_json::json!({"snapshot_base64":BASE64.encode(&boot.snapshot),"tail_updates":boot.tail_updates.iter().map(|update|serde_json::json!({"bytes":BASE64.encode(&update.bytes)})).collect::<Vec<_>>()});
            if super::super::scope_editor::require_bootstrap_model(&value, editor_model).is_err() {
                reject_and_close(
                    socket,
                    document_id,
                    RejectedCode::UnsupportedProtocol,
                    "editor_upgrade_required",
                )
                .await;
                return;
            }
        }

        // Build the answer before registration so a commit cannot both appear in this direct
        // replay and be queued through the registry.
        let opening_frames =
            match plan_resume(&state.db, document_id, &boot, known_seq, known_frontier.as_deref()).await {
                Ok(frames) => frames,
                Err(refusal) => {
                    if refusal != ResumeRefusal::NotRequested {
                        tracing::debug!(
                            %document_id, ?refusal, ?known_seq,
                            "collab session: resume refused, falling back to a full snapshot"
                        );
                    }
                    vec![Frame::Snapshot {
                        protocol_version: PROTOCOL_VERSION,
                        document_id,
                        snapshot_seq: boot.snapshot_seq,
                        head_seq: boot.head_seq,
                        snapshot: BASE64.encode(&boot.snapshot),
                        tail_updates: boot
                            .tail_updates
                            .iter()
                            .map(|u| TailUpdate {
                                seq: u.seq,
                                update_id: u.update_id,
                                bytes: BASE64.encode(&u.bytes),
                                before_frontier: BASE64.encode(&u.before_frontier),
                                after_frontier: BASE64.encode(&u.after_frontier),
                            })
                            .collect(),
                        head_frontier: BASE64.encode(&boot.head_frontier),
                    }]
                }
            };

        if let Err(error) = super::compaction::begin_client_view(&state.db, document_id, &consumed.client_id).await {
            tracing::error!(%document_id, %error, "collab open could not persist its compaction lease");
            reject_and_close(
                socket,
                document_id,
                RejectedCode::ResyncRequired,
                "client view durability failed",
            )
            .await;
            return;
        }

        match register_after_bootstrap(&state, &collab.registry, &consumed, session_id, ctx).await {
            Ok((registered, ctx)) => {
                socket.authorization_close = registered.authorization_close.clone();
                let _ = ready.send(());
                if !socket.sign_in_is_live(&state.db, consumed.console_session_id).await {
                    collab.registry.unregister(document_id, session_id);
                    return;
                }
                if authorization_notifications {
                    let Ok(proof) = crate::flow::scope::authorize(
                        &state.db,
                        ctx.object_id,
                        consumed.user_id,
                        PermissionLevel::View,
                    )
                    .await
                    else {
                        collab.registry.unregister(document_id, session_id);
                        close(socket, 4403, "authorization revoked").await;
                        return;
                    };
                    let metadata = super::frame::ResourceAuthorization {
                        scope_id: proof.scope_id,
                        object_id: ctx.object_id,
                        authz_revision: proof.revision,
                        authority_sequence: 1,
                        session_id,
                        permitted_actions: super::frame::permitted_actions(proof.level, proof.resource_active),
                    };
                    collab
                        .registry
                        .initialize_resource_authorization(session_id, metadata.clone());
                    send(
                        socket,
                        &Frame::Resync {
                            protocol_version: PROTOCOL_VERSION,
                            document_id,
                            reason: "authorization_changed".into(),
                            minimum_snapshot_seq: None,
                            authorization: Some(metadata),
                        },
                    )
                    .await;
                }
                for frame in &opening_frames {
                    send(socket, frame).await;
                }
                break (registered, ctx, boot);
            }
            Err(RegisterAfterBootstrapFailure::Limit(limit)) => {
                send(socket, &connection_limit_frame(document_id, limit)).await;
                close(socket, LIMIT_EXCEEDED_CLOSE_CODE, "connection limit exceeded").await;
                return;
            }
            Err(RegisterAfterBootstrapFailure::Reverify(failure)) => {
                if socket.sign_in_is_live(&state.db, consumed.console_session_id).await {
                    reject_open_failure(socket, document_id, failure).await;
                }
                return;
            }
            Err(RegisterAfterBootstrapFailure::RepeatedStale) => {
                send(socket, &authorization_churn_frame(document_id)).await;
            }
        }
    };

    // ---- steady state ----
    // `limits-v1.md`'s three connection ceilings (`connections_per_user_max`/`_per_document_max`/
    // `_per_workspace_max`) were checked and reserved atomically above, after bootstrap load but
    // before any document content was sent. `open_documents_per_connection_max = 8` has no
    // counting to do: v0.4 scopes one WebSocket connection to exactly the one `document_id` its
    // ticket was issued for (`frame.rs`'s own doc comment), so that ceiling is met structurally by
    // every connection, not enforced by counting.
    // The "join" half of presence fan-out. `SessionRegistry::broadcast` only reaches sessions that
    // were already connected when a peer's `presence` frame arrived, so without this a session
    // joining a document sees an empty document until every peer happens to refresh — up to a full
    // `presence_ttl_seconds_max`. Read-only: sending these neither creates nor refreshes any entry,
    // so a joining session cannot keep a departed peer's cursor alive. Sent directly on the socket
    // (not through the registry) because it is addressed to this one session, and before the loop
    // below starts so it can never overtake a live `presence` broadcast for the same peer.
    for peer in collab.registry.presence_snapshot(document_id, Some(session_id)) {
        send(
            socket,
            &Frame::Presence {
                protocol_version: PROTOCOL_VERSION,
                document_id,
                session_id: peer.session_id,
                payload: peer.payload,
                ttl_seconds: None,
                actor: Some(PresenceActor { user_id: peer.user_id }),
            },
        )
        .await;
    }

    let mut authorization = ConnectionAuthorization {
        checked_epoch: ctx.checked_epoch,
        may_write: ctx.permission_level >= MINIMUM_COLLAB_WRITE_LEVEL,
        editor_model,
    };
    let mut frame_limiter = RateLimiter::new(FRAMES_PER_CONNECTION_PER_SECOND, FRAME_BURST_MAX);
    let mut update_limiter = RateLimiter::new(UPDATES_PER_CONNECTION_PER_SECOND, UPDATE_BURST_MAX);
    // `collab-protocol-v1.md` "accepted 出站顺序": "snapshot.head_seq=H 后第一条 accepted 只能是
    // H+1". Registration happens strictly after the snapshot above was already loaded, so a commit
    // landing in that (necessarily nonzero) gap would otherwise reach this session's channel as an
    // unannounced jump straight to some seq > H+1 -- this sequencer is what turns that into a
    // detected, resolved gap instead of a silent one.
    let mut sequencer = EgressSequencer::after_snapshot(boot.head_seq);
    // `Frame::Update` and its paired `Frame::Accepted` (same `update_id`) always arrive back to
    // back on this channel -- `write::accept_update` is their one broadcast call site and always
    // sends both for one commit -- but a `presence` broadcast from another task can still land
    // between them (`SessionRegistry::broadcast` locks/unlocks per call, not across the pair), so
    // pairing is done by `update_id`, not "the very next frame".
    let mut pending_updates: HashMap<Uuid, Frame> = HashMap::new();
    // The ticket-bound document is the first attempted open. v0.4 never admits a second document
    // on this socket, but counting repeated `open` abuse still makes the frozen
    // `open_documents` limit_kind observable on the ninth attempted subscription.
    let mut open_attempts = 1u64;
    // `collab-protocol-v1.md`'s "连续 3 次" for `server_rejected`. Lives here, per connection, for
    // the same reason `open_attempts` does: it is a property of this socket's history.
    let mut server_rejected_streak = ServerRejectedStreak::new();
    // `collab-protocol-v1.md`'s `ping/pong` heartbeat, server side. A half-open TCP connection
    // produces neither a `Close` frame nor a read error, so without this the `select!` below would
    // park forever on a peer that is already gone while still holding its `limits-v1.md` connection
    // slot. The ticker's period matches the idle threshold so at most two ticks (one to send the
    // `ping`, one to observe no answer) are ever needed.
    let mut heartbeat = Heartbeat::new(HEARTBEAT_IDLE, Instant::now());
    let mut heartbeat_ticks = tokio::time::interval(HEARTBEAT_IDLE);
    heartbeat_ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The interval's first tick completes immediately; consume it here so the first real evaluation
    // happens one full period in, not at connection time.
    heartbeat_ticks.tick().await;

    'session: loop {
        tokio::select! {
            biased;
            _ = heartbeat_ticks.tick() => {
                match heartbeat.evaluate_at(Instant::now()) {
                    HeartbeatAction::Idle => {}
                    HeartbeatAction::SendPing => {
                        send(socket, &Frame::Ping {
                            protocol_version: PROTOCOL_VERSION,
                            nonce: Uuid::new_v4().to_string(),
                        }).await;
                    }
                    HeartbeatAction::Close => {
                        close(socket, CLOSE_GOING_AWAY, "heartbeat timeout").await;
                        break;
                    }
                }
            }
            event = registered.next_event() => {
                match event {
                    Some(OutboundEvent::Frame(frame, encoded_len)) => {
                        // Releases this frame's slow-consumer queue charge (`registry.rs`'s
                        // `SessionHandle::deliver`) the moment it leaves the channel, regardless of
                        // whether it is forwarded immediately, buffered for pairing, or dropped as
                        // a stale duplicate below -- the ceiling bounds channel backlog, not any
                        // further in-process buffering.
                        registered.record_dequeued(encoded_len);
                        if editor_model < 5 && matches!(*frame,Frame::Update{..}) && super::super::scope_editor::require_model(&state.db,ctx.object_id,editor_model).await.is_err() {reject_and_close(socket,document_id,RejectedCode::UnsupportedProtocol,"editor_upgrade_required").await;return;}
                        handle_outbound_frame(
                            &state.db,
                            document_id,
                            socket,
                            &mut sequencer,
                            &mut pending_updates,
                            *frame,
                        )
                        .await;
                    }
                    Some(OutboundEvent::ControlFrame(frame)) => {
                        handle_outbound_frame(
                            &state.db,
                            document_id,
                            socket,
                            &mut sequencer,
                            &mut pending_updates,
                            *frame,
                        )
                        .await;
                    }
                    Some(OutboundEvent::Close { code, reason }) => {
                        drop(registered);
                        close(socket, code, &reason).await;
                        break;
                    }
                    None => break,
                }
            }
            incoming = socket.recv() => {
                let Some(incoming) = incoming else { break };
                let Ok(message) = incoming else { break };
                // Any inbound frame -- `pong`, `update`, `presence`, even a transport-level
                // ping/pong -- proves the peer is alive and clears an outstanding heartbeat.
                heartbeat.record_inbound(Instant::now());
                match message {
                    Message::Close(_) => break,
                    Message::Text(text) => {
                        // `collab-protocol-v1.md`'s "「被答复的」这个限定词是承重的". The default is
                        // what every early return below inherits without saying anything, and it
                        // is the one that keeps the connection; the two paths that mean something
                        // else say so explicitly.
                        let mut streak_effect = StreakEffect::OtherAnswer;
                        'answered: {
                        if text.len() > WEBSOCKET_FRAME_BYTES_MAX {
                            send(socket, &limit_exceeded_frame(document_id, "websocket_frame_bytes", WEBSOCKET_FRAME_BYTES_MAX as u64, Some(text.len() as u64), None)).await;
                            break 'answered;
                        }
                        // `limits-v1.md`: "frames_per_connection_per_second... 持续洪泛在 decode 前
                        // 限流" -- checked before the frame is even parsed.
                        let frame_outcome = frame_limiter.take();
                        if !frame_outcome.admitted {
                            send(socket, &answering_update(limit_exceeded_frame(document_id, "frame_rate", FRAMES_PER_CONNECTION_PER_SECOND, None, Some(RATE_LIMIT_RETRY_AFTER_MS)), peek_update_id(text.as_str()))).await;
                        }
                        if frame_outcome.force_close {
                            close(socket, LIMIT_EXCEEDED_CLOSE_CODE, "sustained frame rate exceeded").await;
                            break 'session;
                        }
                        if !frame_outcome.admitted {
                            break 'answered;
                        }
                        let Ok(frame) = serde_json::from_str::<Frame>(text.as_str()) else {
                            send(socket, &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, peek_update_id(text.as_str()))).await;
                            break 'answered;
                        };
                        if !matches!(frame, Frame::Update { .. }) {
                            streak_effect = StreakEffect::NotAnUpdate;
                        }
                        if matches!(frame, Frame::Update { .. }) {
                            // `error-mapping-v1.md`'s `drain` reason: "实例/workspace 正在停止接收
                            // 或排空连接". `reverify_open` already refuses a *handshake* against a
                            // draining workspace and `SessionRegistry::drain_workspace`/`drain_all`
                            // close the sessions live at the instant a drain starts, but neither
                            // covers the frame already in flight on this socket when that happened
                            // -- without this check it would still be committed to the canonical
                            // document by an instance that has announced it stopped accepting
                            // work. Checked only for `update` frames: those are the "new work" a
                            // drain refuses, and this is a process-global lock, not something to
                            // take on every `ping`/`presence` frame at 30/s per connection.
                            if let Some(signal) = collab.workspace_drain_signal(consumed.workspace_id) {
                                reject_drain_and_close(socket, document_id, signal).await;
                                break 'session;
                            }
                            let update_outcome = update_limiter.take();
                            if !update_outcome.admitted {
                                let refused_update_id = match &frame {
                                    Frame::Update { update_id, .. } => Some(*update_id),
                                    _ => None,
                                };
                                send(socket, &answering_update(limit_exceeded_frame(document_id, "update_rate", UPDATES_PER_CONNECTION_PER_SECOND, None, Some(RATE_LIMIT_RETRY_AFTER_MS)), refused_update_id)).await;
                            }
                            if update_outcome.force_close {
                                close(socket, LIMIT_EXCEEDED_CLOSE_CODE, "sustained update rate exceeded").await;
                                break 'session;
                            }
                            if !update_outcome.admitted {
                                // The path `collab-protocol-v1.md` names first among the leaks:
                                // this update was refused by the rate limiter, which is an answer
                                // like any other, so the run ends here. It reaches the streak
                                // through the *same* statement every other pre-answer refusal
                                // does — see `StreakEffect::OtherAnswer`.
                                break 'answered;
                            }
                        }
                        handle_client_frame(
                            &state,
                            collab,
                            document_id,
                            ctx.object_id,
                            session_id,
                            consumed.user_id,
                            &consumed.client_id,
                            &consumed,
                            &mut authorization,
                            frame,
                            socket,
                            &mut sequencer,
                            &mut pending_updates,
                            &mut open_attempts,
                            &mut streak_effect,
                        )
                        .await;
                        }
                        server_rejected_streak.apply(streak_effect);
                        // The connection survives any single `server_rejected` -- what was refused
                        // is the update, not the session -- and is given up on only once the
                        // frozen streak is unbroken. The third `rejected` frame has already left
                        // the socket at this point (contract: "先把第 3 条 rejected 帧发出去再关").
                        if let Some(close_code) = server_rejected_streak.close_code_if_exhausted() {
                            close(
                                socket,
                                close_code,
                                "three consecutive updates were permanently refused",
                            )
                            .await;
                            break 'session;
                        }
                    }
                    Message::Binary(bytes) => {
                        if bytes.len() > WEBSOCKET_FRAME_BYTES_MAX {
                            send(socket, &limit_exceeded_frame(document_id, "websocket_frame_bytes", WEBSOCKET_FRAME_BYTES_MAX as u64, Some(bytes.len() as u64), None)).await;
                        } else {
                            send(socket, &rejected_frame(document_id, RejectedCode::UnsupportedProtocol, false, None)).await;
                            close(socket, ws_close_code_for(RejectedCode::UnsupportedProtocol), "binary frames are not supported").await;
                            break 'session;
                        }
                    }
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
        }
    }

    collab.registry.unregister(document_id, session_id);
}

/// One frame off this session's outbound channel, run through [`EgressSequencer`]
/// (`collab-protocol-v1.md` "accepted 出站顺序").
///
/// `Frame::Update` never carries a seq itself -- its paired `Frame::Accepted` (same `update_id`,
/// always broadcast immediately after it, `write::accept_update`'s one broadcast call site) does
/// -- so an incoming `Update` is only ever buffered in `pending_updates` here, never forwarded on
/// its own; the decision of whether (and what else) to forward is made entirely when its `Accepted`
/// arrives. Every other frame type (`presence`, etc.) passes straight through untouched.
async fn handle_outbound_frame(
    db: &sea_orm::DatabaseConnection,
    document_id: Uuid,
    socket: &mut SessionSocket,
    sequencer: &mut EgressSequencer,
    pending_updates: &mut HashMap<Uuid, Frame>,
    frame: Frame,
) {
    if let Frame::Update { update_id, .. } = &frame {
        pending_updates.insert(*update_id, frame);
        return;
    }
    let Frame::Accepted {
        head_seq, update_id, ..
    } = &frame
    else {
        send(socket, &frame).await;
        return;
    };
    let head_seq = *head_seq;
    let paired_update = pending_updates.remove(update_id);

    match sequencer.evaluate(head_seq) {
        SeqDecision::InOrder => {
            if let Some(paired_update) = &paired_update {
                send(socket, paired_update).await;
            }
            send(socket, &frame).await;
        }
        // Already forwarded (or never will be, past a prior resync) -- drop silently.
        // `collab-protocol-v1.md`: "seq<=last_applied_seq 是幂等重复，忽略".
        SeqDecision::Duplicate | SeqDecision::ResyncPending => {}
        SeqDecision::Gap {
            missing_from,
            missing_to,
        } => {
            let plan = plan_gap_resolution(
                db,
                document_id,
                missing_from,
                missing_to,
                head_seq,
                paired_update,
                frame,
            )
            .await;
            match plan {
                GapResolution::Backfilled { frames, advance_to } => {
                    sequencer.resolve_gap(advance_to);
                    for f in &frames {
                        send(socket, f).await;
                    }
                }
                GapResolution::Resync { frame } => {
                    sequencer.give_up_and_resync();
                    send(socket, &frame).await;
                }
            }
        }
    }
}

/// What [`plan_gap_resolution`] decided to do about one [`SeqDecision::Gap`], separated from
/// actually sending anything so the decision itself -- including the real `collab_updates` read --
/// is testable without a live [`SessionSocket`].
enum GapResolution {
    /// Every frame to send, in order: one synthesized `update`+`accepted` pair per backfilled row,
    /// then the paired `update` (if any) and the notice that revealed the gap. `advance_to` is the
    /// seq [`EgressSequencer::resolve_gap`] should be called with.
    Backfilled { frames: Vec<Frame>, advance_to: i64 },
    /// Backfill came up short (compacted rows, or a query failure): the one `resync` frame to
    /// send, and the seq [`EgressSequencer::give_up_and_resync`] should be called with. Per
    /// `collab-protocol-v1.md` ("禁止先发 N"), the notice that revealed the gap is never included.
    Resync { frame: Frame },
}

/// The `SeqDecision::Gap` branch of [`handle_outbound_frame`]: backfill `[missing_from,
/// missing_to]` from `collab_updates` and plan forwarding it followed by the notice that revealed
/// the gap, or -- if backfill comes up short -- plan a `resync` instead. Pure decision-making plus
/// one database read; no socket I/O, so a real-database test can call this directly.
async fn plan_gap_resolution(
    db: &sea_orm::DatabaseConnection,
    document_id: Uuid,
    missing_from: i64,
    missing_to: i64,
    revealing_seq: i64,
    paired_update: Option<Frame>,
    revealing_frame: Frame,
) -> GapResolution {
    let expected_count = missing_to - missing_from + 1;
    let backfill = bootstrap::fetch_update_range(db, document_id, missing_from, missing_to).await;
    let complete_backfill = match backfill {
        Ok(rows) if i64::try_from(rows.len()).is_ok_and(|count| count == expected_count) => Some(rows),
        Ok(_) => None,
        Err(err) => {
            tracing::warn!(error = %err, %document_id, missing_from, missing_to, "collab session: egress gap backfill query failed");
            None
        }
    };

    let Some(rows) = complete_backfill else {
        tracing::warn!(
            %document_id, missing_from, missing_to,
            "collab session: egress gap could not be fully backfilled, sending resync(outbound_gap)"
        );
        return GapResolution::Resync {
            frame: Frame::Resync {
                protocol_version: PROTOCOL_VERSION,
                document_id,
                reason: "outbound_gap".to_string(),
                minimum_snapshot_seq: Some(missing_from.saturating_sub(1)),
                authorization: None,
            },
        };
    };

    let mut frames = Vec::with_capacity(rows.len().saturating_mul(2) + 2);
    for row in rows {
        frames.push(Frame::Update {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            update_id: row.update_id,
            base_frontier: BASE64.encode(&row.before_frontier),
            bytes: BASE64.encode(&row.bytes),
            idempotency_key: None,
            origin: row.origin_client_id.unwrap_or_default(),
            message: None,
        });
        frames.push(Frame::Accepted {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            update_id: row.update_id,
            head_seq: row.seq,
            head_frontier: BASE64.encode(&row.after_frontier),
            projection_seq: row.projection_seq,
            event_id: row.event_id,
        });
    }
    if let Some(paired_update) = paired_update {
        frames.push(paired_update);
    }
    frames.push(revealing_frame);
    GapResolution::Backfilled {
        frames,
        advance_to: revealing_seq,
    }
}

/// Why a client's `open{known_seq, known_frontier}` could not be resumed, and the connection has
/// to fall back to a full `snapshot` bootstrap instead. Every variant is a normal, expected
/// outcome — never an error the client is told about beyond receiving a `snapshot` rather than the
/// `ack` + replay a resume produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResumeRefusal {
    /// No `known_seq`/`known_frontier` pair was supplied: a first connection, not a reconnect.
    /// Both are required — resuming on `known_seq` alone would let a client whose local state had
    /// diverged (a partially-applied update, a crashed tab that never persisted its outbox)
    /// silently continue from a position it does not actually hold.
    NotRequested,
    /// `known_seq` is outside `[snapshot_seq, head_seq]`: either behind the retained history
    /// boundary (v0.8 compaction) or ahead of the canonical head, which no client may legitimately
    /// be.
    OutOfRange,
    /// The frontier the client claims at `known_seq` is not the one the server recorded there.
    FrontierMismatch,
    /// `(known_seq, head_seq]` is not fully readable from `collab_updates`, or a retained
    /// frontier in it does not decode.
    HistoryUnavailable,
    /// `known_frontier` is not base64 of a well-formed version vector, so it cannot match any
    /// recorded frontier.
    InvalidFrontier,
}

/// Version-vector equality between a decoded client frontier and a retained one. Retained
/// frontiers may be stored in a legacy byte order, so bytes are never compared directly.
fn resume_frontier_matches(known: &[u8], retained: &[u8]) -> Result<bool, ResumeRefusal> {
    collab_core::LoroCollabEngine::frontiers_equivalent(known, retained).map_err(|error| {
        tracing::warn!(%error, "collab session: a retained frontier failed to decode");
        ResumeRefusal::HistoryUnavailable
    })
}

/// `collab-protocol-v1.md`'s `open document_id, known_seq, known_frontier` → reconnect resume.
///
/// A client that reconnects already holding the document up to `known_seq` does not need the
/// snapshot back; it needs the accepted stream it missed. This plans exactly that: the frames
/// `(known_seq, head_seq]` would have produced had the connection never dropped, in strict seq
/// order, so the resumed subscription rejoins the live stream at `head_seq + 1` with the same
/// [`EgressSequencer`] invariant a fresh `snapshot` establishes.
///
/// Deliberately reuses [`bootstrap::fetch_update_range`] — the same persisted-receipt read the
/// outbound gap backfill uses — rather than re-applying CRDT bytes, and refuses (falling back to a
/// full bootstrap) on any doubt: `collab-protocol-v1.md` forbids guessing across a seq gap, and a
/// full `snapshot` is always a correct answer to `open`.
async fn plan_resume(
    db: &sea_orm::DatabaseConnection,
    document_id: Uuid,
    boot: &bootstrap::BootstrapResult,
    known_seq: Option<i64>,
    known_frontier: Option<&str>,
) -> Result<Vec<Frame>, ResumeRefusal> {
    let (Some(known_seq), Some(known_frontier)) = (known_seq, known_frontier) else {
        return Err(ResumeRefusal::NotRequested);
    };
    // `known_seq >= boot.snapshot_seq` is also what bounds the size of the replay, and that is a
    // load-bearing dependency on `bootstrap::load` rather than a check this function performs:
    //
    //   * this bound makes the replay range `(known_seq, head_seq]` a **subset** of the tail
    //     interval `(snapshot_seq, head_seq]` that `boot` already carries;
    //   * `bootstrap::load` has already enforced `BOOTSTRAP_DECODED_BYTES_MAX` (8 MiB) and
    //     `BOOTSTRAP_RESPONSE_BYTES_MAX` over exactly that tail interval, before this function is
    //     ever called (`bootstrap.rs`: the `(snapshot_seq,head_seq]` read, then
    //     `check_bootstrap_decoded_bytes` / `check_bootstrap_response_bytes`);
    //   * the replay's own re-read below is upper-bounded by `boot.head_seq`, not by the live
    //     head, so commits landing after the bootstrap cannot enlarge it either.
    //
    // So an unbounded replay is structurally impossible: a client cannot pick a `known_seq` whose
    // replay is larger than a bootstrap this server would already have refused to build. There is
    // deliberately no second byte ceiling here — a duplicated one could drift from the bootstrap
    // ceiling and would then either reject resumes the loader accepts or, worse, accept replays it
    // would not.
    //
    // ⚠️ If `bootstrap::load` ever stops enforcing those two ceilings over the whole
    // `(snapshot_seq, head_seq]` interval — or if this range check is ever loosened below
    // `snapshot_seq` — resume becomes an unbounded-response amplifier and needs its own ceiling.
    if known_seq < boot.snapshot_seq || known_seq > boot.head_seq {
        return Err(ResumeRefusal::OutOfRange);
    }
    let known_bytes = BASE64
        .decode(known_frontier)
        .map_err(|_| ResumeRefusal::InvalidFrontier)?;
    if collab_core::LoroCollabEngine::canonical_frontier(&known_bytes).is_err() {
        return Err(ResumeRefusal::InvalidFrontier);
    }

    // The `ack` that confirms the resume point back to the client. Sent whether or not there is
    // anything to replay, so "resumed, you are already at head" is distinguishable from a stalled
    // server -- a resumed `open` otherwise produces no response at all when `known_seq == head_seq`.
    let confirmation = Frame::Ack {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        seq: known_seq,
        frontier: known_frontier.to_string(),
    };

    if known_seq == boot.head_seq {
        if !resume_frontier_matches(&known_bytes, &boot.head_frontier)? {
            return Err(ResumeRefusal::FrontierMismatch);
        }
        #[cfg(test)]
        if std::env::var_os("SYLVODE_FLOW_TEST_MUTATION_EMPTY_RESUME_ZERO_FRAMES").is_some() {
            return Ok(Vec::new());
        }
        return Ok(vec![confirmation]);
    }

    let expected_count = boot.head_seq - known_seq;
    let rows = match bootstrap::fetch_update_range(db, document_id, known_seq + 1, boot.head_seq).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, %document_id, known_seq, "collab session: resume backfill query failed");
            return Err(ResumeRefusal::HistoryUnavailable);
        }
    };
    if !i64::try_from(rows.len()).is_ok_and(|count| count == expected_count) {
        return Err(ResumeRefusal::HistoryUnavailable);
    }
    // The client's claimed frontier must be the one the first replayed update was authored on
    // top of, and the replay must land exactly on the head this bootstrap observed. Checking both
    // ends is what makes the replay a continuation of *this* client's state rather than a stream
    // of bytes it cannot apply.
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return Err(ResumeRefusal::HistoryUnavailable);
    };
    if !resume_frontier_matches(&known_bytes, &first.before_frontier)? {
        return Err(ResumeRefusal::FrontierMismatch);
    }
    if !resume_frontier_matches(&last.after_frontier, &boot.head_frontier)? {
        return Err(ResumeRefusal::HistoryUnavailable);
    }

    let mut frames = Vec::with_capacity(rows.len().saturating_mul(2) + 1);
    frames.push(confirmation);
    for row in rows {
        frames.push(Frame::Update {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            update_id: row.update_id,
            base_frontier: BASE64.encode(&row.before_frontier),
            bytes: BASE64.encode(&row.bytes),
            idempotency_key: None,
            origin: row.origin_client_id.unwrap_or_default(),
            message: None,
        });
        frames.push(Frame::Accepted {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            update_id: row.update_id,
            head_seq: row.seq,
            head_frontier: BASE64.encode(&row.after_frontier),
            projection_seq: row.projection_seq,
            event_id: row.event_id,
        });
    }
    Ok(frames)
}

async fn reverify_open(state: &AppState, consumed: &ConsumedTicket) -> Result<DocumentContext, OpenReverifyFailure> {
    let document_id = consumed.document_id;
    let object_id = match fetch_document_object_id(&state.db, document_id).await {
        Ok(Some(object_id)) => object_id,
        Ok(None) => {
            return Err(OpenReverifyFailure::Rejected {
                code: RejectedCode::NotFound,
                reason: "document not found",
            });
        }
        Err(err) => {
            tracing::warn!(%document_id, %err, "collab open document lookup failed");
            return Err(OpenReverifyFailure::Indeterminate("document lookup failed"));
        }
    };
    if let Some(signal) = runtime::runtime().workspace_drain_signal(consumed.workspace_id) {
        return Err(OpenReverifyFailure::Draining(signal));
    }
    // `ADR-0012` §3.1: `checked_epoch` is "the epoch permission was computed against", and every
    // update this connection later commits is fenced against it (`write::run_locked_phase` ->
    // `authz::fence_epoch_for_share`). It therefore has to be read no later than the permission
    // read it fences. Reading it afterwards -- as this did -- meant a revocation committing
    // between the two reads was folded into `checked_epoch` itself, so the commit-time fence
    // compared the post-revocation epoch against itself and every subsequent write on this
    // connection sailed through on permission that had already been taken away. The fence only
    // compares epochs, so the order of these two reads is the entire barrier.
    let checked_epoch = match authz::read_epoch(&state.db, consumed.workspace_id).await {
        Ok(epoch) => epoch,
        Err(err) if err.kind() == ApiErrorKind::NotFound => {
            return Err(OpenReverifyFailure::Rejected {
                code: RejectedCode::FeatureDisabled,
                reason: "flow is not enabled",
            });
        }
        Err(err) => {
            tracing::warn!(workspace_id = %consumed.workspace_id, %err, "collab open epoch lookup failed");
            return Err(OpenReverifyFailure::Indeterminate("epoch lookup failed"));
        }
    };
    let flow_enabled = match crate::flow::repository::fetch_flow_enabled(&state.db, consumed.workspace_id).await {
        Ok(flow_enabled) => flow_enabled,
        Err(err) => {
            tracing::warn!(workspace_id = %consumed.workspace_id, %err, "collab open feature lookup failed");
            return Err(OpenReverifyFailure::Indeterminate("feature lookup failed"));
        }
    };
    if !flow_enabled {
        return Err(OpenReverifyFailure::Rejected {
            code: RejectedCode::FeatureDisabled,
            reason: "flow is not enabled",
        });
    }
    let role = match workspace_member_role(
        &state.db,
        consumed.workspace_id,
        consumed.user_id,
        consumed.console_session_id,
    )
    .await
    {
        Ok(Some(role)) => role,
        Ok(None) => {
            return Err(OpenReverifyFailure::Rejected {
                code: RejectedCode::Forbidden,
                reason: "not a workspace member",
            });
        }
        Err(err) => {
            tracing::warn!(workspace_id = %consumed.workspace_id, user_id = %consumed.user_id, %err, "collab open membership lookup failed");
            return Err(OpenReverifyFailure::Indeterminate("membership lookup failed"));
        }
    };
    let level = match authz::effective_permission(
        &state.db,
        consumed.workspace_id,
        object_id,
        COLLAB_SESSION_PRINCIPAL_KIND,
        consumed.user_id,
        &role,
    )
    .await
    {
        Ok(level) => level,
        Err(err) => {
            tracing::warn!(workspace_id = %consumed.workspace_id, user_id = %consumed.user_id, %object_id, ?err, "collab open permission lookup failed");
            return Err(OpenReverifyFailure::Indeterminate("permission lookup failed"));
        }
    };
    if !permission_admits_session(level) {
        return Err(OpenReverifyFailure::Rejected {
            code: RejectedCode::Forbidden,
            reason: "insufficient permission",
        });
    }
    Ok(DocumentContext {
        object_id,
        checked_epoch,
        permission_level: level,
    })
}

async fn register_after_bootstrap(
    state: &AppState,
    registry: &super::registry::SessionRegistry,
    consumed: &ConsumedTicket,
    session_id: Uuid,
    mut context: DocumentContext,
) -> Result<(super::registry::RegisteredSession, DocumentContext), RegisterAfterBootstrapFailure> {
    let mut stale_rechecks = 0usize;
    loop {
        match registry.register_ticket(consumed, context.object_id, session_id, context.checked_epoch) {
            Ok(registered) => return Ok((registered, context)),
            Err(RegistrationError::Limit(limit)) => return Err(RegisterAfterBootstrapFailure::Limit(limit)),
            Err(RegistrationError::StaleAuthorization) => {
                if stale_rechecks >= STALE_OPEN_RECHECK_ATTEMPTS {
                    return Err(RegisterAfterBootstrapFailure::RepeatedStale);
                }
                stale_rechecks += 1;
                context = reverify_open(state, consumed)
                    .await
                    .map_err(RegisterAfterBootstrapFailure::Reverify)?;
            }
        }
    }
}

async fn reject_open_failure(socket: &mut SessionSocket, document_id: Uuid, failure: OpenReverifyFailure) {
    match failure {
        OpenReverifyFailure::Rejected { code, reason } => {
            reject_and_close(socket, document_id, code, reason).await;
        }
        OpenReverifyFailure::Draining(signal) => {
            reject_drain_and_close(socket, document_id, signal).await;
        }
        OpenReverifyFailure::Indeterminate(operation) => {
            tracing::warn!(%document_id, operation, "collab open authorization indeterminate; draining for retry");
            reject_drain_and_close(socket, document_id, DrainSignal::new(CONNECTION_LIMIT_RETRY_AFTER_MS)).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_client_frame(
    state: &AppState,
    collab: &runtime::CollabRuntime,
    document_id: Uuid,
    object_id: Uuid,
    session_id: Uuid,
    actor_id: Uuid,
    origin_client_id: &str,
    consumed: &ConsumedTicket,
    authorization: &mut ConnectionAuthorization,
    frame: Frame,
    socket: &mut SessionSocket,
    sequencer: &mut EgressSequencer,
    pending_updates: &mut HashMap<Uuid, Frame>,
    open_attempts: &mut u64,
    // Pre-set by the caller to `StreakEffect::OtherAnswer` for an `update` and to
    // `StreakEffect::NotAnUpdate` for everything else, so this function only ever has to speak up
    // for the one outcome that *extends* a run. There is deliberately no "reset" call anywhere in
    // here: the reset is the default the caller already holds, which is what makes it impossible
    // for a new early return in this function to leak a run across itself.
    streak_effect: &mut StreakEffect,
) {
    // `open_documents_per_connection_max`'s structural guarantee (see [`is_reopen_attempt`]): a
    // client sending `open` again after the handshake must never be treated as opening a second
    // document. This does not change behavior from before this function was refactored to name it
    // -- `Frame::Open` landed in the same `invalid_update`-and-stay-open catch-all below either
    // way -- it only isolates the one decision that makes the ceiling structural into something
    // independently unit-testable.
    if is_reopen_attempt(&frame) {
        *open_attempts = open_attempts.saturating_add(1);
        if *open_attempts > OPEN_DOCUMENTS_PER_CONNECTION_MAX {
            send(
                socket,
                &limit_exceeded_frame(
                    document_id,
                    "open_documents",
                    OPEN_DOCUMENTS_PER_CONNECTION_MAX,
                    Some(*open_attempts),
                    None,
                ),
            )
            .await;
            return;
        }
        send(
            socket,
            &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
        )
        .await;
        return;
    }

    match frame {
        Frame::Update {
            document_id: frame_document_id,
            update_id,
            bytes,
            idempotency_key,
            message,
            ..
        } => {
            // A connection admitted read-only may since have been granted `edit`: its open-time
            // permission is a cache too, re-sourced when the epoch has moved.
            if !authorization.may_write {
                resource_connection_authorization(state, consumed, authorization).await;
            }
            if !authorization.may_write {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::PolicyRejected, false, Some(update_id)),
                )
                .await;
                return;
            }
            if frame_document_id != document_id {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, Some(update_id)),
                )
                .await;
                return;
            }
            let mut resourcing_attempts = 0usize;
            let outcome = loop {
                // Decoded per attempt rather than cloned: a retry (below) is rare, and this keeps
                // the common single-attempt path free of a copy of the update bytes.
                let Ok(raw_bytes) = BASE64.decode(&bytes) else {
                    send(
                        socket,
                        &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, Some(update_id)),
                    )
                    .await;
                    return;
                };
                let outcome = write::accept_update_model(
                    &state.db,
                    &collab.cache,
                    &collab.coordinator,
                    &collab.registry,
                    &collab.snapshot,
                    crate::config::runtime().flow.dispatch_max_attempts,
                    Some(session_id),
                    UpdateRequest {
                        // The client re-encodes its unsent edits on a `rebase` answer.
                        rebase_policy: write::RebasePolicy::ClientRebases,
                        document_id,
                        update_id,
                        bytes: raw_bytes,
                        idempotency_key: idempotency_key.clone(),
                        // Not the client's frame key: see `write::UpdateRequest::event_idempotency_key`
                        // for why the WebSocket surface must not record a free-form, per-document key
                        // in the workspace-scoped `business_events` index. This surface's replay key is
                        // `update_id`, which the protocol already requires a retrying client to reuse.
                        event_idempotency_key: None,
                        origin_client_id: Some(origin_client_id.to_string()),
                        message: message.clone(),
                        actor_id,
                        // A WebSocket session is authenticated by an `ADR-0007` ticket, which is issued
                        // to a JWT user; there is no bot path onto this socket.
                        actor_is_bot: false,
                        workspace_id: if let Some(id) = fetch_object_workspace_id(state, object_id).await {
                            id
                        } else {
                            send(
                                socket,
                                &rejected_frame(document_id, RejectedCode::NotFound, false, Some(update_id)),
                            )
                            .await;
                            return;
                        },
                        checked_epoch: authorization.checked_epoch,
                        expected_frontier: None,
                        // The WebSocket collab surface declaring itself, the same way
                        // `routes::flow::request_origin` resolves the HTTP surfaces — `events-v1.md`'s
                        // "`source` 由服务端按 Web/REST/MCP/CLI/worker 覆盖". `session` is this
                        // connection's server-generated session id and `client_id` is the
                        // `ADR-0007` ticket handshake's client id; `tool`/`request`/`service` do not
                        // apply to a WebSocket frame and are omitted. Each accepted `update` frame is
                        // its own first request, so it roots its own correlation and has no causation.
                        origin: CommandOrigin::first_request(
                            EventSource::new(EventSurface::Web)
                                .with_session(session_id.to_string())
                                .with_client_id(origin_client_id),
                        ),
                    },
                    authorization.editor_model,
                )
                .await;
                // `domain-model-v1.md` (`authz_epoch`, 2026-10-10): the epoch this connection
                // recorded is a cache. The write path's only `policy_rejected` is its commit-time
                // epoch fence, so that answer means "the epoch moved", not "this actor may not
                // write": re-evaluate the actor's level at the current epoch and retry while it
                // still writes; only a level below `edit` is answered `policy_rejected`.
                if let Ok(AcceptOutcome::Rejected(rejected)) = &outcome
                    && rejected.code == RejectedCode::PolicyRejected
                    && resourcing_attempts < EPOCH_RESOURCE_ATTEMPTS
                    && resource_connection_authorization(state, consumed, authorization).await
                    && authorization.may_write
                {
                    resourcing_attempts += 1;
                    continue;
                }
                break outcome;
            };

            match outcome {
                Ok(AcceptOutcome::Accepted(accepted)) => {
                    if accepted.should_advance_snapshot {
                        crate::flow::collab::snapshot::spawn_background(
                            &collab.snapshot,
                            state.db.clone(),
                            document_id,
                        );
                    }
                    // Peers other than the committer already received the `update`+`accepted`
                    // pair from `write::accept_update` itself (this instance's single broadcast
                    // call site, still inside the coordinator permit). The committer is excluded
                    // from that registry broadcast, so its receipt enters the same sequencer below
                    // directly; it still never bypasses sequence validation.
                    let frame = Frame::Accepted {
                        protocol_version: PROTOCOL_VERSION,
                        document_id,
                        update_id: accepted.update_id,
                        head_seq: accepted.head_seq,
                        head_frontier: BASE64.encode(&accepted.head_frontier),
                        projection_seq: accepted.projection_seq,
                        event_id: accepted.event_id,
                    };
                    // No accepted path may bypass the per-subscription sequencer. A peer commit
                    // can land while this write is waiting for the document coordinator/row lock;
                    // routing the submitter's own receipt through the same path preserves strict
                    // seq order and backfills that peer commit before acknowledging this one.
                    //
                    // The one exception is a receipt for a seq this subscription has already
                    // passed: `write::accept_update` returns the original receipt of an
                    // already-committed `update_id` (a retry after a lost answer), and the
                    // sequencer would drop it as a duplicate, leaving the retry unanswered
                    // (`collab-protocol-v1.md`, 2026-10-10: a replay must be answered with the
                    // original receipt). It is answered directly; it advances nothing, and the
                    // client's own sequencing ignores the already-applied seq.
                    if accepted.head_seq < sequencer.next_expected_seq() {
                        send(socket, &frame).await;
                    } else {
                        handle_outbound_frame(&state.db, document_id, socket, sequencer, pending_updates, frame).await;
                    }
                }
                Ok(AcceptOutcome::Rejected(rejected)) => {
                    if rejected.code == RejectedCode::ServerRejected {
                        *streak_effect = StreakEffect::PermanentRefusal;
                    }
                    send(
                        socket,
                        &Frame::Rejected {
                            protocol_version: PROTOCOL_VERSION,
                            document_id,
                            update_id: rejected.update_id,
                            code: rejected.code,
                            recoverable: rejected.recoverable,
                            // Never re-derived here: only the write path knows how far this
                            // update got before it was refused.
                            write_state: rejected.write_state,
                            details: rejected.details,
                            current_seq: rejected.current_seq,
                            current_frontier: rejected.current_frontier.map(|f| BASE64.encode(f)),
                            audit_event_id: None,
                        },
                    )
                    .await;
                }
                Err(err) => {
                    tracing::error!(error = %err, "collab session: accept_update failed");
                    // The gap this branch used to *document* rather than fix: before
                    // `server_rejected` existed on the wire, a deterministic refusal reaching this
                    // surface could only be sent as `server_draining`/`contention` — a retryable
                    // verdict on a write that can never land — because no `RejectedCode` variant
                    // expressed a permanent server-side refusal and no close code was allocated
                    // for one. `collab-protocol-v1.md` (2026-09-01) allocated both, so the
                    // classification is now made instead of described.
                    let rejection = write_error_rejection(&err);
                    let code = rejection.code;
                    if code == RejectedCode::ServerRejected {
                        *streak_effect = StreakEffect::PermanentRefusal;
                    }
                    send(
                        socket,
                        &Frame::Rejected {
                            protocol_version: PROTOCOL_VERSION,
                            document_id,
                            update_id: Some(update_id),
                            code,
                            recoverable: rejection.recoverable,
                            // Every `Err`-producing path either never opened a transaction, or
                            // rolled one back before returning: the locked phase's deterministic
                            // arm calls `tx.rollback()` first, and the forced-snapshot arm returns
                            // before touching this document's tail. So an `Err` here provably
                            // wrote nothing, whichever way it classifies above.
                            write_state: WriteState::NotApplied,
                            details: Some(rejection.details),
                            current_seq: None,
                            current_frontier: None,
                            audit_event_id: None,
                        },
                    )
                    .await;
                    if let WsRejectionAction::Close(close_code) = rejection.action {
                        close(socket, close_code, rejection.action.contract_code()).await;
                    }
                }
            }
        }
        Frame::Presence {
            document_id: frame_document_id,
            payload,
            ttl_seconds,
            ..
        } => {
            if frame_document_id != document_id {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
                )
                .await;
                return;
            }
            // `limits-v1.md`: "presence_payload_bytes_max... update/presence payload 在分配 engine
            // state 前检查" -- checked before anything else touches the payload.
            let Ok(encoded_payload) = serde_json::to_vec(&payload) else {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
                )
                .await;
                return;
            };
            #[allow(clippy::cast_possible_truncation)] // a WS frame is already bounded far below u64::MAX
            let payload_len = encoded_payload.len() as u64;
            if payload_len > PRESENCE_PAYLOAD_BYTES_MAX {
                send(
                    socket,
                    &limit_exceeded_frame(
                        document_id,
                        "presence_payload_bytes",
                        PRESENCE_PAYLOAD_BYTES_MAX,
                        Some(payload_len),
                        None,
                    ),
                )
                .await;
                return;
            }
            let ttl_seconds = ttl_seconds.unwrap_or(PRESENCE_TTL_SECONDS_DEFAULT);
            if ttl_seconds == 0 {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
                )
                .await;
                return;
            }
            if ttl_seconds > PRESENCE_TTL_SECONDS_MAX {
                send(
                    socket,
                    &limit_exceeded_frame(
                        document_id,
                        "presence_ttl_seconds",
                        u64::from(PRESENCE_TTL_SECONDS_MAX),
                        Some(u64::from(ttl_seconds)),
                        None,
                    ),
                )
                .await;
                return;
            }
            let result = collab.registry.upsert_presence(
                document_id,
                session_id,
                payload.clone(),
                Duration::from_secs(u64::from(ttl_seconds)),
            );
            match result {
                Ok(()) => {
                    // The actor is this connection's authenticated user; any `actor` the client put
                    // on its frame was discarded by the `..` above.
                    let frame = Frame::Presence {
                        protocol_version: PROTOCOL_VERSION,
                        document_id,
                        session_id,
                        payload,
                        ttl_seconds: Some(ttl_seconds),
                        actor: Some(PresenceActor {
                            user_id: consumed.user_id,
                        }),
                    };
                    collab.registry.broadcast(document_id, &frame, Some(session_id));
                }
                Err(limit) => {
                    send(socket, &presence_limit_frame(document_id, limit)).await;
                }
            }
        }
        Frame::Ping { nonce, .. } => {
            send(
                socket,
                &Frame::Pong {
                    protocol_version: PROTOCOL_VERSION,
                    nonce,
                },
            )
            .await;
        }
        // `run` records every inbound frame before dispatching it here, so this is the second
        // half of the server heartbeat contract: a `pong` has already cleared the outstanding
        // deadline and requires no response. Treating it as `invalid_update` made every healthy
        // quiet client accumulate a rejection each time it answered the server's own ping.
        Frame::Pong { .. } => {}
        Frame::Ack {
            document_id: frame_document_id,
            seq,
            frontier,
            ..
        } => {
            if frame_document_id != document_id {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
                )
                .await;
                return;
            }
            // The highest seq this subscription has actually been sent. `EgressSequencer` is
            // seeded at `snapshot.head_seq + 1` (or the resumed head + 1) and advances only when a
            // frame is forwarded, so `next_expected_seq - 1` is exactly "everything this client
            // could legitimately have applied". Acknowledging past it is a protocol violation, not
            // a race: no path forwards an `accepted` without advancing the sequencer first.
            let highest_forwarded = sequencer.next_expected_seq().saturating_sub(1);
            if seq < 0 || seq > highest_forwarded {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
                )
                .await;
                return;
            }
            // Once this exact session has durably acknowledged a position, an acknowledgement
            // at or behind it is the protocol's idempotent replay. Ignore it before decoding its
            // now-irrelevant frontier: the replay must neither rewind the durable row nor create
            // a rejection. A session without a verified ack still takes the database-backed
            // frontier check below, so an invented first ack cannot bypass compaction safety.
            if collab
                .registry
                .acked(session_id)
                .is_some_and(|recorded| seq <= recorded.seq)
            {
                return;
            }
            let Ok(frontier_bytes) = BASE64.decode(frontier.as_bytes()) else {
                send(
                    socket,
                    &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
                )
                .await;
                return;
            };
            // Persist only an ack whose exact seq/frontier pair exists in PostgreSQL. Compaction
            // is cross-instance, so the in-memory registry alone is not a safe deletion oracle.
            match super::compaction::record_client_ack(&state.db, document_id, origin_client_id, seq, &frontier_bytes)
                .await
            {
                Ok(true) => {
                    // A repeat at or below the recorded position is ignored rather than rejected.
                    collab.registry.record_ack(session_id, seq, frontier);
                }
                Ok(false) => {
                    send(
                        socket,
                        &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
                    )
                    .await;
                }
                Err(error) => {
                    tracing::error!(%document_id, %error, "collab ack durability check failed closed");
                    send(
                        socket,
                        &rejected_frame(document_id, RejectedCode::ResyncRequired, true, None),
                    )
                    .await;
                }
            }
        }
        // `Frame::Open` is already handled by the early `is_reopen_attempt` return above, before
        // this match ever runs -- this arm can never actually observe one at runtime, but stays
        // listed here (rather than behind a `_` wildcard) so the compiler's own exhaustiveness
        // check still forces every future `Frame` variant to be an explicit decision somewhere in
        // this function, the same guarantee this match provided before the early return existed.
        Frame::Hello { .. }
        | Frame::Open { .. }
        | Frame::Snapshot { .. }
        | Frame::Accepted { .. }
        | Frame::Rejected { .. }
        | Frame::Resync { .. } => {
            send(
                socket,
                &rejected_frame(document_id, RejectedCode::InvalidUpdate, false, None),
            )
            .await;
        }
    }
}

async fn fetch_object_workspace_id(state: &AppState, object_id: Uuid) -> Option<Uuid> {
    #[derive(FromQueryResult)]
    struct Row {
        workspace_id: Uuid,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id FROM flow_objects WHERE id = $1",
        vec![object_id.into()],
    ))
    .one(&state.db)
    .await
    .ok()
    .flatten()
    .map(|r| r.workspace_id)
}

/// The handshake step a frame is being read for. Only used to say, in the log, which step failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::flow) enum HandshakePhase {
    Hello,
    Open,
}

impl HandshakePhase {
    const fn name(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::Open => "open",
        }
    }
}

/// Why no handshake frame could be read. Everything except [`Self::Disconnected`] is a peer that is
/// still there and deserves the protocol's answer instead of a silent hang-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandshakeReadFailure {
    /// The peer closed the socket or the transport failed: there is nobody to answer.
    Disconnected,
    /// No frame arrived within [`HANDSHAKE_TIMEOUT`].
    TimedOut,
    /// A binary frame: every frame of this protocol is one JSON text message.
    NotText,
    /// A text frame over `websocket_frame_bytes` (the byte count it had).
    TooLarge(usize),
    /// A text frame that is not a valid frame: not JSON, an unknown `type`, or a field of the
    /// wrong type (for example a `session_id` that is not a UUID).
    Malformed,
}

impl HandshakeReadFailure {
    /// A fixed, content-free name for the log: never the frame, the ticket or a client string.
    const fn reason(self) -> &'static str {
        match self {
            Self::Disconnected => "peer disconnected",
            Self::TimedOut => "handshake timed out",
            Self::NotText => "frame is not text",
            Self::TooLarge(_) => "frame exceeds websocket_frame_bytes",
            Self::Malformed => "frame is not a valid protocol frame",
        }
    }
}

/// Reads one frame under the handshake bound and classifies what it got. A transport-level ping or
/// pong is not a protocol frame; it is skipped and the bound keeps running.
async fn read_frame(socket: &mut SessionSocket, timeout: Duration) -> Result<Frame, HandshakeReadFailure> {
    let read = async {
        loop {
            match socket.recv().await {
                None | Some(Err(_) | Ok(Message::Close(_))) => return Err(HandshakeReadFailure::Disconnected),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Binary(_))) => return Err(HandshakeReadFailure::NotText),
                Some(Ok(Message::Text(text))) => {
                    if text.len() > WEBSOCKET_FRAME_BYTES_MAX {
                        return Err(HandshakeReadFailure::TooLarge(text.len()));
                    }
                    return serde_json::from_str(text.as_str()).map_err(|_| HandshakeReadFailure::Malformed);
                }
            }
        }
    };
    tokio::time::timeout(timeout, read)
        .await
        .unwrap_or(Err(HandshakeReadFailure::TimedOut))
}

/// Reads the next handshake frame. When there is none, the peer that is still connected gets the
/// protocol's `rejected` frame and a close (a handshake that fails without a word looks to the
/// client like a transport fault and cannot be told apart from a healthy slow server), and the
/// reason is logged by name with the document id only.
pub(in crate::flow) async fn read_handshake_frame(
    socket: &mut SessionSocket,
    document_id: Uuid,
    phase: HandshakePhase,
) -> Option<Frame> {
    let failure = match read_frame(socket, HANDSHAKE_TIMEOUT).await {
        Ok(frame) => return Some(frame),
        Err(failure) => failure,
    };
    let phase = phase.name();
    let reason = failure.reason();
    match failure {
        HandshakeReadFailure::Disconnected => {
            tracing::debug!(%document_id, phase, reason, "collab session: handshake ended");
        }
        HandshakeReadFailure::TimedOut => {
            tracing::warn!(%document_id, phase, reason, "collab session: handshake refused");
            reject_and_close(socket, document_id, RejectedCode::ResyncRequired, "handshake timed out").await;
        }
        HandshakeReadFailure::NotText | HandshakeReadFailure::Malformed => {
            tracing::warn!(%document_id, phase, reason, "collab session: handshake refused");
            reject_and_close(
                socket,
                document_id,
                RejectedCode::UnsupportedProtocol,
                "handshake frame is not a valid protocol frame",
            )
            .await;
        }
        HandshakeReadFailure::TooLarge(observed) => {
            tracing::warn!(%document_id, phase, reason, "collab session: handshake refused");
            send(
                socket,
                &limit_exceeded_frame(
                    document_id,
                    "websocket_frame_bytes",
                    WEBSOCKET_FRAME_BYTES_MAX as u64,
                    Some(observed as u64),
                    None,
                ),
            )
            .await;
            close(socket, LIMIT_EXCEEDED_CLOSE_CODE, "handshake frame too large").await;
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Pure-logic unit tests for `RateLimiter` (no database, no real time). `limits-v1.md`'s
// `frames_per_connection_per_second` (30, burst 60) and `updates_per_connection_per_second` (10,
// burst 20): exact sustained-rate boundary accepted, boundary+1 rejected with the connection
// still open, and the connection is only force-closed after 3 *consecutive* 1-second enforcement
// windows are each over limit. Every test here drives `RateLimiter::take_at` with manually
// advanced `Instant`s (`t + Duration::from_secs(n)`) instead of `Instant::now()` + real sleeping,
// so window rollover is deterministic and the suite stays fast.
// ---------------------------------------------------------------------------------------------
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests;

// ---------------------------------------------------------------------------------------
// Real-database tests (opt-in via `SYLVODE_TEST_DATABASE_URL`, matching
// `flow::collab::write::database_tests`'s scratch-per-run convention). Colocated here (not only
// exercised end-to-end via `routes::collab`'s real WebSocket harness) so `plan_gap_resolution` --
// the `SeqDecision::Gap` backfill/resync decision -- is directly, deterministically testable: the
// startup race it exists to cover (a commit landing between this session's snapshot load and its
// `collab.registry.register` call) is a genuine timing race in the real server, not something a
// black-box WebSocket test can reliably force.
// ---------------------------------------------------------------------------------------------
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod database_tests;

#[cfg(test)]
mod editor_model_rejection_tests {
    use super::*;
    #[test]
    fn legacy_transport_preserves_the_typed_editor_upgrade_refusal() {
        let rejection = write_error_rejection(&crate::flow::scope_editor::model_error(1, 4));
        assert_eq!(rejection.code, RejectedCode::UnsupportedProtocol);
        assert!(!rejection.recoverable);
        assert_eq!(
            rejection.details,
            serde_json::json!({"reason":"editor_upgrade_required","minimum_editor_model":4,"client_editor_model":1})
        );
        assert_eq!(rejection.action, WsRejectionAction::Close(4406));
    }
}
