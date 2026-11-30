#![cfg(test)]

use std::time::{Duration, Instant};

use uuid::Uuid;

use super::{
    Frame, RateLimiter, RejectedCode, SERVER_REJECTED_CLOSE_CODE, ServerRejectedStreak, StreakEffect,
    WsRejectionAction, bootstrap, is_reopen_attempt, rejected_code_to_api_kind, write_error_rejection,
};
use crate::error::{ApiError, ApiErrorKind, REPEATED_FAILURE_CLOSE_STREAK};
use crate::flow::collab::limits;

use super::{FRAME_BURST_MAX, FRAMES_PER_CONNECTION_PER_SECOND, UPDATE_BURST_MAX, UPDATES_PER_CONNECTION_PER_SECOND};

/// The seam with no behaviour of its own, and therefore the one nothing else would catch: a
/// swapped arm in [`rejected_code_to_api_kind`] compiles, type-checks, and produces a
/// perfectly well-formed close code for the *wrong* error. Pinned by comparing each wire
/// value against the `stable_code()` of the kind it maps to, so the check is the property
/// ("these two vocabularies are the same vocabulary") rather than a hand-copied second table.
#[test]
fn every_rejected_code_maps_to_the_api_kind_that_shares_its_stable_code() {
    for code in [
        RejectedCode::Unauthenticated,
        RejectedCode::Forbidden,
        RejectedCode::FeatureDisabled,
        RejectedCode::NotFound,
        RejectedCode::UnsupportedProtocol,
        RejectedCode::StaleFrontier,
        RejectedCode::InvalidUpdate,
        RejectedCode::PolicyRejected,
        RejectedCode::LimitExceeded,
        RejectedCode::ResyncRequired,
        RejectedCode::AuthorizationChurn,
        RejectedCode::ServerRejected,
        RejectedCode::ServerDraining,
    ] {
        let wire = serde_json::to_value(code).expect("a rejected code serializes");
        let wire = wire.as_str().expect("a rejected code serializes to a string");
        assert_eq!(
            rejected_code_to_api_kind(code).stable_code(),
            wire,
            "{code:?} maps to an ApiErrorKind naming a different stable code"
        );
    }
}

/// `collab-protocol-v1.md`: "**默认保持连接**...**连续 3 次**...才以 **close 4500** 关闭".
///
/// The first two refusals must leave the connection alone — the contract's own reason is that
/// killing a healthy session turns one local failure into a full reconnect — and only the
/// third asks for a close, at the frozen code.
#[test]
fn a_server_rejected_streak_keeps_the_connection_until_the_third_consecutive_refusal() {
    let mut streak = ServerRejectedStreak::new();
    assert_eq!(
        streak.close_code_if_exhausted(),
        None,
        "a fresh connection never closes"
    );

    streak.apply(StreakEffect::PermanentRefusal);
    assert_eq!(
        streak.close_code_if_exhausted(),
        None,
        "one permanently refused update must not cost the client its session"
    );
    streak.apply(StreakEffect::PermanentRefusal);
    assert_eq!(
        streak.close_code_if_exhausted(),
        None,
        "two permanently refused updates must not cost the client its session"
    );
    streak.apply(StreakEffect::PermanentRefusal);
    assert_eq!(
        streak.close_code_if_exhausted(),
        Some(4500),
        "the third consecutive refusal closes, at the contract's own 4500"
    );
    assert_eq!(SERVER_REJECTED_CLOSE_CODE, 4500);
    assert_eq!(REPEATED_FAILURE_CLOSE_STREAK, 3);
}

