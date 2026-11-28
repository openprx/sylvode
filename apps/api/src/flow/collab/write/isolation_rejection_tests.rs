use collab_core::CollabError;
use uuid::Uuid;

use super::{
    AcceptOutcome, RebasePolicy, RefusedAttempt, WindowIds, isolated_apply_rejection, reject_from_collab_error,
};
use crate::error::{ApiError, ApiErrorKind};
use crate::flow::collab::frame::{RejectedCode, SERVER_REJECTED_REASON_UNSUPPORTED_PLATFORM, WriteState};

/// `limits-v1.md`'s `limit_exceeded` details rule (`details={limit_kind,limit,observed?,
/// retry_after_ms?}`) applied to the three "Isolated decode/apply" ceilings.
///
/// What this pins is the *wire shape* of the rejection `hydrate_and_apply` builds for each
/// `collab_core::isolation::IsolatedApplyError` resource outcome — that all three name a
/// `limit_kind` from the frozen table and carry a numeric `limit` equal to the constant
/// `collab_core::isolation` actually enforces, rather than an empty `details` a REST/MCP/CLI
/// caller could not branch on. It is deliberately *not* a claim that the ceilings fire:
/// that is proven against the real worker process (SIGPROF kill, wall watchdog, counting
/// allocator) by `collab-core`'s own
/// `decode_apply_cpu_ms_ceiling_accepts_just_under_and_kills_with_cpu_ceiling_just_over_the_boundary`
/// and its two siblings in `crates/collab-core/src/isolation/host.rs`.
#[test]
fn every_isolated_apply_resource_ceiling_rejects_with_its_frozen_limit_kind_and_a_numeric_limit() {
    let cases = [
        ("decode_apply_cpu_ms", collab_core::isolation::DECODE_APPLY_CPU_MS_MAX),
        ("decode_apply_wall_ms", collab_core::isolation::DECODE_APPLY_WALL_MS_MAX),
        (
            "isolated_apply_memory_bytes",
            collab_core::isolation::ISOLATED_APPLY_MEMORY_BYTES_MAX,
        ),
    ];
    for (limit_kind, limit) in cases {
        let update_id = Uuid::new_v4();
        let outcome = reject_from_collab_error(
            Some(update_id),
            &CollabError::LimitExceeded {
                limit_kind,
                limit,
                observed: limit + 1,
            },
        );
        let AcceptOutcome::Rejected(rejected) = outcome else {
            panic!("{limit_kind} must reject, not accept");
        };
        assert_eq!(rejected.code, RejectedCode::LimitExceeded);
        assert_eq!(rejected.update_id, Some(update_id));
        let details = rejected
            .details
            .unwrap_or_else(|| panic!("{limit_kind} must carry limit_exceeded details"));
        assert_eq!(details["limit_kind"], limit_kind);
        assert_eq!(
            details["limit"], limit,
            "{limit_kind}'s `limit` must be the constant collab_core::isolation enforces"
        );
        assert_eq!(details["observed"], limit + 1);
    }
}

/// A client update that creates a reserved root container of the wrong type is an
/// `invalid_update` with the reason a caller can branch on, and nothing was applied.
#[test]
fn a_shadow_root_update_rejects_as_invalid_update_with_its_reason() {
    for reason in [
        collab_core::reserved_roots::SHADOW_ROOT_REASON,
        collab_core::reserved_roots::SCAN_INCOMPLETE_REASON,
        collab_core::window_check::ID_REWRITE_REASON,
        collab_core::tree_refs::TREE_PARENT_MISSING_REASON,
        collab_core::tree_refs::TREE_PARENT_CYCLE_REASON,
    ] {
        let update_id = Uuid::new_v4();
        let outcome =
            reject_from_collab_error(Some(update_id), &CollabError::OperationFailed { reason: reason.into() });
        let AcceptOutcome::Rejected(rejected) = outcome else {
            panic!("{reason} must reject");
        };
        assert_eq!(rejected.code, RejectedCode::InvalidUpdate);
        assert!(!rejected.recoverable);
        assert_eq!(rejected.write_state, WriteState::NotApplied);
        assert_eq!(rejected.details, Some(serde_json::json!({ "reason": reason })));
    }
    // Any other engine refusal keeps its bare rejection.
    let other = reject_from_collab_error(
        None,
        &CollabError::OperationFailed {
            reason: "editor_model_floor_downgrade".into(),
        },
    );
    let AcceptOutcome::Rejected(rejected) = other else {
        panic!("must reject");
    };
    assert_eq!(rejected.details, None);
}

/// `UnsupportedPlatform` (a non-Linux build, `ADR-0014`'s platform matrix) is constructed
/// directly here, so this runs on Linux: what is pinned is the mapping, not the platform.
/// `error-mapping-v1.md`'s `server_rejected` row: recoverable=false, `write_state` required
/// (`not_applied`: nothing was decoded), details carry only the safe classification -- and the
/// REST/MCP/CLI mapping carries that reason through unchanged as `server_rejected`.
#[test]
fn unsupported_platform_rejects_as_permanent_server_rejected_with_not_applied_and_its_reason() {
    let update_id = Uuid::new_v4();
    let outcome = isolated_apply_rejection(
        WindowIds {
            document_id: Uuid::new_v4(),
            update_id,
            base_head_seq: 1,
        },
        RefusedAttempt {
            error: collab_core::isolation::IsolatedApplyError::UnsupportedPlatform { os: "windows" },
            observation: collab_core::isolation::WorkerObservation::default(),
            mode: collab_core::isolation::WindowMode::Incremental,
            cooling: false,
        },
        RebasePolicy::None,
    );
    let AcceptOutcome::Rejected(rejected) = outcome else {
        panic!("an unsupported platform must reject, not accept");
    };
    assert_eq!(rejected.code, RejectedCode::ServerRejected);
    assert!(!rejected.recoverable, "server_rejected must never be retryable");
    assert_eq!(rejected.write_state, WriteState::NotApplied);
    assert_eq!(rejected.update_id, Some(update_id));
    let details = rejected.details.clone().expect("server_rejected carries details");
    let object = details.as_object().expect("details is an object");
    assert_eq!(object.keys().collect::<Vec<_>>(), vec!["reason"]);
    assert_eq!(object["reason"], "isolated_apply_unsupported_platform");
    assert_eq!(object["reason"], SERVER_REJECTED_REASON_UNSUPPORTED_PLATFORM);

    let mapped = crate::flow::command::map_write_rejection(&rejected);
    assert_eq!(mapped.kind(), ApiErrorKind::ServerRejected);
    let ApiError::Typed { details, .. } = mapped else {
        panic!("server_rejected must stay typed over REST");
    };
    assert_eq!(
        details.expect("REST carries the reason")["reason"],
        SERVER_REJECTED_REASON_UNSUPPORTED_PLATFORM
    );
}
