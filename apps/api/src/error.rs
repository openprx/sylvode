#![allow(clippy::too_long_first_doc_paragraph)]

use axum::{
    Json,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use serde_json::{Map, Value, json};
use thiserror::Error;

use crate::response::{ApiResponse, OperationResponseMeta};

/// Whether re-running the statement that produced a database error could ever change its answer.
///
/// `events-v1.md` / `error-mapping-v1.md` (2026-09-01): 约束违约等确定性错误**一次即判非可重试**,
/// 不进重试循环、不套 `contention` 外衣. Before this existed, `flow::collab::write` folded *every*
/// staging failure into `LockedOutcome::NotApplied`, ran it around the bounded-rebase loop
/// `MAX_REBASE_ATTEMPTS` times, and then reported `server_draining` / `reason="contention"` /
/// `retry_after_ms: 200` — telling the caller to retry a write the database will refuse
/// identically forever. An MCP client does exactly what it is told, so a deterministic bug became
/// an infinite retry loop that also erased its own cause.
///
/// The distinction this type draws is **"can the underlying error change?"**, which is not the
/// same question as "have I retried enough times?" — conflating those two was the defect.
///
/// Typed refusals decided by the staging logic itself (a policy refusal on
/// a child reference) leave the loop the same way: the head is fixed under the row lock, so they
/// repeat on every attempt. Only non-deterministic database errors, internal errors and
/// `server_draining` keep the retry path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbFailureClass {
    /// The data or the schema refuses this statement, and will go on refusing it: an integrity
    /// constraint violation (`SQLSTATE` class 23), a data exception (class 22), or a syntax /
    /// access-rule violation (class 42). Retrying is pure loss and hides the cause.
    Deterministic,
    /// Serialization failure, deadlock, lock timeout, cancelled statement, lost connection,
    /// exhausted resources. The identical statement may well succeed on the next attempt.
    Transient,
}

/// The `SQLSTATE` of a database error, when the driver reported one.
fn sqlstate(err: &sea_orm::DbErr) -> Option<String> {
    use sea_orm::{DbErr, RuntimeErr, sqlx};
    let (DbErr::Exec(runtime) | DbErr::Query(runtime)) = err else {
        return None;
    };
    let RuntimeErr::SqlxError(sqlx::Error::Database(database)) = runtime else {
        return None;
    };
    database.code().map(std::borrow::Cow::into_owned)
}

/// Classifies a database error by `SQLSTATE`.
///
/// # The default is deliberately `Transient`
///
/// An error carrying no `SQLSTATE`, or one this function does not recognize, is reported as
/// [`DbFailureClass::Transient`] — which is exactly the behaviour every caller had before this
/// function existed. The cost is that an unrecognized deterministic error keeps being retried; the
/// alternative default would turn a genuinely transient failure into a permanent one, and *that*
/// direction loses writes rather than merely wasting attempts. Deterministic classes are therefore
/// enumerated explicitly rather than inferred from "not in the transient list".
#[must_use]
pub fn classify_db_failure(err: &sea_orm::DbErr) -> DbFailureClass {
    sqlstate(err).map_or(DbFailureClass::Transient, |code| classify_sqlstate(&code))
}

fn is_known_transient_sqlstate(code: &str) -> bool {
    matches!(code, "40001" | "40P01" | "40003" | "55P03" | "55006" | "57014")
        || code.starts_with("08")
        || code.starts_with("53")
        || code.starts_with("57")
        || code.starts_with("58")
}

/// The `SQLSTATE` → class mapping, split out from [`classify_db_failure`] so it is reachable
/// without a live database error: a `sqlx::Error::Database` cannot be constructed in a unit test,
/// which would otherwise leave the actual decision table provable only by mutating production
/// code and watching an integration test.
#[must_use]
pub fn classify_sqlstate(code: &str) -> DbFailureClass {
    match code {
        // Retryable by definition, and the whole reason a rebase loop exists at all.
        // 40001 serialization_failure, 40P01 deadlock_detected, 40003 statement_completion_unknown,
        // 55P03 lock_not_available, 55006 object_in_use, 57014 query_canceled (statement timeout).
        code if is_known_transient_sqlstate(code) => DbFailureClass::Transient,
        // 08 connection exception, 53 insufficient resources, 57 operator intervention,
        // 58 system error. All about the server or the link, none about this statement.
        // 23 integrity constraint violation (23502 not-null, 23503 foreign key, 23505 unique,
        // 23514 check, 23P01 exclusion), 22 data exception, 42 syntax error or access rule
        // violation. Every one of these is a statement the database will refuse identically on
        // every attempt.
        code if code.starts_with("23") || code.starts_with("22") || code.starts_with("42") => {
            DbFailureClass::Deterministic
        }
        _ => DbFailureClass::Transient,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod sqlstate_tests {
    use super::{DbFailureClass, classify_db_failure, classify_sqlstate, is_known_transient_sqlstate};

    /// The decision table that stops a permanent failure being advertised as temporary.
    ///
    /// `events-v1.md` / `error-mapping-v1.md` (2026-09-01): 约束违约等确定性错误一次即判非可重试.
    /// The two halves matter equally — calling a constraint violation retryable makes clients
    /// hammer a write that can never land, and calling a serialization failure permanent throws
    /// away writes that would have succeeded on the next attempt.
    #[test]
    fn constraint_violations_are_deterministic_and_contention_is_not() {
        // The whole reason the rebase loop exists. These must stay retryable.
        for transient in [
            "40001", // serialization_failure
            "40P01", // deadlock_detected
            "40003", // statement_completion_unknown
            "55P03", // lock_not_available
            "55006", // object_in_use
            "57014", // query_canceled — statement timeout
            "08006", // connection_failure
            "08003", // connection_does_not_exist
            "53300", // too_many_connections
            "57P01", // admin_shutdown
            "58030", // io_error
        ] {
            assert!(is_known_transient_sqlstate(transient));
            assert_eq!(
                classify_sqlstate(transient),
                DbFailureClass::Transient,
                "`{transient}` is genuine contention or a lost link; classifying it as permanent \
                 would discard writes that a retry would have landed"
            );
        }

        assert!(
            !is_known_transient_sqlstate("P0001"),
            "an application-defined trigger exception must surface instead of being retried as contention"
        );

        // Refused by the data or the schema, identically, forever.
        for deterministic in [
            "23502", // not_null_violation
            "23503", // foreign_key_violation — the one this whole work package tripped over
            "23505", // unique_violation
            "23514", // check_violation
            "23P01", // exclusion_violation
            "22001", // string_data_right_truncation
            "22003", // numeric_value_out_of_range
            "22P02", // invalid_text_representation
            "42703", // undefined_column
            "42P01", // undefined_table
            "42501", // insufficient_privilege
        ] {
            assert_eq!(
                classify_sqlstate(deterministic),
                DbFailureClass::Deterministic,
                "`{deterministic}` will be refused identically on every attempt; retrying it and then \
                 reporting `contention` tells the caller to hammer a write that can never land"
            );
        }

        // An unrecognized code keeps the pre-existing behaviour. Stated as a test because it is a
        // deliberate choice, not an oversight: the opposite default would turn an unclassified
        // transient failure into a permanent one, and that direction loses writes.
        for unknown in ["00000", "P0001", "XX000", ""] {
            assert_eq!(
                classify_sqlstate(unknown),
                DbFailureClass::Transient,
                "`{unknown}` is unclassified and must keep the conservative default"
            );
        }
    }

    /// The **other** half of the default, which the test above cannot reach.
    ///
    /// [`classify_db_failure`]'s doc says an error "carrying no `SQLSTATE`, **or** one this
    /// function does not recognize" stays transient. `classify_sqlstate` covers the second clause
    /// only — flipping `map_or`'s default in `classify_db_failure` to `Deterministic` leaves every
    /// `SQLSTATE`-based assertion green, because none of them go through that path.
    ///
    /// What that half actually covers is the class of failure with no statement-level answer at
    /// all: `DbErr::Conn`, a pool checkout timeout, an `sqlx::Error::Io`. Those are connection-level
    /// and transient by nature; classifying them as deterministic would send them straight to
    /// `LockedOutcome::Failed` and a hard error, losing writes that a retry would have landed —
    /// precisely the direction `classify_sqlstate`'s own default exists to avoid.
    #[test]
    fn a_failure_with_no_sqlstate_at_all_stays_transient() {
        use sea_orm::{DbErr, RuntimeErr};

        // Connection-level: the link died, the statement never got an answer.
        assert_eq!(
            classify_db_failure(&DbErr::Conn(RuntimeErr::Internal(
                "pool checkout timed out".to_string()
            ))),
            DbFailureClass::Transient,
            "a connection failure has no `SQLSTATE` and must stay retryable"
        );
        // An `Exec`/`Query` error that is not a `sqlx::Error::Database` — no driver diagnostic to
        // read, so no code to classify by.
        assert_eq!(
            classify_db_failure(&DbErr::Exec(RuntimeErr::Internal("connection reset".to_string()))),
            DbFailureClass::Transient
        );
        assert_eq!(
            classify_db_failure(&DbErr::Query(RuntimeErr::Internal("connection reset".to_string()))),
            DbFailureClass::Transient
        );
        // Variants that carry no runtime error at all.
        assert_eq!(
            classify_db_failure(&DbErr::Custom("something the driver could not classify".to_string())),
            DbFailureClass::Transient
        );
        assert_eq!(
            classify_db_failure(&DbErr::RecordNotFound("no row".to_string())),
            DbFailureClass::Transient
        );

        // And the same errors must not be reported as deterministic through `ApiError` either —
        // that is the predicate the write path actually calls.
        assert!(
            !super::ApiError::Database(DbErr::Conn(RuntimeErr::Internal("pool checkout timed out".to_string())))
                .is_deterministic_database_failure(),
            "the write path must keep retrying a connection failure"
        );
    }
}

pub fn request_lang(headers: &HeaderMap) -> &str {
    headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("zh")
}

pub fn localize_error(msg: &str, lang: &str) -> String {
    if lang.starts_with("en") {
        match msg {
            "content is required" => "Content is required".to_string(),
            "content cannot be empty" => "Content cannot be empty".to_string(),
            "issue not found or access denied" => "Issue not found or access denied".to_string(),
            _ => msg.to_string(),
        }
    } else {
        match msg {
            "content is required" | "content cannot be empty" => "内容不能为空".to_string(),
            "issue not found or access denied" => "Issue 未找到或无权限".to_string(),
            _ => msg.to_string(),
        }
    }
}

/// `server_draining.details.reason` (`contracts/error-mapping-v1.md`: "`drain` 只用于实例/workspace
/// 正在停止接收或排空连接；`contention` 只用于 document lock wait/hold、rebase exhaustion 或
/// snapshot hard-trigger 的瞬时竞争。缺失/未知 reason 是 producer contract violation"). These two
/// carry *opposite* recovery semantics (permanent-ish drain vs. immediately-retryable contention)
/// and must never be collapsed into one terminal state -- see this package's own
/// `flow::command::map_write_rejection` for the fix this type exists to prevent from regressing:
/// folding both into a single `ApiError::Conflict` string once made an ordinary transient
/// `lock_timeout` masquerade as a permanent authorization failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerDrainingReason {
    /// The instance/workspace is actively stopping or shedding connections. Not retryable against
    /// the same server process; a client should reconnect (possibly to a different instance)
    /// after `retry_after_ms`.
    Drain,
    /// A transient, single-writer contention window (document lock wait/hold, rebase exhaustion,
    /// or a snapshot hard-trigger). Retryable almost immediately against the same server; never a
    /// sign of maintenance.
    Contention,
    /// The isolated write window could not decide this update for a load reason (the host gave the
    /// worker too little CPU, a concurrent edit made the update not sequential, or the host is short
    /// of resources), not because the document is over a limit. Retryable: `details.retry_mode` says
    /// whether to resend the same update or to rebase the edit onto the head and send a new one.
    /// Produced by `flow::collab::write::refusal`; never means the content itself is refused.
    ApplyBusy,
}

impl ServerDrainingReason {
    /// The frozen wire value (`error-mapping-v1.md`'s `details.reason`), also used as the
    /// `snake_case` value `flow::collab::frame::DrainReason` serializes to on the WebSocket wire --
    /// kept as an independent enum here (rather than importing that one) because `error.rs` sits
    /// below `flow` in the dependency graph and must not import from it.
    #[must_use]
    pub const fn wire_value(self) -> &'static str {
        match self {
            Self::Drain => "drain",
            Self::Contention => "contention",
            Self::ApplyBusy => "apply_busy",
        }
    }
}