/// "连续" is the whole of the rule: an update that was *not* permanently refused proves this
/// connection is not in an unbroken run, so the count restarts rather than accumulating. A
/// cumulative counter would eventually close every long-lived session that ever saw three
/// scattered refusals, which is the amplification the contract forbids.
#[test]
fn any_other_update_outcome_restarts_the_streak_rather_than_accumulating() {
    let mut streak = ServerRejectedStreak::new();
    streak.apply(StreakEffect::PermanentRefusal);
    streak.apply(StreakEffect::PermanentRefusal);
    // One accepted (or otherwise-refused, at any layer) update in the middle.
    streak.apply(StreakEffect::OtherAnswer);
    assert_eq!(streak.close_code_if_exhausted(), None);

    streak.apply(StreakEffect::PermanentRefusal);
    streak.apply(StreakEffect::PermanentRefusal);
    assert_eq!(
        streak.close_code_if_exhausted(),
        None,
        "two refusals after the break must not inherit the two before it"
    );
    streak.apply(StreakEffect::PermanentRefusal);
    assert_eq!(streak.close_code_if_exhausted(), Some(4500));
}

/// The third of the three effects, and the reason it is not just "reset": a `ping` between two
/// permanent refusals must neither end the run nor extend it (`collab-protocol-v1.md`: "ping
/// 不能当作客户端已恢复的证据"). Collapsing `NotAnUpdate` into `OtherAnswer` would make any
/// heartbeat keep a hammering client alive forever; collapsing it into `PermanentRefusal`
/// would close sessions for being idle.
#[test]
fn a_non_update_frame_neither_extends_nor_ends_the_run() {
    let mut streak = ServerRejectedStreak::new();
    streak.apply(StreakEffect::PermanentRefusal);
    streak.apply(StreakEffect::NotAnUpdate);
    streak.apply(StreakEffect::PermanentRefusal);
    streak.apply(StreakEffect::NotAnUpdate);
    assert_eq!(
        streak.close_code_if_exhausted(),
        None,
        "two refusals plus any number of pings is still only two refusals"
    );
    streak.apply(StreakEffect::PermanentRefusal);
    assert_eq!(
        streak.close_code_if_exhausted(),
        Some(4500),
        "the pings must not have reset the run either"
    );

    // And on its own it can never close anything.
    let mut idle = ServerRejectedStreak::new();
    for _ in 0..10 {
        idle.apply(StreakEffect::NotAnUpdate);
    }
    assert_eq!(idle.close_code_if_exhausted(), None);
}

/// [`write_error_rejection`]'s two directions, and why neither may be the default for the
/// other: an unclassified failure reported as permanent throws away a write that would have
/// landed, and a classified permanent refusal reported as contention tells the client to
/// retry forever.
///
/// **Not covered here**: the `is_deterministic_database_failure()` half of that predicate. A
/// `sqlx::Error::Database` cannot be constructed outside a live driver (the same limitation
/// `error::sqlstate_tests` records), so the `SQLSTATE` decision itself is pinned by
/// `error::classify_sqlstate` and the deterministic-refusal path is proven end to end over a
/// real socket by `live_ws::a_deterministic_refusal_arrives_as_server_rejected_and_the_session_survives`.
#[test]
fn an_unclassified_write_failure_stays_contention_and_a_classified_one_does_not() {
    let rejection = write_error_rejection(&ApiError::server_rejected(
        crate::flow::collab::frame::SERVER_REJECTED_REASON_DATABASE,
    ));
    assert_eq!(rejection.code, RejectedCode::ServerRejected);
    assert!(
        !rejection.recoverable,
        "a permanent refusal is never advertised as retryable"
    );
    assert_eq!(rejection.details["reason"], "deterministic_database_refusal");
    assert_eq!(rejection.action, WsRejectionAction::RejectKeepOpen);

    // A typed `server_rejected` names its own reason: the isolated-apply defects reach the
    // client as themselves, not as the database refusal and not as contention.
    for reason in [
        "window_divergence",
        "isolated_apply_failed",
        "isolated_setup_exhausted",
        "document_base_unreadable",
        "candidate_derivation_failed",
    ] {
        let rejection = write_error_rejection(&ApiError::server_rejected(reason));
        assert_eq!(rejection.code, RejectedCode::ServerRejected, "{reason}");
        assert!(!rejection.recoverable, "{reason}");
        assert_eq!(rejection.details, serde_json::json!({ "reason": reason }));
        assert_eq!(rejection.action, WsRejectionAction::RejectKeepOpen);
    }

    for unclassified in [
        ApiError::Internal,
        ApiError::Database(sea_orm::DbErr::Conn(sea_orm::RuntimeErr::Internal(
            "pool checkout timed out".to_string(),
        ))),
        ApiError::Conflict("something else entirely".to_string()),
    ] {
        let rejection = write_error_rejection(&unclassified);
        assert_eq!(
            rejection.code,
            RejectedCode::ServerDraining,
            "an unclassified failure must stay retryable: {unclassified:?}"
        );
        assert!(rejection.recoverable);
        // `error-mapping-v1.md` makes BOTH of `server_draining`'s details required
        // ("details required `{reason,retry_after_ms}`") and makes a missing one a producer
        // contract violation the tests "必须失败" on. Asserting only `reason` let this
        // producer drop `retry_after_ms` silently, which is what `flow::command`'s REST
        // mapping then reads back as `0`.
        let object = rejection.details.as_object().expect("details is a JSON object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["reason", "retry_after_ms"],
            "`server_draining` details are required to carry exactly the frozen pair, got {object:?}"
        );
        assert_eq!(rejection.details["reason"], "contention");
        let retry_after_ms = rejection.details["retry_after_ms"]
            .as_u64()
            .expect("`retry_after_ms` must be a number, not a string or null");
        assert!(
            retry_after_ms > 0,
            "a retry hint of {retry_after_ms}ms tells a client to hammer the server immediately"
        );
    }
}

