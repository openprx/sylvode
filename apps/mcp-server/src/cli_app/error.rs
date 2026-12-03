//! Typed outcome and exit codes for `sylvode`, per `error-mapping-v1.md`'s "CLI 退出码全集".
//!
//! `apps/api/src/error.rs`'s `ApiErrorKind` is the single source of truth for the stable
//! nine-way (plus `server_draining`'s three reasons) business taxonomy this module maps onto
//! process exit codes: [`CliError::from_structured`] reconstructs the server's own
//! `ApiErrorKind` from the wire `error_code`/`details` a
//! [`super::api_client::StructuredApiError`] carries, then calls that type's own
//! `cli_exit_code()`/`recoverable()` — it never invents a second, parallel mapping. An
//! endpoint that has not migrated to `ApiError::typed` yet (`error_code` absent) falls back
//! to the coarser numeric-envelope-code mapping this module used exclusively before
//! `ApiErrorKind` existed, so those endpoints keep behaving exactly as before.

use api::error::ApiErrorKind;
use serde_json::{Value, json};

use super::api_client::StructuredApiError;

/// `error-mapping-v1.md` "CLI 退出码全集".
pub mod exit {
    pub const OK: i32 = 0;
    pub const USAGE: i32 = 2;
    pub const UNAUTHENTICATED: i32 = 3;
    pub const FORBIDDEN: i32 = 4;
    pub const NOT_FOUND: i32 = 5;
    pub const CONFLICT: i32 = 6;
    pub const INVALID: i32 = 7;
    pub const LIMIT: i32 = 8;
    pub const TEMPORARY: i32 = 9;
    pub const MISMATCH: i32 = 10;
    /// A permanent server-side refusal (`server_rejected`), split off [`TEMPORARY`] on 2026-09-01
    /// because `9` is defined table-wide as *temporary* and a caller reading only `$?` would retry
    /// forever.
    ///
    /// `11` rather than `10`: the split first took `10`, which [`MISMATCH`] already held, so it
    /// moved the ambiguity onto a different number instead of removing it. Every code the frozen
    /// table allocates (`0`–`10`) is spoken for, so this is the first free one. It is now distinct
    /// from **both** neighbours it could be confused with, which is the whole point — a script
    /// reading only the status can tell "retry" (9), "the verify found a mismatch" (10) and "this
    /// will never work" (11) apart.
    pub const PERMANENT_REFUSAL: i32 = 11;
    /// A write the API held for workspace-admin approval (`HTTP 202 approval_required`): not
    /// applied yet and must not be mistaken for `0` (success) or blindly retried.
    pub const APPROVAL_REQUIRED: i32 = 12;
}

/// A typed `sylvode` failure: the stable `code`/`message`/`recoverable`/`details` the JSON
/// envelope carries, plus the process exit status it maps to.
#[derive(Debug, Clone)]
pub struct CliError {
    pub code: &'static str,
    pub message: String,
    pub recoverable: bool,
    pub details: Value,
    pub exit: i32,
}