/// How many *consecutive* rejections of the same kind end the connection, for the codes that keep
/// it on a single rejection (`error-mapping-v1.md`/`collab-protocol-v1.md`, both spelling it
/// "连续 3 次"). Paired with [`ApiErrorKind::repeated_failure_close_code`], which says *with which
/// close code*.
pub const REPEATED_FAILURE_CLOSE_STREAK: u32 = 3;

/// Stable, transport-independent error discriminant -- one variant per frozen "Stable semantic"
/// row of `contracts/error-mapping-v1.md`'s "稳定错误的五层映射" table, plus [`Self::Unclassified`]
/// for the pre-existing string-typed [`ApiError`] variants this type is layered on top of without
/// breaking their many existing call sites.
///
/// This is the single source of truth every consumer that needs to branch on *why* a request
/// failed (rather than just its HTTP status bucket) should use instead of matching on
/// [`ApiError`]'s human-readable message string: the WebSocket close-code mapping and the CLI
/// exit-code mapping both derive their tables from this type's own [`Self::ws_close_code`] /
/// [`Self::cli_exit_code`] methods, so the frozen contract's numbers live in exactly one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiErrorKind {
    /// No stable discriminant is available -- the default [`ApiError::kind`] for legacy call
    /// sites (`BadRequest`/`Conflict`/`Internal`/`Database`) that predate this contract and have
    /// not yet been migrated to [`ApiError::typed`]. Callers must not treat this as a real
    /// `error-mapping-v1.md` row: it carries none of that table's numbers and exists only so
    /// `ApiError::kind` can be total.
    Unclassified,
    Unauthenticated,
    Forbidden,
    FeatureDisabled,
    NotFound,
    UnsupportedProtocol,
    StaleFrontier,
    InvalidUpdate,
    PolicyRejected,
    LimitExceeded,
    ResyncRequired,
    /// A read could not obtain a stable authorization epoch within its bounded retries. This is
    /// not a denial: retrying after the supplied delay may succeed (`ADR-0018` AC-1).
    AuthorizationChurn,
    /// A deterministic, permanent **server-side** refusal: the operation will be refused
    /// identically on every attempt, so advertising it as retryable is a lie the caller acts on
    /// (`error-mapping-v1.md`, 2026-09-01: "永远不可能成功的失败,不得报成可重试").
    ///
    /// Distinct from [`Self::InvalidUpdate`]/[`Self::LimitExceeded`], which also never succeed on
    /// a retry but name a *caller-side* cause the caller can fix; and from
    /// [`Self::ServerDraining`], which names a *transient* server state a retry does clear. This
    /// variant is the one that says "the server refused, permanently, and it was not your input".
    ///
    /// Producers must keep its `details` to safe classification only -- the contract forbids
    /// echoing the driver's own error text back to a caller.
    ServerRejected,
    /// Carries the required `reason` discriminant (`error-mapping-v1.md`: "`server_draining.
    /// details.reason` 在 REST、MCP、CLI 与 WS control/close metadata 中都是 required") --
    /// deliberately part of the enum's own shape, not a side-channel string, so a caller cannot
    /// construct or match a `ServerDraining` without naming which reason it is.
    ServerDraining(ServerDrainingReason),
    ChecksumMismatch,
    UnsupportedFormat,
}