#[test]
fn contention_ws_action_is_reject_keep_open() {
    let rejection = write_error_rejection(&ApiError::Internal);
    assert_eq!(rejection.code, RejectedCode::ServerDraining);
    assert_eq!(rejection.details["reason"], "contention");
    assert_eq!(rejection.action, WsRejectionAction::RejectKeepOpen);
    assert_eq!(rejection.action.contract_code(), "reject_keep_open");
}

/// The three `limits-v1.md` connection ceilings, each driven to refusal by the *real*
/// [`SessionRegistry::try_register`] admission path and then rendered through the *same*
/// [`connection_limit_frame`] the session loop uses, so the `limit_kind`/`limit` a refused
/// client actually reads is what this pins.
///
/// Why the registry rather than 100/500 real sockets: `connections_per_document_max` (100) and
/// `connections_per_workspace_max` (500) are counted in the process-wide registry, and the
/// only way a WebSocket client reaches either is by holding that many sockets open at once —
/// a fixture whose cost is entirely in the transport, while the decision under test (which
/// ceiling was hit, and what it serializes to) is not in the transport at all.
/// `user_connections` *is* additionally proven over 17 real sockets end to end
/// (`live_ws::user_connections_ceiling_refuses_the_seventeenth_session_with_the_frozen_limit_kind`),
/// which is what shows this rendering really is the one that reaches the wire.
#[test]
fn every_connection_ceiling_renders_its_frozen_limit_kind_and_limit_into_the_rejection_frame() {
    use crate::flow::collab::registry::{ConnectionLimit, SessionRegistry};

    let document_id = Uuid::new_v4();
    let workspace_id = Uuid::new_v4();

    // `user_connections`: one user, one document -- the per-user check runs first.
    let per_user = SessionRegistry::new();
    let user_id = Uuid::new_v4();
    for _ in 0..limits::CONNECTIONS_PER_USER_MAX {
        per_user
            .try_register(document_id, user_id, workspace_id, Uuid::new_v4())
            .map_err(ConnectionLimit::limit_kind)
            .expect("registrations within the per-user ceiling are admitted");
    }
    let Err(user_limit) = per_user.try_register(document_id, user_id, workspace_id, Uuid::new_v4()) else {
        panic!("one past connections_per_user_max must be refused");
    };

    // `document_connections`: distinct users so the per-user ceiling is never the one hit.
    let per_document = SessionRegistry::new();
    for _ in 0..limits::CONNECTIONS_PER_DOCUMENT_MAX {
        per_document
            .try_register(document_id, Uuid::new_v4(), workspace_id, Uuid::new_v4())
            .map_err(ConnectionLimit::limit_kind)
            .expect("registrations within the per-document ceiling are admitted");
    }
    let Err(document_limit) = per_document.try_register(document_id, Uuid::new_v4(), workspace_id, Uuid::new_v4())
    else {
        panic!("one past connections_per_document_max must be refused");
    };

    // `workspace_connections`: distinct users *and* enough distinct documents that neither the
    // per-user nor the per-document ceiling is reached first.
    let per_workspace = SessionRegistry::new();
    for _ in 0..limits::CONNECTIONS_PER_WORKSPACE_MAX {
        per_workspace
            .try_register(Uuid::new_v4(), Uuid::new_v4(), workspace_id, Uuid::new_v4())
            .map_err(ConnectionLimit::limit_kind)
            .expect("registrations within the per-workspace ceiling are admitted");
    }
    let Err(workspace_limit) = per_workspace.try_register(Uuid::new_v4(), Uuid::new_v4(), workspace_id, Uuid::new_v4())
    else {
        panic!("one past connections_per_workspace_max must be refused");
    };

    let cases = [
        (user_limit, "user_connections", limits::CONNECTIONS_PER_USER_MAX),
        (
            document_limit,
            "document_connections",
            limits::CONNECTIONS_PER_DOCUMENT_MAX,
        ),
        (
            workspace_limit,
            "workspace_connections",
            limits::CONNECTIONS_PER_WORKSPACE_MAX,
        ),
    ];
    for (limit, expected_kind, expected_limit) in cases {
        let frame = super::connection_limit_frame(document_id, limit);
        let Frame::Rejected { code, details, .. } = frame else {
            panic!("{expected_kind} must render as a rejected frame");
        };
        assert_eq!(code, super::RejectedCode::LimitExceeded);
        let details = details.unwrap_or_else(|| panic!("{expected_kind} must carry details"));
        assert_eq!(details["limit_kind"], expected_kind);
        assert_eq!(details["limit"], expected_limit);
        assert_eq!(details["retry_after_ms"], limits::CONNECTION_LIMIT_RETRY_AFTER_MS);
        assert!(
            details.get("observed").is_none(),
            "{expected_kind}: `observed` would report other users' connections back to the caller, \
             which limits-v1.md's details rule forbids"
        );
    }
}