impl CliError {
    /// A local argument/config/file error: nothing was sent to the API
    /// (`error-mapping-v1.md`: "2 | 本地参数/JSON/文件错误，未发请求").
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            code: "usage_error",
            message: message.into(),
            recoverable: false,
            details: json!({}),
            exit: exit::USAGE,
        }
    }

    /// No response from the API: connection refused, DNS failure, TLS failure, timeout, a
    /// connection dropped before the body arrived, or a reply that is not the API's
    /// `{code,message,data}` envelope (a proxy error page, a truncated body), which the API itself
    /// never sends.
    ///
    /// `error-mapping-v1.md` "CLI 本地错误码 `network_error`": a CLI-local code like
    /// `usage_error` that the server never produces, exit `9`, `recoverable: true` and
    /// `details.reason` `"unreachable"`, its only value. It is not `server_draining`: that code
    /// means the server answered and said it cannot serve right now, and here nothing answered.
    pub fn network(message: impl Into<String>) -> Self {
        Self {
            code: "network_error",
            message: message.into(),
            recoverable: true,
            details: json!({ "reason": "unreachable" }),
            exit: exit::TEMPORARY,
        }
    }

    /// Classifies a [`StructuredApiError`] (`client::SylvodeClient::get_structured`/
    /// `post_structured`/`put_structured`) into a [`CliError`].
    ///
    /// `error_code` present means the failure is a real `ApiError::Typed` response
    /// (`apps/api/src/error.rs`): its stable code is matched back onto the exact
    /// [`ApiErrorKind`] variant it came from and [`Self::from_kind`] consumes that variant's
    /// own `cli_exit_code()`/`recoverable()` — never a second hand-written mapping.
    /// `error_code` absent falls back to [`Self::from_legacy_numeric_code`] (untyped
    /// `ApiError::BadRequest`/`Conflict`/`Internal`/`Database`, or a transport-level failure
    /// with no envelope `code` at all).
    pub fn from_structured(error: StructuredApiError) -> Self {
        let StructuredApiError {
            code,
            message,
            error_code,
            details,
            local_input,
        } = error;

        let Some(error_code) = error_code.as_deref() else {
            return match code {
                Some(code) => Self::from_legacy_numeric_code(code, message),
                None if local_input => Self::usage(message),
                None => Self::network(message),
            };
        };

        match error_code {
            "unauthenticated" => Self::from_kind(ApiErrorKind::Unauthenticated, message, details),
            "forbidden" => Self::from_kind(ApiErrorKind::Forbidden, message, details),
            "feature_disabled" => Self::from_kind(ApiErrorKind::FeatureDisabled, message, details),
            "not_found" => Self::from_kind(ApiErrorKind::NotFound, message, details),
            "unsupported_protocol" => Self::from_kind(ApiErrorKind::UnsupportedProtocol, message, details),
            "stale_frontier" => Self::from_kind(ApiErrorKind::StaleFrontier, message, details),
            "invalid_update" => Self::from_kind(ApiErrorKind::InvalidUpdate, message, details),
            "policy_rejected" => Self::from_kind(ApiErrorKind::PolicyRejected, message, details),
            "limit_exceeded" => Self::from_kind(ApiErrorKind::LimitExceeded, message, details),
            "resync_required" => Self::from_kind(ApiErrorKind::ResyncRequired, message, details),
            "authorization_churn" => Self::from_kind(ApiErrorKind::AuthorizationChurn, message, details),
            // Without this arm a `server_rejected` response falls through to the numeric
            // fallback below, which has no `500` case and therefore reports it as
            // `Self::untyped_server_failure` -- code `server_draining`, `recoverable: true`. The exit
            // code would still be 9 by coincidence, and every other channel a caller reads would
            // be telling it to retry a write that can never succeed.
            "server_rejected" => Self::from_server_rejected(&message, details),
            "server_draining" => Self::from_server_draining(&message, details),
            "approval_required" => Self::from_approval_required(details),
            "checksum_mismatch" => Self::from_kind(ApiErrorKind::ChecksumMismatch, message, details),
            "unsupported_format" => Self::from_kind(ApiErrorKind::UnsupportedFormat, message, details),
            // `"unclassified"` (the API's own placeholder for a not-yet-migrated `Typed`
            // error) or any stable code this binary does not recognise (a newer server):
            // fall back to the numeric code when one is available rather than guess a
            // specific `ApiErrorKind` that was not actually named on the wire.
            _ => match code {
                Some(code) => Self::from_legacy_numeric_code(code, message),
                None => Self::network(message),
            },
        }
    }

    /// `server_draining`'s `reason` discriminator is `required` on the wire
    /// (`error-mapping-v1.md`: "`server_draining.details.reason` 在 REST、MCP、CLI 与 WS
    /// control/close metadata 中都是 required") and carries opposite recovery semantics per
    /// reason: `drain` means retrying against this instance will not help, `contention` means
    /// retry almost immediately. Both still exit `9` — "两种 reason 不拆退出码，JSON 保留
    /// discriminator" — but the *message* a human reading `--format table` sees, and the
    /// `details.reason`/`retry_after_ms` a `--format json` caller reads, must never collapse
    /// the two into one generic "temporary" report the way this CLI did before this change.
    ///
    /// A missing or unrecognised `reason` is a producer contract violation
    /// (`error-mapping-v1.md`: "缺失/未知 reason 是 producer contract violation，测试必须失
    /// 败；consumer 仍按 exit 9/临时错误安全退避，但不得猜测为维护或竞争、不得用 message 补
    /// 判"): this still exits `9` and stays `recoverable`, but it must not guess which of the
    /// two it is, so the message says exactly that instead of picking one.
    fn from_server_draining(message: &str, details: Option<Value>) -> Self {
        let details = details.unwrap_or_else(|| json!({}));
        let reason = details.get("reason").and_then(Value::as_str);
        let retry_after_ms = details.get("retry_after_ms").and_then(Value::as_u64);

        let annotated_message = match reason {
            Some("drain") => format!(
                "{message} (server_draining/drain: this instance is draining connections and will not accept a \
                 retry; reconnect to a different instance)"
            ),
            Some("apply_busy") => match (retry_after_ms, details.get("retry_mode").and_then(Value::as_str)) {
                (Some(ms), Some("resend")) => format!(
                    "{message} (server_draining/apply_busy: the server is busy applying other updates; resend the \
                     same update after {ms}ms)"
                ),
                (Some(ms), Some("rebase")) => format!(
                    "{message} (server_draining/apply_busy: the server is busy applying other updates; rebase onto \
                     the current frontier, then resend after {ms}ms)"
                ),
                (delay, mode) => format!(
                    "{message} (server_draining: producer contract violation -- apply_busy needs retry_after_ms and \
                     a retry_mode of 'resend' or 'rebase', got {} and {}; treating as a temporary failure without \
                     guessing)",
                    delay.map_or_else(|| "no delay".to_string(), |ms| format!("{ms}ms")),
                    mode.map_or_else(|| "no mode".to_string(), |value| format!("'{value}'"))
                ),
            },
            Some("contention") => retry_after_ms.map_or_else(
                || format!("{message} (server_draining/contention: transient contention, retry shortly)"),
                |ms| format!("{message} (server_draining/contention: transient contention, retry after {ms}ms)"),
            ),
            _ => format!(
                "{message} (server_draining: producer contract violation -- details.reason was {} instead of the \
                 required 'drain' or 'contention'; treating as a temporary failure without guessing which)",
                reason.map_or_else(|| "missing".to_string(), |value| format!("'{value}'"))
            ),
        };

        Self {
            // `stable_code()` is the same string for either `ServerDrainingReason` (the
            // discriminator lives in `details.reason`, not in a forked stable code) -- see
            // `ApiErrorKind::stable_code`'s own doc comment.
            code: "server_draining",
            message: annotated_message,
            recoverable: true,
            details,
            exit: exit::TEMPORARY,
        }
    }

    /// A `server_rejected` is permanent (exit 11, not recoverable). The isolated apply path adds
    /// three reasons, and each is named in the message with what it means and what will not help;
    /// any other reason keeps the server's message as written.
    fn from_server_rejected(message: &str, details: Option<Value>) -> Self {
        let explanation = match details
            .as_ref()
            .and_then(|details| details.get("reason"))
            .and_then(Value::as_str)
        {
            Some("window_divergence") => Some(
                "server_rejected/window_divergence: the update's window diverged from the server's copy of the \
                 document and was refused; read the current document and make the change again",
            ),
            Some("isolated_apply_failed") => Some(
                "server_rejected/isolated_apply_failed: applying the update in isolation failed and it was \
                 refused; the same update will fail again, so change it before sending it again",
            ),
            Some("isolated_setup_exhausted") => Some(
                "server_rejected/isolated_setup_exhausted: the server could not set up an isolated apply for the \
                 update and gave up; retrying the same update will not help, report it to the operator",
            ),
            _ => None,
        };
        let message = explanation.map_or_else(|| message.to_string(), |text| format!("{message} ({text})"));
        Self::from_kind(ApiErrorKind::ServerRejected, message, details)
    }

    /// Builds a [`CliError`] straight from an [`ApiErrorKind`] this binary already resolved,
    /// consuming that type's own `stable_code()`/`recoverable()`/`cli_exit_code()` rather than
    /// re-deriving them.
    fn from_kind(kind: ApiErrorKind, message: String, details: Option<Value>) -> Self {
        Self {
            code: kind.stable_code(),
            message,
            recoverable: kind.recoverable(),
            details: details.unwrap_or_else(|| json!({})),
            exit: i32::from(kind.cli_exit_code()),
        }
    }

    /// The mapping [`Self::from_structured`] used exclusively before the API grew a stable
    /// `error_code`: an untyped `ApiError::BadRequest`/`Unauthorized`/`Forbidden`/`NotFound`/
    /// `Conflict` speaks only in HTTP-status-shaped numeric envelope codes, so this reads the
    /// numeric code back and maps it onto the nearest exit code the table reserves, without
    /// inventing a stable `code` string the backend never actually decided between (`forbidden`
    /// vs `feature_disabled` are both HTTP 403 on this path, for instance).
    fn from_legacy_numeric_code(code: i64, message: String) -> Self {
        match code {
            401 => Self {
                code: "unauthenticated",
                message,
                recoverable: true,
                details: json!({}),
                exit: exit::UNAUTHENTICATED,
            },
            403 => Self {
                code: "forbidden",
                message,
                recoverable: false,
                details: json!({}),
                exit: exit::FORBIDDEN,
            },
            404 => Self {
                code: "not_found",
                message,
                recoverable: false,
                details: json!({}),
                exit: exit::NOT_FOUND,
            },
            409 => Self {
                code: "stale_frontier",
                message,
                recoverable: true,
                details: json!({}),
                exit: exit::CONFLICT,
            },
            400 => Self {
                code: "invalid_update",
                message,
                recoverable: false,
                details: json!({}),
                exit: exit::INVALID,
            },
            _ => Self::untyped_server_failure(message),
        }
    }

    /// The API answered with an envelope whose numeric code this binary has no mapping for and
    /// no stable `error_code` (an untyped `500` from an endpoint that has not migrated to
    /// `ApiError::typed`, or a newer server's code). The API did answer, so this is not
    /// `network_error`; the contract names no code for it, so it keeps the shape it has always
    /// had — exit 9, `recoverable: true`, code `server_draining` with empty `details` — rather than
    /// inventing a wire value. This is a known contract gap, reported for the contract owner.
    fn untyped_server_failure(message: String) -> Self {
        Self {
            code: "server_draining",
            message,
            recoverable: true,
            details: json!({}),
            exit: exit::TEMPORARY,
        }
    }

    /// A write held for workspace-admin approval (`HTTP 202 approval_required`): exits with
    /// [`exit::APPROVAL_REQUIRED`] so scripts never treat a held write as applied.
    pub fn approval_required(draft_id: Option<&str>, status: &str, raw: &Value) -> Self {
        let message = draft_id.map_or_else(
            || format!("NOT APPLIED YET: write held for approval (status {status}); a workspace admin must approve it"),
            |id| {
                format!(
                    "NOT APPLIED YET: write held for approval (draft {id}, status {status}); a workspace admin must \
                     approve it"
                )
            },
        );
        Self {
            code: "approval_required",
            message,
            recoverable: false,
            details: json!({
                "draft_id": draft_id,
                "status": status,
                "raw": raw,
            }),
            exit: exit::APPROVAL_REQUIRED,
        }
    }

    fn from_approval_required(details: Option<Value>) -> Self {
        let details = details.unwrap_or_else(|| json!({}));
        let draft_id = details.get("draft_id").and_then(Value::as_str);
        let status = details.get("status").and_then(Value::as_str).unwrap_or("pending");
        let raw = details.get("raw").unwrap_or(&details);
        Self::approval_required(draft_id, status, raw)
    }

    /// `collab verify` completed (a `200`/`code:0` `OperationReceipt`) but found an
    /// inconsistency (`error-mapping-v1.md`: "10 | verify/integrity 命令执行成功但发现不一致").
    /// Not an API error at all — the call succeeded — so this is built directly from the
    /// receipt, never from [`Self::from_structured`].
    pub fn integrity_mismatch(details: Value) -> Self {
        Self {
            code: "integrity_mismatch",
            message: "collab verify completed but found an inconsistency between the head, \
                       snapshot, tail, and projection"
                .to_string(),
            recoverable: false,
            details,
            exit: exit::MISMATCH,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CliError, exit};
    use crate::cli_app::api_client::StructuredApiError;
    use serde_json::json;

    fn typed(code: i64, error_code: &str, details: Option<serde_json::Value>) -> StructuredApiError {
        StructuredApiError {
            code: Some(code),
            message: "no".to_string(),
            error_code: Some(error_code.to_string()),
            details,
            local_input: false,
        }
    }

    #[test]
    fn from_structured_maps_every_stable_code_to_the_frozen_exit_table() {
        assert_eq!(
            CliError::from_structured(typed(401, "unauthenticated", None)).exit,
            exit::UNAUTHENTICATED
        );
        assert_eq!(
            CliError::from_structured(typed(403, "forbidden", None)).exit,
            exit::FORBIDDEN
        );
        assert_eq!(
            CliError::from_structured(typed(403, "feature_disabled", None)).exit,
            exit::FORBIDDEN
        );
        assert_eq!(
            CliError::from_structured(typed(404, "not_found", None)).exit,
            exit::NOT_FOUND
        );
        assert_eq!(
            CliError::from_structured(typed(409, "stale_frontier", None)).exit,
            exit::CONFLICT
        );
        assert_eq!(
            CliError::from_structured(typed(409, "resync_required", None)).exit,
            exit::CONFLICT
        );
        let authorization_churn =
            CliError::from_structured(typed(409, "authorization_churn", Some(json!({"retry_after_ms": 200}))));
        assert_eq!(authorization_churn.exit, exit::TEMPORARY);
        assert_eq!(authorization_churn.code, "authorization_churn");
        assert!(authorization_churn.recoverable);
        assert_eq!(
            authorization_churn
                .details
                .get("retry_after_ms")
                .and_then(serde_json::Value::as_u64),
            Some(200)
        );
        assert_eq!(
            CliError::from_structured(typed(400, "invalid_update", None)).exit,
            exit::INVALID
        );
        assert_eq!(
            CliError::from_structured(typed(400, "unsupported_protocol", None)).exit,
            exit::INVALID
        );
        assert_eq!(
            CliError::from_structured(typed(400, "checksum_mismatch", None)).exit,
            exit::INVALID
        );
        assert_eq!(
            CliError::from_structured(typed(500, "server_rejected", None)).exit,
            exit::PERMANENT_REFUSAL
        );
        assert_eq!(exit::PERMANENT_REFUSAL, 11);
        assert_eq!(
            CliError::from_structured(typed(400, "unsupported_format", None)).exit,
            exit::INVALID
        );
        assert_eq!(
            CliError::from_structured(typed(403, "policy_rejected", None)).exit,
            exit::FORBIDDEN
        );
        assert_eq!(
            CliError::from_structured(typed(400, "limit_exceeded", None)).exit,
            exit::LIMIT
        );
    }

    #[test]
    fn from_structured_falls_back_to_numeric_code_for_untyped_errors() {
        let untyped = StructuredApiError {
            code: Some(404),
            message: "issue not found".to_string(),
            error_code: None,
            details: None,
            local_input: false,
        };
        assert_eq!(CliError::from_structured(untyped).exit, exit::NOT_FOUND);
    }

    #[test]
    fn from_structured_falls_back_to_temporary_for_transport_failures() {
        let transport = StructuredApiError {
            code: None,
            message: "Request failed: connection refused".to_string(),
            error_code: None,
            details: None,
            local_input: false,
        };
        let error = CliError::from_structured(transport);
        assert_eq!(error.exit, exit::TEMPORARY);
        assert_eq!(error.code, "network_error");
        assert!(error.recoverable);
        assert_eq!(error.details, json!({ "reason": "unreachable" }));
    }

    /// A request stopped by a local problem was never sent: a usage error (exit 2), not a
    /// network failure.
    #[test]
    fn from_structured_reports_local_input_failures_as_usage_errors() {
        let local = StructuredApiError {
            code: None,
            message: "Failed to open package.zip: No such file or directory".to_string(),
            error_code: None,
            details: None,
            local_input: true,
        };
        let error = CliError::from_structured(local);
        assert_eq!(error.exit, exit::USAGE);
        assert_eq!(error.code, "usage_error");
        assert!(!error.recoverable);
    }

    #[test]
    fn server_draining_drain_and_contention_share_exit_9_but_never_the_same_message() {
        let drain = CliError::from_structured(typed(409, "server_draining", Some(json!({ "reason": "drain" }))));
        let contention = CliError::from_structured(typed(
            409,
            "server_draining",
            Some(json!({ "reason": "contention", "retry_after_ms": 250 })),
        ));

        assert_eq!(drain.exit, exit::TEMPORARY);
        assert_eq!(contention.exit, exit::TEMPORARY);
        assert_eq!(drain.code, "server_draining");
        assert_eq!(contention.code, "server_draining");

        // The two reasons must never be reported identically to a human: drain means
        // retrying is pointless, contention means retry almost immediately.
        assert_ne!(drain.message, contention.message);
        assert!(drain.message.contains("drain"));
        assert!(drain.message.contains("will not accept a retry"));
        assert!(contention.message.contains("contention"));
        assert!(contention.message.contains("retry after 250ms"));

        // `details.reason` is preserved verbatim -- a JSON consumer must branch on this, never
        // on the human message.
        assert_eq!(drain.details.get("reason").and_then(|v| v.as_str()), Some("drain"));
        assert_eq!(
            contention.details.get("reason").and_then(|v| v.as_str()),
            Some("contention")
        );
    }

    #[test]
    fn server_draining_with_missing_or_unknown_reason_stays_temporary_without_guessing() {
        let missing = CliError::from_structured(typed(409, "server_draining", None));
        assert_eq!(missing.exit, exit::TEMPORARY);
        assert!(missing.recoverable);
        assert!(missing.message.contains("producer contract violation"));
        assert!(!missing.message.contains("drain:"));
        assert!(!missing.message.contains("contention:"));

        let unknown = CliError::from_structured(typed(
            409,
            "server_draining",
            Some(json!({ "reason": "something_else" })),
        ));
        assert_eq!(unknown.exit, exit::TEMPORARY);
        assert!(unknown.message.contains("producer contract violation"));
    }

    /// `apply_busy` is the third `server_draining` reason: the server is busy applying other
    /// updates. It is recoverable and exits 9 like `contention`, and `retry_mode` says what to do:
    /// `resend` the same update after `retry_after_ms`, or `rebase` onto the current frontier first.
    #[test]
    fn server_draining_apply_busy_says_how_to_retry() {
        let resend = CliError::from_structured(typed(
            409,
            "server_draining",
            Some(json!({ "reason": "apply_busy", "retry_after_ms": 400, "retry_mode": "resend" })),
        ));
        let rebase = CliError::from_structured(typed(
            409,
            "server_draining",
            Some(json!({ "reason": "apply_busy", "retry_after_ms": 400, "retry_mode": "rebase" })),
        ));
        for error in [&resend, &rebase] {
            assert_eq!(error.code, "server_draining");
            assert_eq!(error.exit, exit::TEMPORARY);
            assert!(error.recoverable);
            assert!(
                error.message.contains("apply_busy") && error.message.contains("400ms"),
                "{}",
                error.message
            );
            assert_eq!(error.details.get("reason").and_then(|v| v.as_str()), Some("apply_busy"));
            assert_eq!(
                error.details.get("retry_after_ms").and_then(serde_json::Value::as_u64),
                Some(400)
            );
            assert!(
                !error.message.contains("producer contract violation"),
                "{}",
                error.message
            );
        }
        assert!(resend.message.contains("resend the same update"), "{}", resend.message);
        assert!(
            rebase.message.contains("rebase onto the current frontier"),
            "{}",
            rebase.message
        );
        assert_ne!(resend.message, rebase.message);
        assert_eq!(
            resend.details.get("retry_mode").and_then(|v| v.as_str()),
            Some("resend")
        );
        assert_eq!(
            rebase.details.get("retry_mode").and_then(|v| v.as_str()),
            Some("rebase")
        );
        // They are the same exit and not the drain or contention message.
        let contention = CliError::from_structured(typed(
            409,
            "server_draining",
            Some(json!({ "reason": "contention", "retry_after_ms": 400 })),
        ));
        assert_eq!(resend.exit, contention.exit);
        assert_ne!(resend.message, contention.message);

        // A missing or unknown `retry_mode`, or a missing delay, is a producer contract violation:
        // still temporary, never guessed.
        for details in [
            json!({ "reason": "apply_busy", "retry_after_ms": 400 }),
            json!({ "reason": "apply_busy", "retry_after_ms": 400, "retry_mode": "sometimes" }),
            json!({ "reason": "apply_busy", "retry_mode": "resend" }),
        ] {
            let error = CliError::from_structured(typed(409, "server_draining", Some(details.clone())));
            assert_eq!(error.exit, exit::TEMPORARY, "{details}");
            assert!(error.recoverable, "{details}");
            assert!(
                error.message.contains("producer contract violation"),
                "{details}: {}",
                error.message
            );
            assert!(!error.message.contains("resend the same update"), "{details}");
            assert!(!error.message.contains("rebase onto"), "{details}");
        }
    }

    #[test]
    fn unrecognised_stable_code_falls_back_to_numeric_mapping() {
        let future_code = typed(404, "some_future_stable_code", None);
        assert_eq!(CliError::from_structured(future_code).exit, exit::NOT_FOUND);
    }
}