impl ApiErrorKind {
    /// The bare stable-semantic string (`error-mapping-v1.md`'s "Stable semantic" column, and the
    /// MCP/CLI JSON `error.code`/`error_code` value). `ServerDraining`'s two reasons share one
    /// stable code -- the reason itself is a separate field in the wire `details`, matching the
    /// contract's "MCP error structure" column: "recoverable=true，原样保留 required `reason`".
    #[must_use]
    pub const fn stable_code(self) -> &'static str {
        match self {
            Self::Unclassified => "unclassified",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::FeatureDisabled => "feature_disabled",
            Self::NotFound => "not_found",
            Self::UnsupportedProtocol => "unsupported_protocol",
            Self::StaleFrontier => "stale_frontier",
            Self::InvalidUpdate => "invalid_update",
            Self::PolicyRejected => "policy_rejected",
            Self::LimitExceeded => "limit_exceeded",
            Self::ResyncRequired => "resync_required",
            Self::AuthorizationChurn => "authorization_churn",
            Self::ServerRejected => "server_rejected",
            Self::ServerDraining(_) => "server_draining",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::UnsupportedFormat => "unsupported_format",
        }
    }

    /// The numeric envelope `code`/HTTP-status-shaped business code (`error-mapping-v1.md`'s
    /// "REST `ApiError` / envelope code / HTTP" column; REST itself always transports `HTTP 200`
    /// per that column's wire rule, this is the *body* `code`, matching the pre-existing
    /// `BadRequest`→400/`Forbidden`→403/etc. convention the legacy variants already use).
    /// [`Self::Unclassified`] returns `500` as a conservative placeholder; it is never actually
    /// read for that variant because [`ApiError::into_response`] only calls this method inside
    /// the `Typed` arm, and legacy variants compute their own status directly.
    /// [`Self::ServerRejected`] shares the number for a real reason rather than a placeholder one
    /// (`error-mapping-v1.md`: "`Internal` / 500 / HTTP 200"); the two are one arm only because
    /// `clippy::match_same_arms` forbids writing the identical body twice.
    #[must_use]
    pub const fn http_status_code(self) -> i32 {
        match self {
            Self::Unclassified | Self::ServerRejected => 500,
            Self::Unauthenticated => 401,
            Self::Forbidden | Self::FeatureDisabled | Self::PolicyRejected => 403,
            Self::NotFound => 404,
            Self::UnsupportedProtocol
            | Self::InvalidUpdate
            | Self::LimitExceeded
            | Self::ChecksumMismatch
            | Self::UnsupportedFormat => 400,
            Self::StaleFrontier | Self::ResyncRequired | Self::AuthorizationChurn | Self::ServerDraining(_) => 409,
        }
    }

    /// A short, fixed phrase for [`OperationResponseMeta::error_summary`], matching the shape the
    /// pre-existing legacy match arms already use ("bad request", "forbidden", ...).
    #[must_use]
    pub const fn error_summary(self) -> &'static str {
        match self {
            Self::Unclassified => "unclassified error",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::FeatureDisabled => "feature disabled",
            Self::NotFound => "not found",
            Self::UnsupportedProtocol => "unsupported protocol",
            Self::StaleFrontier => "stale frontier",
            Self::InvalidUpdate => "invalid update",
            Self::PolicyRejected => "policy rejected",
            Self::LimitExceeded => "limit exceeded",
            Self::ResyncRequired => "resync required",
            Self::AuthorizationChurn => "authorization churn",
            Self::ServerRejected => "server rejected",
            Self::ServerDraining(ServerDrainingReason::Drain) => "server draining",
            Self::ServerDraining(ServerDrainingReason::Contention | ServerDrainingReason::ApplyBusy) => "server busy",
            Self::ChecksumMismatch => "checksum mismatch",
            Self::UnsupportedFormat => "unsupported format",
        }
    }

    /// The CLI exit code (`error-mapping-v1.md`'s "CLI 退出码全集" table). `Unclassified` returns
    /// `1` -- a generic failure code, deliberately *not* one of the table's reserved 0/2-10 values
    /// (each of which has a frozen, specific meaning a legacy/unconverted error must not claim).
    #[must_use]
    pub const fn cli_exit_code(self) -> u8 {
        match self {
            Self::Unclassified => 1,
            Self::Unauthenticated => 3,
            Self::Forbidden | Self::FeatureDisabled | Self::PolicyRejected => 4,
            Self::NotFound => 5,
            Self::StaleFrontier | Self::ResyncRequired => 6,
            Self::UnsupportedProtocol | Self::InvalidUpdate | Self::ChecksumMismatch | Self::UnsupportedFormat => 7,
            Self::LimitExceeded => 8,
            // `server_rejected` is deliberately **not** 9 (`error-mapping-v1.md`, 2026-09-01).
            // 9's meaning in that table is "draining/network/**temporary** service failure —— 仅
            // 临时，读到它即可安全重试", so sharing it handed a permanent request defect to every
            // caller that reads only `$?` as a network blip to retry — reintroducing, at the
            // shell, exactly the infinite retry this code exists to end. A JSON discriminator
            // cannot reach a caller consuming an exit status, so the split has to be in the
            // number itself.
            //
            // And **not 10 either**, which is where the split first landed: `10` was already
            // "verify/integrity 命令执行成功但发现不一致" in the same table, so that move only
            // carried the ambiguity onto a different number instead of removing it
            // (`error-mapping-v1.md`, 2026-09-01 二次订正). `11` is the first code the frozen set
            // 0–10 leaves free. The lesson the contract records with it is the one worth keeping:
            // enumerate the whole allocated set before taking a number, rather than reading the
            // neighbouring rows.
            Self::ServerRejected => 11,
            // Both `server_draining` reasons *do* share 9 ("两种 reason 不拆退出码，JSON 保留
            // discriminator"), and that sharing is sound where the split above is not: both
            // reasons are retryable, so it never crosses the boundary `$?` is read for.
            Self::AuthorizationChurn | Self::ServerDraining(_) => 9,
        }
    }

    /// The WebSocket close code this rejection uses **when the connection is actually closed**
    /// for it (`error-mapping-v1.md`'s "WS close/control" column). `None` means the wire uses a
    /// `rejected`/`resync` control frame with the connection kept open instead of a close --
    /// `stale_frontier`, `resync_required`, `invalid_update` (closes only after repeated
    /// failures, at code `4400`, outside this frozen 4401/4403/4404/4406/4408/4410 set),
    /// `server_draining` with reason `contention`, and the REST/import-export-only
    /// `checksum_mismatch`/`unsupported_format` (contract: "n/a").
    #[must_use]
    pub const fn ws_close_code(self) -> Option<u16> {
        match self {
            Self::Unauthenticated => Some(4401),
            // `forbidden` closes at handshake; `policy_rejected` closes only when permission is
            // revoked mid-session (contract: "权限撤销时 4403") -- both use the same code.
            Self::Forbidden | Self::PolicyRejected => Some(4403),
            Self::FeatureDisabled | Self::NotFound => Some(4404),
            Self::UnsupportedProtocol => Some(4406),
            // Only when connection-level flooding triggers a close (contract: "单 update 可
            // rejected，连接洪泛则 close"); a single over-limit update stays a control frame.
            Self::LimitExceeded => Some(4408),
            Self::ServerDraining(ServerDrainingReason::Drain) => Some(4410),
            Self::Unclassified
            | Self::StaleFrontier
            | Self::InvalidUpdate
            | Self::ResyncRequired
            | Self::AuthorizationChurn
            // `server_rejected` refuses the *update*, not the session: the contract's own reason
            // is that killing a healthy connection turns one local failure into a full reconnect.
            // Its close is the repeated-failure one below, never a single-rejection close.
            | Self::ServerRejected
            | Self::ServerDraining(ServerDrainingReason::Contention | ServerDrainingReason::ApplyBusy)
            | Self::ChecksumMismatch
            | Self::UnsupportedFormat => None,
        }
    }

    /// The WS close code used when the *same* rejection repeats [`REPEATED_FAILURE_CLOSE_STREAK`]
    /// times in a row, for the two codes whose contract row keeps the connection on a single
    /// rejection but gives up after a streak: `invalid_update` ("连续 3 次后 4400") and
    /// `server_rejected` ("保持连接；**连续 3 次**关闭 4500").
    ///
    /// Deliberately *not* folded into [`Self::ws_close_code`]: that method answers "what code does
    /// this rejection close with", and for both of these the answer on any single rejection is
    /// "it does not close at all". Merging them would make a one-off `invalid_update` look like a
    /// connection-terminating event to every caller of that method.
    ///
    /// `4500` rather than another `44xx` because the meaning is server-side and not the caller's
    /// fault (`collab-protocol-v1.md`: "4500 取自 5xx 语义...44xx 段已分配至 4410").
    #[must_use]
    pub const fn repeated_failure_close_code(self) -> Option<u16> {
        match self {
            Self::InvalidUpdate => Some(4400),
            Self::ServerRejected => Some(4500),
            Self::Unclassified
            | Self::Unauthenticated
            | Self::Forbidden
            | Self::FeatureDisabled
            | Self::NotFound
            | Self::UnsupportedProtocol
            | Self::StaleFrontier
            | Self::PolicyRejected
            | Self::LimitExceeded
            | Self::ResyncRequired
            | Self::AuthorizationChurn
            | Self::ServerDraining(_)
            | Self::ChecksumMismatch
            | Self::UnsupportedFormat => None,
        }
    }

    /// The fixed `recoverable` value `error-mapping-v1.md`'s MCP/UI columns state explicitly.
    /// Where the contract leaves it caller/context-dependent (`policy_rejected`: "recoverable 取决
    /// 于 policy"; `limit_exceeded`: no fixed value given), this returns the conservative default
    /// (`false`) rather than guessing -- a caller with more context (e.g. a `retry_after_ms` on
    /// the concrete error) may still report `true` on the wire itself without this method lying by
    /// default.
    #[must_use]
    pub const fn recoverable(self) -> bool {
        match self {
            Self::Unauthenticated
            | Self::StaleFrontier
            | Self::ResyncRequired
            | Self::AuthorizationChurn
            | Self::ServerDraining(_) => true,
            Self::Unclassified
            | Self::Forbidden
            | Self::FeatureDisabled
            | Self::NotFound
            | Self::UnsupportedProtocol
            | Self::InvalidUpdate
            | Self::PolicyRejected
            | Self::LimitExceeded
            // `error-mapping-v1.md`: "recoverable=**false**" -- fixed, not context-dependent.
            | Self::ServerRejected
            | Self::ChecksumMismatch
            | Self::UnsupportedFormat => false,
        }
    }

    /// The UI i18n key (`error-mapping-v1.md`'s "UI key 与动作" column). `server_draining` is the
    /// one code whose key is reason-suffixed (contract: "`server_draining` 唯一 discriminator 是
    /// required `details.reason`" -- `drain`→`...drain`, `contention`→`...contention`, never a
    /// shared key a client would have to re-branch on `message` to disambiguate).
    #[must_use]
    pub const fn ui_key(self) -> &'static str {
        match self {
            Self::Unclassified => "flow.error.unclassified",
            Self::Unauthenticated => "flow.error.unauthenticated",
            Self::Forbidden => "flow.error.forbidden",
            Self::FeatureDisabled => "flow.error.feature_disabled",
            Self::NotFound => "flow.error.not_found",
            Self::UnsupportedProtocol => "flow.error.unsupported_protocol",
            Self::StaleFrontier => "flow.error.stale_frontier",
            Self::InvalidUpdate => "flow.error.invalid_update",
            Self::PolicyRejected => "flow.error.policy_rejected",
            Self::LimitExceeded => "flow.error.limit_exceeded",
            Self::ResyncRequired => "flow.error.resync_required",
            Self::AuthorizationChurn => "flow.error.authorization_churn",
            Self::ServerRejected => "flow.error.server_rejected",
            Self::ServerDraining(ServerDrainingReason::Drain) => "flow.error.server_draining.drain",
            Self::ServerDraining(ServerDrainingReason::Contention) => "flow.error.server_draining.contention",
            Self::ServerDraining(ServerDrainingReason::ApplyBusy) => "flow.error.server_draining.apply_busy",
            Self::ChecksumMismatch => "flow.error.checksum_mismatch",
            Self::UnsupportedFormat => "flow.error.unsupported_format",
        }
    }
}