/// The two presence ceilings, driven to refusal by the real
/// [`SessionRegistry::upsert_presence`] accounting and rendered through the same
/// [`presence_limit_frame`] `handle_client_frame` uses.
///
/// Neither is reachable from a single v0.4 WebSocket connection: an entry is keyed
/// `(document_id, session_id)` with `session_id` taken from the *connection*, never from the
/// frame, so one connection owns exactly one entry — `presence_entries_per_connection` (8)
/// would need a multi-document connection (which `frame.rs` documents as post-v0.4) and
/// `presence_entries_per_document` (100) needs 100 simultaneous sockets. The enforcement and
/// its wire rendering still have to be right, which is what this covers; the reachability
/// caveat is recorded rather than papered over.
#[test]
fn both_presence_ceilings_render_their_frozen_limit_kind_and_limit_into_the_rejection_frame() {
    use crate::flow::collab::registry::SessionRegistry;

    let document_id = Uuid::new_v4();
    let payload = serde_json::json!({"cursor": 1});
    let ttl = Duration::from_secs(30);

    // Per connection: one session, distinct documents.
    let per_connection = SessionRegistry::new();
    let session_id = Uuid::new_v4();
    for _ in 0..limits::PRESENCE_ENTRIES_PER_CONNECTION_MAX {
        per_connection
            .upsert_presence(Uuid::new_v4(), session_id, payload.clone(), ttl)
            .expect("entries within the per-connection ceiling are accepted");
    }
    let connection_limit = per_connection
        .upsert_presence(Uuid::new_v4(), session_id, payload.clone(), ttl)
        .expect_err("one past presence_entries_per_connection_max is refused");

    // Per document: one document, distinct sessions.
    let per_document = SessionRegistry::new();
    for _ in 0..limits::PRESENCE_ENTRIES_PER_DOCUMENT_MAX {
        per_document
            .upsert_presence(document_id, Uuid::new_v4(), payload.clone(), ttl)
            .expect("entries within the per-document ceiling are accepted");
    }
    let document_limit = per_document
        .upsert_presence(document_id, Uuid::new_v4(), payload, ttl)
        .expect_err("one past presence_entries_per_document_max is refused");

    let cases = [
        (
            connection_limit,
            "presence_entries_per_connection",
            limits::PRESENCE_ENTRIES_PER_CONNECTION_MAX as u64,
        ),
        (
            document_limit,
            "presence_entries_per_document",
            limits::PRESENCE_ENTRIES_PER_DOCUMENT_MAX as u64,
        ),
    ];
    for (limit, expected_kind, expected_limit) in cases {
        let frame = super::presence_limit_frame(document_id, limit);
        let Frame::Rejected { code, details, .. } = frame else {
            panic!("{expected_kind} must render as a rejected frame");
        };
        assert_eq!(code, super::RejectedCode::LimitExceeded);
        let details = details.unwrap_or_else(|| panic!("{expected_kind} must carry details"));
        assert_eq!(details["limit_kind"], expected_kind);
        assert_eq!(details["limit"], expected_limit);
    }
}