#[cfg(test)]
mod server_rejected_tests {
    use super::{CliError, exit};
    use crate::cli_app::api_client::StructuredApiError;
    use serde_json::json;

    /// The whole point of the CLI mapping, in the one form a shell script can see.
    ///
    /// `error-mapping-v1.md` (2026-09-01) split `server_rejected` off exit `9` precisely because
    /// `9` means "temporary" table-wide: a `bash` caller doing `sylvode ... || retry` has no JSON
    /// to read, so sharing the number told it to retry a request that can never succeed. Both the
    /// `code`/`recoverable` fields *and* the status have to say permanent, and the status is the
    /// one a script actually reads.
    #[test]
    fn server_rejected_is_reported_as_permanent_and_not_as_a_temporary_service_failure() {
        let error = CliError::from_structured(StructuredApiError {
            code: Some(500),
            message: "server_rejected".to_string(),
            error_code: Some("server_rejected".to_string()),
            details: Some(json!({"reason": "deterministic_database_refusal"})),
            local_input: false,
        });

        assert_eq!(error.code, "server_rejected");
        assert!(
            !error.recoverable,
            "a permanent refusal must not be handed to a script as retryable"
        );
        assert_eq!(error.exit, exit::PERMANENT_REFUSAL);
        assert_eq!(
            error.details.get("reason").and_then(serde_json::Value::as_str),
            Some("deterministic_database_refusal")
        );

        // The separation a `$?`-only caller depends on, over all three meanings that are easy to
        // confuse. The first attempt at this split satisfied only the first of these two
        // assertions, because it moved `server_rejected` onto the number `MISMATCH` already held.
        let draining = CliError::from_structured(StructuredApiError {
            code: Some(409),
            message: "server_draining".to_string(),
            error_code: Some("server_draining".to_string()),
            details: Some(json!({"reason": "contention", "retry_after_ms": 200})),
            local_input: false,
        });
        assert_eq!(draining.exit, exit::TEMPORARY);
        assert_ne!(
            error.exit, draining.exit,
            "a script that only reads the exit status must be able to tell `retry` from `never`"
        );
        assert_ne!(
            error.exit,
            exit::MISMATCH,
            "and must be able to tell `never` from a verify command that ran fine and found a mismatch"
        );
        assert_ne!(draining.exit, exit::MISMATCH);
        // Stated as the three-way property rather than three separate numbers, so a future
        // reallocation that collapses any pair goes red here.
        let mut allocated = [exit::TEMPORARY, exit::MISMATCH, exit::PERMANENT_REFUSAL];
        allocated.sort_unstable();
        assert_eq!(
            allocated,
            [9, 10, 11],
            "temporary / verify-mismatch / permanent-refusal must be three distinct exit codes"
        );

        // The three reasons a `server_rejected` can now carry from the isolated apply path: each is
        // permanent (exit 11, not recoverable), says why, and says what will not help.
        for (reason, expected) in [
            ("window_divergence", "diverged from the server's copy"),
            ("isolated_apply_failed", "the same update will fail again"),
            ("isolated_setup_exhausted", "retrying the same update will not help"),
        ] {
            let refused = CliError::from_structured(StructuredApiError {
                code: Some(500),
                message: "the update was refused".to_string(),
                error_code: Some("server_rejected".to_string()),
                details: Some(json!({ "reason": reason })),
                local_input: false,
            });
            assert_eq!(refused.code, "server_rejected", "{reason}");
            assert_eq!(refused.exit, exit::PERMANENT_REFUSAL, "{reason}");
            assert!(!refused.recoverable, "{reason}");
            assert!(
                refused.message.starts_with("the update was refused"),
                "{reason}: {}",
                refused.message
            );
            assert!(refused.message.contains(reason), "{reason}: {}", refused.message);
            assert!(refused.message.contains(expected), "{reason}: {}", refused.message);
            assert_eq!(
                refused.details.get("reason").and_then(serde_json::Value::as_str),
                Some(reason)
            );
        }
        // Any other reason keeps the message as the server wrote it.
        let plain = CliError::from_structured(StructuredApiError {
            code: Some(500),
            message: "plain".to_string(),
            error_code: Some("server_rejected".to_string()),
            details: Some(json!({ "reason": "deterministic_database_refusal" })),
            local_input: false,
        });
        assert_eq!(plain.message, "plain");

        // The shape it used to fall into before the mapping arm existed: the untyped server
        // failure report, exit 9, recoverable.
        let unrecognised = CliError::from_structured(StructuredApiError {
            code: Some(500),
            message: "boom".to_string(),
            error_code: Some("some_future_code".to_string()),
            details: None,
            local_input: false,
        });
        assert_eq!(unrecognised.code, "server_draining");
        assert!(unrecognised.recoverable);
        assert_eq!(unrecognised.exit, exit::TEMPORARY);
    }
}