/// `invalid_update.details.reason` for an idempotency key replayed with a different body
/// (`error-mapping-v1.md`'s approved reason table).
pub const IDEMPOTENCY_KEY_BODY_DRIFT_REASON: &str = "idempotency_key_body_drift";

/// `invalid_update.details.reason` for a *stored* relation found crossing a workspace boundary on a
/// read path (`GET relations`); also recorded as a `cross_workspace_relation` integrity record.
/// Write paths (create `project_id`/`parent_object_id`, `move_object` target) never use it: a
/// cross-workspace id there answers the same `not_found` a missing id does (`error-mapping-v1.md`).
pub const CROSS_WORKSPACE_RELATION_REASON: &str = "cross_workspace_relation";

/// `invalid_update.details.reason` for a collaboration update whose causal dependencies are not in
/// the document (`error-mapping-v1.md`'s approved reason table).
pub const CAUSAL_DEPENDENCY_MISSING_REASON: &str = "causal_dependency_missing";

tokio::task_local! {
    /// Present while the current task serves a request of a typed surface; see
    /// [`with_typed_database_failures`].
    static TYPED_DATABASE_FAILURES: ();
}

/// Runs `serve` with database failures rendered as typed envelopes.
///
/// An [`ApiError::Database`] turned into a response while `serve` is being polled answers
/// `server_rejected` or `server_draining` (see [`ApiError::typed_database_failure`]) instead of
/// the legacy envelope. Everything else, and every response rendered outside such a scope, is
/// unchanged. The error value itself is not touched, so code that inspects it before it becomes a
/// response (retry loops, [`ApiError::is_deterministic_database_failure`]) still sees the driver
/// error.
///
/// Used by the Flow and sprint route boundaries.
pub(crate) async fn with_typed_database_failures<F: Future>(serve: F) -> F::Output {
    TYPED_DATABASE_FAILURES.scope((), serve).await
}

/// Render database failures from both authentication and the route in the typed envelope.
pub async fn typed_database_errors(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    with_typed_database_failures(next.run(request)).await
}

fn typed_database_failures_enabled() -> bool {
    TYPED_DATABASE_FAILURES.try_with(|()| ()).is_ok()
}