/// Shared scenario for the sustained-rate exact/+1 boundary: starts the bucket empty (bypasses
/// `RateLimiter::new`'s initial burst fill so this test isolates the *sustained* rate, not the
/// burst capacity) and advances the clock by exactly one enforcement window, so token-bucket
/// refill adds exactly `sustained` tokens (never more, since `sustained <= burst` for both
/// frame and update rate). That admits exactly `sustained` requests before the
/// `sustained + 1`-th is rejected, and the connection must stay open throughout -- a single
/// exceeded window alone never force-closes.
#[allow(clippy::cast_precision_loss)] // sustained/burst are small fixed contract constants
fn assert_sustained_rate_exact_boundary_accepted_and_plus_one_rejected(sustained: u64, burst: u64) {
    let t0 = Instant::now();
    let mut limiter = RateLimiter {
        capacity: burst as f64,
        tokens: 0.0,
        refill_per_sec: sustained as f64,
        last_refill: t0,
        window_start: t0,
        window_exceeded: false,
        consecutive_exceeded_windows: 0,
    };
    let t1 = t0 + Duration::from_secs(1);

    for n in 0..sustained {
        let outcome = limiter.take_at(t1);
        assert!(
            outcome.admitted,
            "request {n} within the exact sustained-rate boundary ({sustained}) must be admitted"
        );
        assert!(
            !outcome.force_close,
            "a single window at/under the sustained rate must never force-close"
        );
    }

    let over = limiter.take_at(t1);
    assert!(
        !over.admitted,
        "the request one past the sustained-rate boundary ({sustained}) must be rejected"
    );
    assert!(
        !over.force_close,
        "a single exceeded window must not force-close the connection"
    );
}

#[test]
fn frame_rate_exact_sustained_boundary_is_accepted_and_plus_one_is_rejected_without_closing() {
    assert_sustained_rate_exact_boundary_accepted_and_plus_one_rejected(
        FRAMES_PER_CONNECTION_PER_SECOND,
        FRAME_BURST_MAX,
    );
}

#[test]
fn update_rate_exact_sustained_boundary_is_accepted_and_plus_one_is_rejected_without_closing() {
    assert_sustained_rate_exact_boundary_accepted_and_plus_one_rejected(
        UPDATES_PER_CONNECTION_PER_SECOND,
        UPDATE_BURST_MAX,
    );
}

/// The connection must be force-closed only once 3 *consecutive* 1-second enforcement windows
/// were each over limit -- never on the 1st or 2nd. Uses a minimal sustained=1/burst=1 limiter
/// (the escalation mechanism is shared by every rate `limit_kind`; the exact sustained/burst
/// numbers are irrelevant to it) and, each window, admits the single refilled token and then
/// gets rejected once (marking that window exceeded), before advancing exactly 1 second to
/// roll into the next window.
#[test]
fn rate_limiter_force_closes_only_after_three_consecutive_exceeded_windows() {
    let t0 = Instant::now();
    let mut limiter = RateLimiter {
        capacity: 1.0,
        tokens: 1.0,
        refill_per_sec: 1.0,
        last_refill: t0,
        window_start: t0,
        window_exceeded: false,
        consecutive_exceeded_windows: 0,
    };

    // Window 0 [t0, t1): consume the only token, then get rejected -- marks window 0
    // exceeded. Still inside window 0, so no rollover is evaluated yet.
    assert!(limiter.take_at(t0).admitted);
    let rejected0 = limiter.take_at(t0);
    assert!(!rejected0.admitted);
    assert!(!rejected0.force_close);

    // Window 1 [t1, t2): resolves window 0 (exceeded) into the streak -> consecutive = 1.
    let t1 = t0 + Duration::from_secs(1);
    let rollover1 = limiter.take_at(t1);
    assert!(rollover1.admitted);
    assert!(
        !rollover1.force_close,
        "1st consecutive exceeded window alone must not close"
    );
    let rejected1 = limiter.take_at(t1);
    assert!(!rejected1.admitted);
    assert!(!rejected1.force_close);

    // Window 2 [t2, t3): resolves window 1 (exceeded) -> consecutive = 2.
    let t2 = t1 + Duration::from_secs(1);
    let rollover2 = limiter.take_at(t2);
    assert!(rollover2.admitted);
    assert!(
        !rollover2.force_close,
        "2nd consecutive exceeded window alone must not close"
    );
    let rejected2 = limiter.take_at(t2);
    assert!(!rejected2.admitted);
    assert!(!rejected2.force_close);

    // Window 3 [t3, ...): resolves window 2 (exceeded) -> consecutive = 3 -> force-close.
    let t3 = t2 + Duration::from_secs(1);
    let rollover3 = limiter.take_at(t3);
    assert!(rollover3.admitted);
    assert!(
        rollover3.force_close,
        "3rd consecutive exceeded window must force-close the connection (code 4408)"
    );
}

/// The consecutive-exceeded-window streak must reset to 0 (never carry over) once a window
/// passes without being exceeded, so exceeding, recovering, and exceeding again never
/// force-closes on the 2nd post-recovery window.
#[test]
fn rate_limiter_consecutive_exceeded_window_streak_resets_after_a_clean_window() {
    let t0 = Instant::now();
    let mut limiter = RateLimiter {
        capacity: 1.0,
        tokens: 1.0,
        refill_per_sec: 1.0,
        last_refill: t0,
        window_start: t0,
        window_exceeded: false,
        consecutive_exceeded_windows: 0,
    };

    // Window 0 [t0, t1): exceeded (consume the token, then get rejected).
    assert!(limiter.take_at(t0).admitted);
    assert!(!limiter.take_at(t0).admitted);

    // Window 1 [t1, t2): resolves window 0 (exceeded) -> consecutive = 1. Only one request is
    // made during window 1 itself (admitted, using the refilled token), so window 1 stays
    // clean -- nothing marks it exceeded.
    let t1 = t0 + Duration::from_secs(1);
    let admit1 = limiter.take_at(t1);
    assert!(admit1.admitted);
    assert!(!admit1.force_close);
    assert_eq!(limiter.consecutive_exceeded_windows, 1);

    // Window 2 [t2, t3): resolves window 1 -- since window 1 was clean, the streak resets to
    // 0 instead of continuing to 2.
    let t2 = t1 + Duration::from_secs(1);
    let admit2 = limiter.take_at(t2);
    assert!(admit2.admitted);
    assert!(!admit2.force_close, "a reset streak must never force-close");
    assert_eq!(
        limiter.consecutive_exceeded_windows, 0,
        "a clean window must reset the consecutive-exceeded streak"
    );
}