/// How a database failure carrying `sqlstate` is reported when it is rendered on a typed surface.
///
/// This is [`classify_sqlstate`] with one addition: class `P0` (an exception a `PL/pgSQL`
/// function raised; a `RAISE EXCEPTION` without an `ERRCODE` is `P0001`) is a refusal. The
/// application's own database functions raise it for input they will reject every time, and
/// telling the client to retry such a request only repeats it. A function that means a transient
/// condition raises that condition's own `SQLSTATE`, which is classified as before.
///
/// It decides the response only. Retry loops keep asking [`classify_db_failure`] and
/// [`ApiError::is_known_transient_database_failure`], whose answers for class `P0` are unchanged.
fn response_class_of_sqlstate(sqlstate: Option<&str>) -> DbFailureClass {
    match sqlstate {
        Some(code) if code.starts_with("P0") => DbFailureClass::Deterministic,
        Some(code) => classify_sqlstate(code),
        None => DbFailureClass::Transient,
    }
}

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    /// A 400/409-style refusal that keeps the legacy status buckets but names itself: a stable
    /// `error_code` and optional structured `details` let a client show its own text instead of
    /// matching the message. For refusals of one resource's rules (the sprint lifecycle), not for
    /// the Flow surfaces, which use [`Self::Typed`].
    #[error("{message}")]
    Coded {
        status: i32,
        code: &'static str,
        message: String,
        details: Option<Value>,
    },
    /// Optimistic editing conflict outside the Flow CRDT protocol. No current private metadata.
    #[error("resource changed; review changes before retrying")]
    VersionConflict(&'static str),
    #[error("internal server error")]
    Internal,
    #[error("database error")]
    Database(#[from] sea_orm::DbErr),
    /// A rejection carrying an explicit, stable [`ApiErrorKind`] discriminant alongside a
    /// caller-safe message and optional structured `details` (`error-mapping-v1.md`'s per-code
    /// `details` shapes, e.g. `stale_frontier`'s `{current_seq,current_frontier}` or
    /// `server_draining`'s `{reason,retry_after_ms}`). New call sites that need a machine-readable
    /// reason (WS close-code mapping, CLI exit codes, `flow.command.rejected` audit payloads)
    /// should construct this via [`ApiError::typed`]/the `ApiError::policy_rejected`-style
    /// constructors below instead of the string-typed variants above, which stay exactly as they
    /// are for their hundreds of existing call sites across the rest of the app.
    #[error("{message}")]
    Typed {
        kind: ApiErrorKind,
        message: String,
        details: Option<Value>,
    },
}

impl ApiError {
    /// Whether this error is a database refusal that retrying cannot possibly fix.
    ///
    /// The one question a retry loop has to ask before spending another attempt, and the one
    /// `flow::collab::write` never asked. See [`classify_db_failure`].
    #[must_use]
    pub fn is_deterministic_database_failure(&self) -> bool {
        matches!(self, Self::Database(err) if classify_db_failure(err) == DbFailureClass::Deterministic)
    }

    /// The `SQLSTATE` the database attached to this error, if it is a database error that carries
    /// one. For server-side diagnostics only: it names *which* transient condition a retry loop
    /// ran into (`55P03` lock wait, `57014` statement timeout, ...) and must never be put on a
    /// wire that `error-mapping-v1.md` forbids echoing driver detail onto.
    #[must_use]
    pub fn database_sqlstate(&self) -> Option<String> {
        match self {
            Self::Database(err) => sqlstate(err),
            _ => None,
        }
    }

    /// Whether `PostgreSQL` identified this error as one of the transient server/transaction
    /// conditions that an in-process command loop may safely retry. Unlike
    /// [`classify_db_failure`], this deliberately does not default an unknown SQLSTATE (or an
    /// error without one) to transient: callers such as fault-injection tests must still observe
    /// application-defined exceptions rather than having them converted into contention.
    #[must_use]
    pub fn is_known_transient_database_failure(&self) -> bool {
        matches!(self, Self::Database(err) if sqlstate(err).is_some_and(|code| is_known_transient_sqlstate(&code)))
    }

    /// A `400` refusal carrying a stable `error_code` (see [`Self::Coded`]).
    pub fn bad_request_coded(code: &'static str, message: impl Into<String>) -> Self {
        Self::Coded {
            status: 400,
            code,
            message: message.into(),
            details: None,
        }
    }

    /// A `409` refusal carrying a stable `error_code` and optional `details` (see [`Self::Coded`]).
    pub fn conflict_coded(code: &'static str, message: impl Into<String>, details: Option<Value>) -> Self {
        Self::Coded {
            status: 409,
            code,
            message: message.into(),
            details,
        }
    }

    /// Constructs a [`Self::Typed`] error with no structured `details`.
    pub fn typed(kind: ApiErrorKind, message: impl Into<String>) -> Self {
        Self::Typed {
            kind,
            message: message.into(),
            details: None,
        }
    }

    pub(crate) fn typed_with_details(kind: ApiErrorKind, message: impl Into<String>, details: Value) -> Self {
        Self::Typed {
            kind,
            message: message.into(),
            details: Some(details),
        }
    }

    /// `forbidden`: the caller is identified but not allowed (`error-mapping-v1.md`: `Forbidden` /
    /// 403). Paths that must not reveal whether the target exists use [`Self::not_found`] instead.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::Forbidden, message)
    }

    /// `not_found`, also the shape for "exists but not visible to you" (`error-mapping-v1.md`:
    /// "cross-workspace 也归此类"; "不泄露 object/document").
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::NotFound, message)
    }

    /// The typed twin of the legacy [`Self::Internal`]: `error-mapping-v1.md` maps `server_rejected`
    /// to exactly `Internal` / 500, so an internal failure on a typed surface is reported as that
    /// stable code, with no `details` (an unclassified failure has no approved reason to name) and
    /// the same caller-safe message the legacy variant used.
    pub fn internal() -> Self {
        Self::typed(ApiErrorKind::ServerRejected, "internal server error")
    }

    /// The error for a database failure in code that reports such failures as [`Self::Internal`]
    /// (the authentication middleware looking up a credential, before the operation runs).
    ///
    /// While a typed surface serves the request (see [`with_typed_database_failures`]) the driver
    /// error is kept, so the response is the same typed envelope a handler's database failure
    /// gets. Anywhere else it is [`Self::Internal`], as it has always been, and the response is
    /// unchanged.
    pub(crate) fn internal_database_failure(err: sea_orm::DbErr) -> Self {
        if typed_database_failures_enabled() {
            Self::Database(err)
        } else {
            Self::Internal
        }
    }

    /// The error for a failure that happens after the operation it belongs to has already run
    /// (the authentication middleware could not write a bot operation's attribution record).
    ///
    /// While a typed surface serves the request this is always [`Self::internal`], that is
    /// `server_rejected` with no `details`, whatever made the write fail. It is never
    /// `server_draining`: that code tells the client to send the request again, and the operation
    /// has been carried out, so a command without an idempotency key would run twice. Anywhere
    /// else it is [`Self::Internal`], as it has always been, and the response is unchanged.
    pub(crate) fn internal_after_operation() -> Self {
        if typed_database_failures_enabled() {
            Self::internal()
        } else {
            Self::Internal
        }
    }

    /// The typed answer for a database failure of class `class` on a typed surface.
    ///
    /// A deterministic refusal (constraint, data or schema error, or an exception raised by a
    /// database function; see [`response_class_of_sqlstate`]) is `server_rejected` with
    /// `details.reason = "deterministic_database_refusal"`: the same request will be refused
    /// again. Anything else (connection, pool, a transient or unrecognized `SQLSTATE`, none at
    /// all) is `server_draining` with `reason = "contention"`, retryable after
    /// [`crate::flow::IN_FLIGHT_RETRY_AFTER_MS`], the delay the surface already publishes for a
    /// request that has to wait on another one. Neither carries anything of the driver's error.
    fn typed_database_failure(class: DbFailureClass) -> Self {
        match class {
            DbFailureClass::Deterministic => {
                Self::server_rejected(crate::flow::collab::frame::SERVER_REJECTED_REASON_DATABASE)
            }
            DbFailureClass::Transient => Self::server_draining(
                ServerDrainingReason::Contention,
                crate::flow::IN_FLIGHT_RETRY_AFTER_MS,
                "server_draining",
            ),
        }
    }

    /// `invalid_update` with `details.reason = "idempotency_key_body_drift"` (`error-mapping-v1.md`,
    /// 2026-10-10): the idempotency key was already used with a different request body (including a
    /// dry-run reusing an execute key or vice versa). Distinct from `stale_frontier` by `error_code`
    /// itself, so no caller has to read `message` to tell the two 409-era causes apart.
    pub fn idempotency_key_body_drift(message: impl Into<String>) -> Self {
        Self::invalid_update_with_details(message, json!({ "reason": IDEMPOTENCY_KEY_BODY_DRIFT_REASON }))
    }

    /// Re-expresses a legacy string-typed variant as the [`Self::Typed`] error with the one stable
    /// code its status unambiguously means, keeping the message. For typed surfaces (Flow) that
    /// call shared helpers which still produce the legacy shape -- workspace membership checks in
    /// `middleware::bot_auth` above all -- so that the response carries an `error_code` without
    /// changing those helpers for every other route.
    ///
    /// `Database` is kept as is: its retry classification ([`Self::is_deterministic_database_failure`],
    /// [`Self::is_known_transient_database_failure`]) needs the driver error. It becomes typed only
    /// when it is rendered as a response inside [`with_typed_database_failures`]. `Conflict` is kept as
    /// is because the 409 bucket has several stable codes and guessing one would be worse than
    /// leaving it unclassified; no shared helper reachable from Flow produces it.
    #[must_use]
    pub fn into_typed(self) -> Self {
        match self {
            Self::Unauthorized(message) => Self::unauthenticated(message),
            Self::Forbidden(message) => Self::forbidden(message),
            Self::NotFound(message) => Self::not_found(message),
            Self::BadRequest(message) => Self::invalid_update(message),
            Self::Internal => Self::internal(),
            other @ (Self::Conflict(_)
            | Self::Coded { .. }
            | Self::VersionConflict(_)
            | Self::Database(_)
            | Self::Typed { .. }) => other,
        }
    }

    /// Adds one `details` entry to a [`Self::Typed`] error, keeping its kind, message and every
    /// existing detail (an existing entry under `key` is replaced). Legacy variants carry no
    /// `details` on the wire and are returned unchanged; callers convert them with
    /// [`Self::into_typed`] first. Only safe classification may be added (`error-mapping-v1.md`).
    #[must_use]
    pub fn with_detail(self, key: &str, value: Value) -> Self {
        match self {
            Self::Typed { kind, message, details } => {
                let mut map = match details {
                    Some(Value::Object(map)) => map,
                    _ => Map::new(),
                };
                map.insert(key.to_string(), value);
                Self::Typed {
                    kind,
                    message,
                    details: Some(Value::Object(map)),
                }
            }
            other => other,
        }
    }

    /// Whether this error is a database failure (deterministic or transient). Lets typed call
    /// sites branch on "came from the driver" without naming the legacy variant.
    #[must_use]
    pub const fn is_database_failure(&self) -> bool {
        matches!(self, Self::Database(_))
    }

    /// Whether this error is the untyped internal failure. Lets typed call sites branch on it
    /// without naming the legacy variant.
    #[must_use]
    pub const fn is_internal_failure(&self) -> bool {
        matches!(self, Self::Internal)
    }

    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::Unauthenticated, message)
    }

    pub fn feature_disabled(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::FeatureDisabled, message)
    }

    pub fn unsupported_protocol(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::UnsupportedProtocol, message)
    }

    pub fn invalid_update(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::InvalidUpdate, message)
    }

    /// A bounded authorization read exhausted its epoch-stability retries. The retry hint is
    /// required on every transport so callers never have to guess a backoff.
    pub fn authorization_churn(retry_after_ms: u64) -> Self {
        Self::typed_with_details(
            ApiErrorKind::AuthorizationChurn,
            "authorization changed repeatedly while the read was being evaluated",
            json!({ "retry_after_ms": retry_after_ms }),
        )
    }

    /// A deterministic, permanent server-side refusal, carrying only the safe classification
    /// `reason` (`error-mapping-v1.md`: "details 只含安全的分类信息,不回显驱动错误原文" -- the
    /// driver's own text is logged server-side and never travels).
    ///
    /// Field name `reason` reuses the spelling `server_draining` already froze, per the contract's
    /// own "不为同一个概念造第二种拼写".
    pub fn server_rejected(reason: &str) -> Self {
        Self::typed_with_details(
            ApiErrorKind::ServerRejected,
            "server_rejected",
            json!({ "reason": reason }),
        )
    }

    /// `invalid_update` carrying a machine-readable `details.reason`.
    ///
    /// `error-mapping-v1.md` freezes no `details` shape for `invalid_update`, but `ADR-0013` §2.2
    /// and `rest-api-v1.md`'s `move_object` clause both name a *reason code*
    /// (`subtree_spans_multiple_projects`) that a caller has to branch on, and the same document's
    /// first rule is "禁止用英文 message 分支". A reason code that only exists inside the message
    /// string would violate exactly that. The field name mirrors `server_draining`'s
    /// `details.reason`, which is the one reason discriminator the contract has already frozen, so
    /// this does not invent a second spelling for the same idea.
    pub fn invalid_update_with_details(message: impl Into<String>, details: Value) -> Self {
        Self::typed_with_details(ApiErrorKind::InvalidUpdate, message, details)
    }

    pub fn policy_rejected(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::PolicyRejected, message)
    }

    /// `policy_rejected` carrying the structured `details` `rest-api-v1.md`'s self-lockout clause
    /// requires: "`details` 只含档位变化摘要，不泄漏其它 principal 的身份以外信息". The caller owns
    /// what goes in — this constructor deliberately does not assemble it, so the one place that
    /// knows which fields are safe stays the one place that decides.
    pub fn policy_rejected_with_details(message: impl Into<String>, details: Value) -> Self {
        Self::typed_with_details(ApiErrorKind::PolicyRejected, message, details)
    }

    pub fn checksum_mismatch(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::ChecksumMismatch, message)
    }

    pub fn unsupported_format(message: impl Into<String>) -> Self {
        Self::typed(ApiErrorKind::UnsupportedFormat, message)
    }

    /// `error-mapping-v1.md`'s `stale_frontier` `details`: `{current_seq,current_frontier}`, both
    /// optional (the wire only includes what the caller has).
    pub fn stale_frontier(
        message: impl Into<String>,
        current_seq: Option<i64>,
        current_frontier_b64: Option<&str>,
    ) -> Self {
        let mut details = Map::new();
        if let Some(seq) = current_seq {
            details.insert("current_seq".to_string(), json!(seq));
        }
        if let Some(frontier) = current_frontier_b64 {
            details.insert("current_frontier".to_string(), json!(frontier));
        }
        Self::typed_with_details(ApiErrorKind::StaleFrontier, message, Value::Object(details))
    }

    /// `error-mapping-v1.md`'s `resync_required` `details`: `{minimum_snapshot_seq}`.
    pub fn resync_required(message: impl Into<String>, minimum_snapshot_seq: Option<i64>) -> Self {
        let mut details = Map::new();
        if let Some(seq) = minimum_snapshot_seq {
            details.insert("minimum_snapshot_seq".to_string(), json!(seq));
        }
        Self::typed_with_details(ApiErrorKind::ResyncRequired, message, Value::Object(details))
    }

    /// `error-mapping-v1.md`'s `limit_exceeded` `details`: `{limit_kind,limit,observed?,
    /// retry_after_ms?}` -- `limit_kind` is the only field the contract calls out as always
    /// present ("kind 全集见 limits-v1.md，只含安全数值").
    pub fn limit_exceeded(
        message: impl Into<String>,
        limit_kind: &str,
        limit: Option<Value>,
        observed: Option<Value>,
        retry_after_ms: Option<u64>,
    ) -> Self {
        let mut details = Map::new();
        details.insert("limit_kind".to_string(), json!(limit_kind));
        if let Some(limit) = limit {
            details.insert("limit".to_string(), limit);
        }
        if let Some(observed) = observed {
            details.insert("observed".to_string(), observed);
        }
        if let Some(retry_after_ms) = retry_after_ms {
            details.insert("retry_after_ms".to_string(), json!(retry_after_ms));
        }
        Self::typed_with_details(ApiErrorKind::LimitExceeded, message, Value::Object(details))
    }

    /// `error-mapping-v1.md`'s `server_draining` `details`: `{reason,retry_after_ms}`, both
    /// required -- `reason` lives in [`ApiErrorKind::ServerDraining`] itself (not a side field) so
    /// it can never be omitted or misspelled independently of the discriminant.
    pub fn server_draining(reason: ServerDrainingReason, retry_after_ms: u64, message: impl Into<String>) -> Self {
        Self::typed_with_details(
            ApiErrorKind::ServerDraining(reason),
            message,
            json!({ "retry_after_ms": retry_after_ms }),
        )
    }

    /// `server_draining` with the reason `apply_busy`: the write was refused for a load reason and
    /// nothing was applied. `details` carries `retry_after_ms` (a lower bound on the next attempt),
    /// `retry_mode` (`"resend"` or `"rebase"`; REST callers always get `"resend"`) and `cause` (a
    /// diagnostic: `cpu_starved`, `needs_sequential`, `setup_starved`, `worker_resources`).
    pub fn server_busy(cause: &str, retry_mode: &str, retry_after_ms: u64) -> Self {
        Self::typed_with_details(
            ApiErrorKind::ServerDraining(ServerDrainingReason::ApplyBusy),
            "server_draining",
            json!({ "retry_after_ms": retry_after_ms, "retry_mode": retry_mode, "cause": cause }),
        )
    }

    /// The best-effort [`ApiErrorKind`] for any [`ApiError`], including the legacy string-typed
    /// variants that predate this contract. [`Self::Typed`] returns its own exact discriminant;
    /// `Unauthorized`/`Forbidden`/`NotFound` return the one [`ApiErrorKind`] their HTTP status
    /// unambiguously means regardless of which part of the app raised them (401/403/404 each have
    /// exactly one meaning in `error-mapping-v1.md`'s table). `BadRequest`/`Conflict`/`Internal`/
    /// `Database` return [`ApiErrorKind::Unclassified`] rather than guess among that bucket's
    /// several possible stable codes (`error-mapping-v1.md`'s 400 bucket alone covers
    /// `unsupported_protocol`/`invalid_update`/`limit_exceeded`/`checksum_mismatch`/
    /// `unsupported_format`) -- a wrong guess here would be worse than an honest "unknown" for a
    /// consumer branching on the result.
    #[must_use]
    pub const fn kind(&self) -> ApiErrorKind {
        match self {
            Self::Typed { kind, .. } => *kind,
            Self::Unauthorized(_) => ApiErrorKind::Unauthenticated,
            Self::Forbidden(_) => ApiErrorKind::Forbidden,
            Self::NotFound(_) => ApiErrorKind::NotFound,
            Self::BadRequest(_)
            | Self::Conflict(_)
            | Self::Coded { .. }
            | Self::VersionConflict(_)
            | Self::Internal
            | Self::Database(_) => ApiErrorKind::Unclassified,
        }
    }
}