/// `open_documents_per_connection_max`'s structural guarantee (`is_reopen_attempt`'s own doc
/// comment): a client re-sending `open` after the handshake must be classified as a reopen
/// attempt (and therefore rejected without ever registering a second document), while every
/// other frame type -- including the update/presence/ping frames a real steady-state
/// connection actually processes -- must not be misclassified as one.
#[test]
fn open_documents_per_connection_is_bounded_to_one_by_rejecting_a_client_reopen() {
    let document_id = Uuid::new_v4();
    let reopen = Frame::Open {
        protocol_version: super::PROTOCOL_VERSION,
        document_id,
        known_seq: None,
        known_frontier: None,
    };
    assert!(
        is_reopen_attempt(&reopen),
        "a steady-state `open` frame must be classified as a reopen attempt"
    );

    let ping = Frame::Ping {
        protocol_version: super::PROTOCOL_VERSION,
        nonce: "n".to_string(),
    };
    assert!(
        !is_reopen_attempt(&ping),
        "frame types other than `open` must never be misclassified as a reopen attempt"
    );

    let update = Frame::Update {
        protocol_version: super::PROTOCOL_VERSION,
        document_id,
        update_id: Uuid::new_v4(),
        base_frontier: String::new(),
        bytes: String::new(),
        idempotency_key: None,
        origin: "test".to_string(),
        message: None,
    };
    assert!(
        !is_reopen_attempt(&update),
        "an `update` frame must never be misclassified as a reopen attempt"
    );
}

/// `check_bootstrap_decoded_bytes`'s exact/`+1` boundary: `BOOTSTRAP_DECODED_BYTES_MAX` itself
/// is accepted; one byte over it is rejected `limit_exceeded` with `limit_kind =
/// "bootstrap_decoded_bytes"` and the exact `limit`/`observed` values -- no document head or
/// `event_dispatch` row exists on this read-only loader's path, so there is nothing further to
/// assert unchanged (`bootstrap::load` never writes on this branch either).
#[test]
#[allow(clippy::panic, clippy::indexing_slicing)] // test-only: serde_json::Value field checks + the match's fallback arm; the ban on these lints is production-code-scoped
fn bootstrap_decoded_bytes_exact_boundary_is_accepted_and_plus_one_is_rejected() {
    assert!(bootstrap::check_bootstrap_decoded_bytes(limits::BOOTSTRAP_DECODED_BYTES_MAX).is_ok());

    match bootstrap::check_bootstrap_decoded_bytes(limits::BOOTSTRAP_DECODED_BYTES_MAX + 1) {
        Err(ApiError::Typed {
            kind: ApiErrorKind::LimitExceeded,
            details: Some(details),
            ..
        }) => {
            assert_eq!(details["limit_kind"], "bootstrap_decoded_bytes");
            assert_eq!(details["limit"], limits::BOOTSTRAP_DECODED_BYTES_MAX);
            assert_eq!(details["observed"], limits::BOOTSTRAP_DECODED_BYTES_MAX + 1);
        }
        other => panic!("expected a limit_exceeded(bootstrap_decoded_bytes) error, got {other:?}"),
    }
}

/// `check_bootstrap_response_bytes`'s exact/`+1` boundary, mirroring the decoded-bytes test
/// above.
#[test]
#[allow(clippy::panic, clippy::indexing_slicing)] // test-only: serde_json::Value field checks + the match's fallback arm; the ban on these lints is production-code-scoped
fn bootstrap_response_bytes_exact_boundary_is_accepted_and_plus_one_is_rejected() {
    assert!(bootstrap::check_bootstrap_response_bytes(limits::BOOTSTRAP_RESPONSE_BYTES_MAX).is_ok());

    match bootstrap::check_bootstrap_response_bytes(limits::BOOTSTRAP_RESPONSE_BYTES_MAX + 1) {
        Err(ApiError::Typed {
            kind: ApiErrorKind::LimitExceeded,
            details: Some(details),
            ..
        }) => {
            assert_eq!(details["limit_kind"], "bootstrap_response_bytes");
            assert_eq!(details["limit"], limits::BOOTSTRAP_RESPONSE_BYTES_MAX);
            assert_eq!(details["observed"], limits::BOOTSTRAP_RESPONSE_BYTES_MAX + 1);
        }
        other => panic!("expected a limit_exceeded(bootstrap_response_bytes) error, got {other:?}"),
    }
}

/// The server heartbeat's decision core, on a virtual clock (the same technique the
/// `RateLimiter` cases above use): after a full idle period the server pings, and a peer that
/// answers nothing at all for one further period is hung up on. `HEARTBEAT_IDLE` is 30
/// seconds, so exercising this against the real clock would cost a minute per assertion.
#[test]
fn heartbeat_pings_after_one_idle_period_and_closes_when_the_ping_goes_unanswered() {
    let t0 = Instant::now();
    let idle = super::HEARTBEAT_IDLE;
    let mut heartbeat = super::Heartbeat::new(idle, t0);

    assert_eq!(
        heartbeat.evaluate_at((t0 + idle).checked_sub(Duration::from_millis(1)).expect("in range")),
        super::HeartbeatAction::Idle,
        "one millisecond short of the idle period must not ping"
    );
    assert_eq!(
        heartbeat.evaluate_at(t0 + idle),
        super::HeartbeatAction::SendPing,
        "a full idle period with no inbound frame must produce exactly one ping"
    );
    assert_eq!(
        heartbeat.evaluate_at(t0 + idle + Duration::from_secs(1)),
        super::HeartbeatAction::Idle,
        "the outstanding ping must not be re-sent while it is still within its deadline"
    );
    assert_eq!(
        heartbeat.evaluate_at(
            (t0 + idle + idle)
                .checked_sub(Duration::from_millis(1))
                .expect("in range")
        ),
        super::HeartbeatAction::Idle
    );
    assert_eq!(
        heartbeat.evaluate_at(t0 + idle + idle),
        super::HeartbeatAction::Close,
        "a ping outstanding for a full further idle period means the peer is gone"
    );
}

/// Deliberately keyed on *any* inbound frame, not only `pong`: an actively editing client that
/// never implements `ping` handling is provably alive and must not be hung up on.
#[test]
fn any_inbound_frame_clears_an_outstanding_heartbeat_ping() {
    let t0 = Instant::now();
    let idle = super::HEARTBEAT_IDLE;
    let mut heartbeat = super::Heartbeat::new(idle, t0);

    assert_eq!(heartbeat.evaluate_at(t0 + idle), super::HeartbeatAction::SendPing);
    heartbeat.record_inbound(t0 + idle + Duration::from_secs(1));
    assert_eq!(
        heartbeat.evaluate_at(t0 + idle + idle),
        super::HeartbeatAction::Idle,
        "the deadline must be cleared by the inbound frame, not merely postponed"
    );
    assert_eq!(
        heartbeat.evaluate_at(t0 + idle + idle + Duration::from_secs(1)),
        super::HeartbeatAction::SendPing,
        "and a fresh idle period after that inbound frame pings again"
    );
}

// -----------------------------------------------------------------------------------------
// Live-WebSocket boundary tests for `websocket_frame_bytes`/`presence_payload_bytes`/
// `presence_ttl_seconds` (opt-in via `SYLVODE_TEST_DATABASE_URL`, matching every other
// real-database suite in this crate). Unlike `frame_rate`/`update_rate` above, these three
// checks have no lower-level entry point this file exposes to call directly: they live inside
// [`super::run`]'s live connection loop itself (the frame-length pre-decode gate, the presence
// payload/ttl gates in `handle_client_frame`), reachable only through a real WebSocket upgrade
// -- so this nested module spins up a real `axum::serve` listener and drives it with a real
// `tokio-tungstenite` client, mirroring `routes/collab.rs`'s own `collab_database_tests`
// harness (kept as an independent copy here rather than shared, the same way
// `super::database_tests` already keeps its own `Scratch`/`seed_workspace`/`create_page`
// instead of importing `routes::collab`'s private test-only copies).
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]
mod live_ws;