impl ApiError {
    /// The pre-existing legacy envelope shape (`ApiResponse::error`), unchanged from before
    /// [`ApiErrorKind`] existed. Factored out so [`IntoResponse::into_response`] can be one flat
    /// match over every [`ApiError`] variant instead of matching twice over the same enum (which
    /// would need an unreachable, panic-capable arm for [`ApiError::Typed`] in the second match --
    /// banned in production code by this repo's iron rules).
    fn legacy_response(code: i32, message: &str, error_summary: &'static str) -> axum::response::Response {
        let mut response = (StatusCode::OK, ApiResponse::error(code, message)).into_response();
        response.extensions_mut().insert(OperationResponseMeta {
            business_code: code,
            error_summary: Some(error_summary),
        });
        response
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        match self {
            Self::Typed { kind, message, details } => {
                let code = kind.http_status_code();
                let mut merged_details = if let ApiErrorKind::ServerDraining(reason) = kind {
                    let mut reason_only = Map::new();
                    reason_only.insert("reason".to_string(), json!(reason.wire_value()));
                    Some(reason_only)
                } else {
                    None
                };
                if let Some(Value::Object(extra_map)) = details {
                    let merged = merged_details.get_or_insert_with(Map::new);
                    for (key, value) in extra_map {
                        merged.insert(key, value);
                    }
                }

                // Same envelope shape every other response uses (`ApiResponse`), not a parallel
                // hand-built JSON body: `data` stays explicitly `null` (never omitted, unlike the
                // legacy string-typed variants below, which skip it entirely on error) so this
                // does not change the wire shape callers already depend on.
                let body = ApiResponse::<Value> {
                    code,
                    message,
                    data: Some(Value::Null),
                    error_code: Some(kind.stable_code()),
                    details: merged_details.map(Value::Object),
                };
                let mut response = (StatusCode::OK, Json(body)).into_response();
                response.extensions_mut().insert(OperationResponseMeta {
                    business_code: code,
                    error_summary: Some(kind.error_summary()),
                });
                response
            }
            Self::BadRequest(msg) => Self::legacy_response(400, &msg, "bad request"),
            Self::Unauthorized(msg) => Self::legacy_response(401, &msg, "unauthorized"),
            Self::Forbidden(msg) => Self::legacy_response(403, &msg, "forbidden"),
            Self::NotFound(msg) => Self::legacy_response(404, &msg, "not found"),
            Self::VersionConflict(reason) => {
                let body = ApiResponse::<Value> {
                    code: 409,
                    message: "resource changed; review changes before retrying".into(),
                    data: Some(Value::Null),
                    error_code: Some("version_conflict"),
                    details: Some(json!({"reason":reason,"action":"review_and_retry","write_state":"not_accepted"})),
                };
                let mut response = (StatusCode::CONFLICT, Json(body)).into_response();
                response.extensions_mut().insert(OperationResponseMeta {
                    business_code: 409,
                    error_summary: Some("version conflict"),
                });
                response
            }
            Self::Conflict(msg) => Self::legacy_response(409, &msg, "conflict"),
            Self::Coded {
                status,
                code,
                message,
                details,
            } => {
                let body = ApiResponse::<Value> {
                    code: status,
                    message,
                    data: None,
                    error_code: Some(code),
                    details,
                };
                let mut response = (StatusCode::OK, Json(body)).into_response();
                response.extensions_mut().insert(OperationResponseMeta {
                    business_code: status,
                    error_summary: Some(if status == 409 { "conflict" } else { "bad request" }),
                });
                response
            }
            Self::Internal => Self::legacy_response(500, "internal server error", "internal server error"),
            Self::Database(err) => {
                // The client envelope stays the fixed "database error" string. The driver
                // message (constraint, column type, SQLSTATE) is server-side only.
                tracing::error!(error = %err, "database error: {err}");
                if typed_database_failures_enabled() {
                    // Always a `Typed` error, so this does not come back to this arm.
                    let class = response_class_of_sqlstate(sqlstate(&err).as_deref());
                    return Self::typed_database_failure(class).into_response();
                }
                Self::legacy_response(500, "database error", "database error")
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::panic)]
mod apply_busy_tests {
    use super::{ApiError, ApiErrorKind, ServerDrainingReason};

    /// The `apply_busy` reason is a retryable `server_draining`: it shares the HTTP envelope code 409,
    /// the CLI exit code 9 and the kept-open WebSocket with `contention`, and has its own wire value
    /// and UI key.
    #[test]
    fn apply_busy_is_a_retryable_server_draining_on_every_channel() {
        let kind = ApiErrorKind::ServerDraining(ServerDrainingReason::ApplyBusy);
        assert_eq!(ServerDrainingReason::ApplyBusy.wire_value(), "apply_busy");
        assert_eq!(kind.stable_code(), "server_draining");
        assert_eq!(kind.http_status_code(), 409);
        assert_eq!(kind.cli_exit_code(), 9);
        assert!(kind.recoverable());
        assert_eq!(kind.ws_close_code(), None, "the connection is kept");
        assert_eq!(kind.error_summary(), "server busy");
        assert_eq!(kind.ui_key(), "flow.error.server_draining.apply_busy");
        assert_ne!(kind, ApiErrorKind::ServerDraining(ServerDrainingReason::Contention));
    }

    #[test]
    fn server_busy_carries_retry_after_retry_mode_and_cause() {
        let error = ApiError::server_busy("cpu_starved", "resend", 250);
        assert_eq!(
            error.kind(),
            ApiErrorKind::ServerDraining(ServerDrainingReason::ApplyBusy)
        );
        let ApiError::Typed { details, .. } = error else {
            panic!("a typed error");
        };
        assert_eq!(
            details,
            Some(serde_json::json!({"retry_after_ms": 250, "retry_mode": "resend", "cause": "cpu_starved"}))
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod server_rejected_row_tests {
    use super::{ApiError, ApiErrorKind, REPEATED_FAILURE_CLOSE_STREAK, ServerDrainingReason};

    #[test]
    fn authorization_churn_row_is_retryable_and_distinct_from_forbidden() {
        let churn = ApiErrorKind::AuthorizationChurn;
        let forbidden = ApiErrorKind::Forbidden;
        assert_eq!(churn.stable_code(), "authorization_churn");
        assert_eq!(churn.http_status_code(), 409);
        assert_eq!(churn.cli_exit_code(), 9);
        assert_eq!(churn.ui_key(), "flow.error.authorization_churn");
        assert!(churn.recoverable());
        assert_eq!(churn.ws_close_code(), None, "one rejected frame keeps the socket open");
        assert_ne!(churn.stable_code(), forbidden.stable_code());
        assert_ne!(churn.http_status_code(), forbidden.http_status_code());
        assert_ne!(churn.recoverable(), forbidden.recoverable());
    }

    /// `error-mapping-v1.md`'s `server_rejected` row, transcribed cell by cell.
    ///
    /// Every number here is frozen contract, and none of them is derivable from the others — a
    /// wrong `cli_exit_code` or a wrong close code is invisible to any behavioural test that does
    /// not happen to read that particular cell, which is why the row is pinned as a row.
    #[test]
    fn the_server_rejected_row_matches_the_frozen_contract_cell_for_cell() {
        let kind = ApiErrorKind::ServerRejected;

        // | `server_rejected` | `Internal` / 500 / HTTP 200 | ... | 11 | ... |
        assert_eq!(kind.stable_code(), "server_rejected");
        assert_eq!(kind.http_status_code(), 500);
        // 11, not 9 and not 10: see `cli_exit_code`. A caller that reads only the status must
        // not be told "temporary" about a refusal that is permanent (9), and must not be unable to
        // tell it from a verify command that ran fine and found a mismatch (10).
        assert_eq!(kind.cli_exit_code(), 11);
        assert_ne!(
            kind.cli_exit_code(),
            ApiErrorKind::ServerDraining(ServerDrainingReason::Drain).cli_exit_code(),
            "sharing 9 with server_draining is what made a shell retry a permanent refusal"
        );
        // `10` has a frozen meaning of its own in the same table. No `ApiErrorKind` produces it
        // (it belongs to a verify command's own outcome, not to an error), so it is written as a
        // literal here on purpose: this asserts the *number* stays free of this code, which is the
        // thing the second correction was about.
        assert_ne!(
            kind.cli_exit_code(),
            10,
            "10 is `verify/integrity 命令执行成功但发现不一致`; taking it moved the ambiguity rather \
             than removing it"
        );
        assert_eq!(kind.ui_key(), "flow.error.server_rejected");
        // "recoverable=**false**" -- fixed by the contract, not context-dependent.
        assert!(!kind.recoverable());
        // "保持连接；**连续 3 次**关闭 4500": no close on a single rejection...
        assert_eq!(kind.ws_close_code(), None);
        // ...and 4500 only after the streak.
        assert_eq!(kind.repeated_failure_close_code(), Some(4500));
        assert_eq!(REPEATED_FAILURE_CLOSE_STREAK, 3);
    }

    /// The confusion this code exists to end: `server_draining` says "try again",
    /// `server_rejected` says "this will never work". A client that reads the wrong one either
    /// gives up on a write that would have landed, or retries one that never will.
    ///
    /// The exit code is part of that separation as of 2026-09-01: `server_rejected` is `11` and
    /// `server_draining` is `9`, because `9` is defined for the whole CLI as *temporary* and a
    /// caller reading only `$?` has no JSON to disambiguate with.
    ///
    /// One cell still does **not** separate them, and assuming it does is how a consumer ends up
    /// telling the two apart by accident: `ws_close_code` is `None` for both `server_rejected` and
    /// `server_draining{contention}` — neither closes on a single rejection, so **close behaviour
    /// is not a discriminator** until a streak has accumulated.
    #[test]
    fn server_rejected_is_separable_from_server_draining_on_every_channel_a_client_branches_on() {
        let rejected = ApiErrorKind::ServerRejected;
        for draining in [
            ApiErrorKind::ServerDraining(ServerDrainingReason::Drain),
            ApiErrorKind::ServerDraining(ServerDrainingReason::Contention),
        ] {
            assert_ne!(rejected, draining);
            assert_ne!(rejected.stable_code(), draining.stable_code());
            assert_ne!(rejected.ui_key(), draining.ui_key());
            assert_ne!(
                rejected.recoverable(),
                draining.recoverable(),
                "{draining:?} is retryable and server_rejected is not; collapsing that is the whole defect"
            );
            assert_ne!(
                rejected.repeated_failure_close_code(),
                draining.repeated_failure_close_code(),
                "only server_rejected gives up on the connection after a streak"
            );
            assert_ne!(
                rejected.cli_exit_code(),
                draining.cli_exit_code(),
                "a shell reading only the exit status must be able to tell a permanent refusal \
                 from a temporary one"
            );
        }
        // Spelled out rather than left implicit: on a single rejection, close behaviour tells a
        // client nothing about which of these two it just received.
        assert_eq!(
            ApiErrorKind::ServerDraining(ServerDrainingReason::Contention).ws_close_code(),
            rejected.ws_close_code()
        );
        assert_ne!(
            ApiErrorKind::ServerDraining(ServerDrainingReason::Drain).ws_close_code(),
            rejected.ws_close_code()
        );
    }

    /// `repeated_failure_close_code` answers a different question from `ws_close_code`, and the
    /// two must not be conflated: the codes that have a streak close have *no* single-rejection
    /// close, and every code that closes on a single rejection has no streak close.
    #[test]
    fn a_streak_close_code_exists_exactly_where_a_single_rejection_close_does_not() {
        for kind in [ApiErrorKind::InvalidUpdate, ApiErrorKind::ServerRejected] {
            assert_eq!(kind.ws_close_code(), None, "{kind:?} must not close on one rejection");
            assert!(
                kind.repeated_failure_close_code().is_some(),
                "{kind:?} must close after a streak"
            );
        }
        assert_eq!(ApiErrorKind::InvalidUpdate.repeated_failure_close_code(), Some(4400));
        for kind in [
            ApiErrorKind::Unauthenticated,
            ApiErrorKind::Forbidden,
            ApiErrorKind::FeatureDisabled,
            ApiErrorKind::NotFound,
            ApiErrorKind::UnsupportedProtocol,
            ApiErrorKind::LimitExceeded,
            ApiErrorKind::ServerDraining(ServerDrainingReason::Drain),
            ApiErrorKind::StaleFrontier,
            ApiErrorKind::ResyncRequired,
            ApiErrorKind::AuthorizationChurn,
            ApiErrorKind::PolicyRejected,
            ApiErrorKind::ChecksumMismatch,
            ApiErrorKind::UnsupportedFormat,
            ApiErrorKind::ServerDraining(ServerDrainingReason::Contention),
            ApiErrorKind::Unclassified,
        ] {
            assert_eq!(
                kind.repeated_failure_close_code(),
                None,
                "{kind:?} has no streak close in the frozen table"
            );
        }
    }

    /// "details 只含安全的分类信息，不回显驱动错误原文": the constructor must carry the
    /// classification and refuse to become a channel for anything else.
    #[test]
    fn the_constructor_carries_only_the_classification_reason() {
        let err = ApiError::server_rejected("deterministic_database_refusal");
        assert_eq!(err.kind(), ApiErrorKind::ServerRejected);
        let ApiError::Typed { details, message, .. } = err else {
            panic!("server_rejected must be a typed error");
        };
        assert_eq!(message, "server_rejected");
        let details = details.expect("carries details");
        let object = details.as_object().expect("details is an object");
        assert_eq!(object.keys().collect::<Vec<_>>(), vec!["reason"]);
        assert_eq!(object["reason"], "deterministic_database_refusal");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod typed_database_failure_tests {
    use super::{
        ApiError, DbFailureClass, classify_sqlstate, is_known_transient_sqlstate, response_class_of_sqlstate,
        with_typed_database_failures,
    };
    use axum::response::IntoResponse;
    use sea_orm::{DbErr, RuntimeErr};
    use serde_json::{Value, json};

    const DRIVER_TEXT: &str = "pool timed out while waiting for an open connection to db.internal.example";

    async fn rendered() -> (Vec<u8>, Option<i32>) {
        let response = ApiError::Database(DbErr::Conn(RuntimeErr::Internal(DRIVER_TEXT.to_string()))).into_response();
        let business_code = response
            .extensions()
            .get::<crate::response::OperationResponseMeta>()
            .map(|meta| meta.business_code);
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("the body is readable")
            .to_vec();
        (body, business_code)
    }

    /// Outside the scope a database failure is the legacy envelope, byte for byte; inside it the
    /// same error is `server_draining` / `contention` (no `SQLSTATE`, so not deterministic) with
    /// nothing of the driver's text, and the operation metadata reports the code that was sent.
    /// The scope ends with the future it wraps.
    #[tokio::test]
    async fn a_database_failure_is_typed_only_inside_the_scope() {
        let legacy = (br#"{"code":500,"message":"database error"}"#.to_vec(), Some(500));
        assert_eq!(rendered().await, legacy);

        let (body, business_code) = with_typed_database_failures(rendered()).await;
        let text = String::from_utf8(body).expect("UTF-8");
        assert!(
            !text.contains("pool") && !text.contains("db.internal.example"),
            "{text}"
        );
        let body: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(
            body,
            json!({
                "code": 409,
                "message": "server_draining",
                "data": null,
                "error_code": "server_draining",
                "details": {"reason": "contention", "retry_after_ms": crate::flow::IN_FLIGHT_RETRY_AFTER_MS},
            })
        );
        assert_eq!(business_code, Some(409));

        assert_eq!(rendered().await, legacy, "the scope does not outlive its future");
    }

    /// Only the rendering changes: the error a retry loop inspects is still the driver error.
    #[tokio::test]
    async fn the_scope_does_not_change_the_error_value() {
        with_typed_database_failures(async {
            let error = ApiError::from(DbErr::Custom("boom".to_string()));
            assert!(error.is_database_failure());
            assert!(!error.is_deterministic_database_failure());
            assert!(matches!(error.into_typed(), ApiError::Database(_)));
        })
        .await;
    }

    /// On a typed surface an exception raised by a database function (class `P0`) is a refusal;
    /// every other `SQLSTATE`, and none at all, is reported as the shared classification has it.
    /// The shared classification itself, which retry loops use, still treats class `P0` as it
    /// did.
    #[test]
    fn a_raised_exception_is_a_refusal_in_the_response_only() {
        for raised in ["P0000", "P0001", "P0002", "P0003", "P0004"] {
            assert_eq!(
                response_class_of_sqlstate(Some(raised)),
                DbFailureClass::Deterministic,
                "{raised}"
            );
            assert_eq!(classify_sqlstate(raised), DbFailureClass::Transient, "{raised}");
            assert!(!is_known_transient_sqlstate(raised), "{raised}");
        }
        for code in [
            "40001", "40P01", "55P03", "57014", "08006", "53300", "23505", "22001", "42P01", "0A000", "XX000",
        ] {
            assert_eq!(
                response_class_of_sqlstate(Some(code)),
                classify_sqlstate(code),
                "{code}"
            );
        }
        assert_eq!(response_class_of_sqlstate(Some("40001")), DbFailureClass::Transient);
        assert_eq!(response_class_of_sqlstate(None), DbFailureClass::Transient);
    }

    /// A database failure reported by code that answers `Internal` keeps the driver error only
    /// inside the scope; outside it the error, and so the response, is the legacy internal error.
    #[tokio::test]
    async fn an_internal_database_failure_keeps_the_driver_error_only_inside_the_scope() {
        let failure =
            || ApiError::internal_database_failure(DbErr::Conn(RuntimeErr::Internal(DRIVER_TEXT.to_string())));
        let body_of = |error: ApiError| async move {
            axum::body::to_bytes(error.into_response().into_body(), 64 * 1024)
                .await
                .expect("the body is readable")
                .to_vec()
        };
        let legacy = br#"{"code":500,"message":"internal server error"}"#.to_vec();

        assert!(matches!(failure(), ApiError::Internal));
        assert_eq!(body_of(failure()).await, legacy);

        with_typed_database_failures(async {
            assert!(matches!(failure(), ApiError::Database(_)));
            let body: Value = serde_json::from_slice(&body_of(failure()).await).expect("JSON");
            assert_eq!(body.pointer("/error_code"), Some(&json!("server_draining")), "{body}");
            assert_eq!(body.pointer("/details/reason"), Some(&json!("contention")), "{body}");
        })
        .await;

        assert!(
            matches!(failure(), ApiError::Internal),
            "the scope does not outlive its future"
        );
        assert_eq!(body_of(failure()).await, legacy);
    }
}
