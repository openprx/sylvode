use super::*;
use collab_core::SemanticSnapshot;
use collab_core::isolation::{IsolatedApplyError, WindowMode};
use collab_core::window_check::WindowReport;

fn report(blocks: u64) -> WindowReport {
    WindowReport {
        blocks,
        navigators: 0,
        chars: 0,
        depth_bound: 0,
        longest_bound: 0,
    }
}

/// A fresh document per call: the cooldown tracker is process-wide, and a test must not see
/// the disagreements of another.
fn ids() -> WindowIds {
    WindowIds {
        document_id: Uuid::new_v4(),
        update_id: Uuid::nil(),
        base_head_seq: 0,
    }
}

fn prepared(incremental: bool) -> WindowAttempt {
    WindowAttempt::Prepared(Box::new(WindowPrepared {
        candidate: LoroCollabEngine::new_empty(1),
        candidate_snapshot: Vec::new(),
        semantic: SemanticSnapshot::default(),
        window_cpu_us: None,
        incremental,
        setup_guard: None,
    }))
}

fn rejected_in(mode: WindowMode, error: IsolatedApplyError) -> WindowAttempt {
    WindowAttempt::Rejected(RefusedAttempt {
        error,
        observation: collab_core::isolation::WorkerObservation::default(),
        mode,
        cooling: false,
    })
}

fn rejected(error: IsolatedApplyError) -> WindowAttempt {
    rejected_in(WindowMode::Incremental, error)
}

/// A setup that timed out by wall clock having consumed `setup_cpu_us` of CPU.
fn setup_timed_out(mode: WindowMode, setup_cpu_us: Option<u64>) -> WindowAttempt {
    WindowAttempt::Rejected(RefusedAttempt {
        error: IsolatedApplyError::HostFailure(collab_core::isolation::HostFailure::new(
            collab_core::isolation::HostFailureKind::SetupTimeout,
            "test",
        )),
        observation: collab_core::isolation::WorkerObservation {
            setup_cpu_us,
            ..collab_core::isolation::WorkerObservation::default()
        },
        mode,
        cooling: false,
    })
}

fn diverged_with(from_report: bool) -> WindowAttempt {
    WindowAttempt::Diverged {
        divergence: collab_core::window_check::WindowDivergence {
            field: "blocks",
            reported: 1,
            projected: 0,
        },
        from_report,
        setup_guard: None,
    }
}

/// A contradicted incremental check.
fn diverged() -> WindowAttempt {
    diverged_with(true)
}

#[test]
fn no_report_means_the_full_computation_decided() {
    let projection = SemanticSnapshot::default();
    assert!(verify_window_report(None, &projection).is_ok());
}

#[test]
fn agreeing_report_is_accepted_and_a_diverging_one_is_named() {
    let projection = SemanticSnapshot::default();
    assert!(verify_window_report(Some(&report(0)), &projection).is_ok());
    let divergence = verify_window_report(Some(&report(1)), &projection).expect_err("the report disagrees");
    assert_eq!(
        (divergence.field, divergence.reported, divergence.projected),
        ("blocks", 1, 0)
    );
}

#[test]
fn an_agreeing_incremental_window_is_decided_by_one_attempt() {
    let mut modes = Vec::new();
    let decided = decide_window(ids(), WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(prepared(true))
    })
    .expect("decides");
    assert!(matches!(decided, WindowAttempt::Prepared(window) if window.incremental));
    assert_eq!(modes, [WindowMode::Incremental]);
}

/// A window whose setup guard fired is an ordinary outcome: it is counted and logged, and it
/// never counts toward the document's cooldown.
#[test]
fn a_window_decided_after_the_setup_guard_fired_is_counted_and_not_cooled() {
    let ids = ids();
    let before = WINDOW_SETUP_GUARDS.load(std::sync::atomic::Ordering::Relaxed);
    note_setup_guard(ids.document_id, collab_core::setup_guard::Fired::Cpu);
    assert!(WINDOW_SETUP_GUARDS.load(std::sync::atomic::Ordering::Relaxed) > before);
    for _ in 0..(COOLDOWN_THRESHOLD + 2) {
        note_setup_guard(ids.document_id, collab_core::setup_guard::Fired::Cpu);
    }
    assert!(
        !disagreements()
            .lock()
            .cooling(ids.document_id, std::time::Instant::now()),
        "a fired setup guard is not a disagreement"
    );
}

#[test]
fn a_refusal_of_the_worker_is_passed_on_without_a_second_attempt() {
    let mut attempts = 0;
    let decided = decide_window(ids(), WindowMode::Incremental, |_| {
        attempts += 1;
        Ok(rejected(IsolatedApplyError::CpuCeiling))
    })
    .expect("decides");
    assert!(matches!(
        decided,
        WindowAttempt::Rejected(RefusedAttempt {
            error: IsolatedApplyError::CpuCeiling,
            ..
        })
    ));
    assert_eq!(attempts, 1);
}

#[test]
fn a_divergence_is_counted_and_the_decision_is_made_again_by_the_full_window() {
    let before = WINDOW_CHECK_DIVERGENCES.load(std::sync::atomic::Ordering::Relaxed);
    let mut modes = Vec::new();
    let decided = decide_window(ids(), WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(if mode == WindowMode::Full {
            prepared(false)
        } else {
            diverged()
        })
    })
    .expect("the full window decides");
    assert!(matches!(decided, WindowAttempt::Prepared(window) if !window.incremental));
    assert_eq!(modes, [WindowMode::Incremental, WindowMode::Full]);
    assert!(WINDOW_CHECK_DIVERGENCES.load(std::sync::atomic::Ordering::Relaxed) > before);
}

#[test]
fn the_full_window_can_refuse_what_the_incremental_one_accepted() {
    let decided = decide_window(ids(), WindowMode::Incremental, |mode| {
        Ok(if mode == WindowMode::Full {
            rejected(IsolatedApplyError::Collab(CollabError::LimitExceeded {
                limit_kind: "tree_depth",
                limit: 32,
                observed: 33,
            }))
        } else {
            diverged()
        })
    })
    .expect("decides");
    assert!(matches!(
        decided,
        WindowAttempt::Rejected(RefusedAttempt {
            error: IsolatedApplyError::Collab(CollabError::LimitExceeded { observed: 33, .. }),
            ..
        })
    ));
}

/// The error of a refused divergence: a permanent `server_rejected{window_divergence}`, not the
/// internal error that the WebSocket reports as the retryable `contention`.
fn assert_window_divergence(refused: Result<WindowAttempt, ApiError>) {
    let Err(error) = refused else {
        panic!("a divergence that cannot be decided again is refused");
    };
    assert_eq!(error.kind(), ApiErrorKind::ServerRejected, "{error:?}");
    let ApiError::Typed { details, .. } = error else {
        panic!("server_rejected is a typed error");
    };
    assert_eq!(details, Some(serde_json::json!({"reason": "window_divergence"})));
}

/// Row 12 of the classification: the full-window retry after an incremental divergence is
/// contradicted as well.
#[test]
fn a_divergence_that_survives_the_full_window_is_server_rejected_window_divergence() {
    assert_window_divergence(decide_window(ids(), WindowMode::Incremental, |_| Ok(diverged())));
}

/// Row 11 of the classification: a full first attempt, and an attempt that carried no report,
/// ran the full computation already; a second one is not made and the write is refused.
#[test]
fn a_diverged_full_attempt_or_one_without_a_report_is_server_rejected_window_divergence() {
    assert_window_divergence(decide_window(ids(), WindowMode::Full, |_| Ok(diverged())));
    assert_window_divergence(decide_window(ids(), WindowMode::Incremental, |_| {
        Ok(diverged_with(false))
    }));
}

/// A refused attempt carries what the answer is classified from: the mode it ran in, whether the
/// document was cooling, and the observation of the worker.
#[test]
fn a_refused_attempt_keeps_its_mode_and_whether_the_document_was_cooling() {
    let mut modes = Vec::new();
    let decided = decide_window(ids(), WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(rejected_in(mode, IsolatedApplyError::WallCeiling))
    })
    .expect("decides");
    let WindowAttempt::Rejected(refused) = decided else {
        panic!("the refusal is passed on");
    };
    assert_eq!(refused.mode, WindowMode::Incremental);
    assert!(!refused.cooling);
    assert_eq!(modes, [WindowMode::Incremental]);

    // A cooling document's first attempt is the full window, and says so.
    let tracker = parking_lot::Mutex::new(DisagreementTracker::default());
    let ids = ids();
    let now = std::time::Instant::now();
    for _ in 0..COOLDOWN_THRESHOLD {
        tracker.lock().record(ids.document_id, now);
    }
    assert!(tracker.lock().cooling(ids.document_id, now));
    let decided = decide_window_with(&tracker, ids, WindowMode::Incremental, |mode| {
        Ok(rejected_in(mode, IsolatedApplyError::WallCeiling))
    })
    .expect("decides");
    let WindowAttempt::Rejected(refused) = decided else {
        panic!("the refusal is passed on");
    };
    assert_eq!(refused.mode, WindowMode::Full);
    assert!(refused.cooling);
}

#[test]
fn with_the_switch_off_the_first_attempt_is_already_the_full_window() {
    let mut modes = Vec::new();
    let decided = decide_window(ids(), WindowMode::Full, |mode| {
        modes.push(mode);
        Ok(prepared(false))
    })
    .expect("decides");
    assert!(matches!(decided, WindowAttempt::Prepared(_)));
    assert_eq!(modes, [WindowMode::Full]);
}

/// A document 33 levels deep: the projection of it is over `tree_depth`.
fn over_the_depth_limit() -> SemanticSnapshot {
    let mut engine = LoroCollabEngine::new_empty(7);
    for index in 0..34 {
        engine
            .apply_content_operation(&collab_core::Operation::CreateNode {
                id: collab_core::NodeId::from(format!("n{index}").as_str()),
                parent: (index > 0).then(|| collab_core::NodeId::from(format!("n{}", index - 1).as_str())),
                index: 0,
                kind: collab_core::NodeKind::NavigatorNode,
            })
            .expect("the node is created");
    }
    engine.semantic_snapshot().expect("the document projects")
}

#[test]
fn a_full_windows_document_that_the_hosts_projection_finds_over_a_limit_is_a_divergence() {
    let projection = over_the_depth_limit();
    let divergence = verify_window_report(None, &projection).expect_err("the host's projection is over the limit");
    assert_eq!(divergence.field, "tree_depth");
    assert!(divergence.projected > divergence.reported, "{divergence:?}");
}

/// The commit of round two: the retry is the full window, whose result has no report, and the
/// host compared nothing, so a document the host's projection finds over a limit was accepted.
/// With a stub worker that accepts and a host projection that contradicts it, both attempts
/// diverge and the write is refused, never decided as `Prepared`.
#[test]
fn a_retry_that_the_hosts_projection_contradicts_again_is_refused() {
    let mut modes = Vec::new();
    let refused = decide_window(ids(), WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(diverged())
    });
    assert_eq!(modes, [WindowMode::Incremental, WindowMode::Full]);
    assert_window_divergence(refused);
}

/// A-1, the backstop: a setup that timed out having consumed its CPU budget is not answered as
/// it is. The write is decided once more with the full window, the document goes on the full
/// window for the cooldown period, and the writes that follow take one attempt, the full one.
#[test]
fn a_setup_that_timed_out_with_its_cpu_budget_used_is_decided_by_the_full_window_and_cools_the_document() {
    let ids = ids();
    let mut modes = Vec::new();
    let decided = decide_window(ids, WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(match mode {
            WindowMode::Incremental => setup_timed_out(mode, Some(4_900_000)),
            WindowMode::Full => prepared(false),
        })
    })
    .expect("decides");
    assert!(matches!(decided, WindowAttempt::Prepared(window) if !window.incremental));
    assert_eq!(modes, [WindowMode::Incremental, WindowMode::Full]);
    assert!(
        disagreements()
            .lock()
            .cooling(ids.document_id, std::time::Instant::now()),
        "the document is on the full window"
    );
    // The next write takes the full window directly: one attempt, no setup.
    let mut modes = Vec::new();
    let decided = decide_window(ids, WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(prepared(false))
    })
    .expect("decides");
    assert!(matches!(decided, WindowAttempt::Prepared(_)));
    assert_eq!(modes, [WindowMode::Full]);
}

/// The full window's own refusal is the answer when the retry is refused too: the content
/// answer of a ceiling, not the defect of the setup.
#[test]
fn when_the_full_window_refuses_after_the_backstop_the_write_is_refused_with_its_content_answer() {
    let decided = decide_window(ids(), WindowMode::Incremental, |mode| {
        Ok(match mode {
            WindowMode::Incremental => setup_timed_out(mode, Some(4_900_000)),
            WindowMode::Full => rejected_in(mode, IsolatedApplyError::CpuCeiling),
        })
    })
    .expect("decides");
    let WindowAttempt::Rejected(refused) = decided else {
        panic!("the full window's refusal is the answer");
    };
    assert_eq!(refused.mode, WindowMode::Full);
    assert!(refused.cooling, "the document is cooling");
    let classified = refusal::classify(
        refused.error,
        &refused.observation,
        refused.mode,
        RebasePolicy::ClientRebases,
        2_500,
    );
    assert!(
        matches!(
            classified,
            refusal::Refusal::Content {
                limit_kind: "decode_apply_cpu_ms",
                ..
            }
        ),
        "{classified:?}"
    );
}

/// A setup that was starved is retried by the client as before: no second attempt here, no
/// cooldown. Neither is a setup that timed out in the full mode (it computed no facts, so the
/// load alone timed out).
#[test]
fn a_starved_setup_and_a_setup_timeout_of_the_full_window_get_no_backstop() {
    for (mode, cpu) in [
        (WindowMode::Incremental, Some(400_000)),
        (WindowMode::Incremental, Some(1_999_999)),
        (WindowMode::Full, Some(4_900_000)),
    ] {
        let ids = ids();
        let mut modes = Vec::new();
        let decided = decide_window(ids, mode, |asked| {
            modes.push(asked);
            Ok(setup_timed_out(asked, cpu))
        })
        .expect("decides");
        assert!(matches!(decided, WindowAttempt::Rejected(_)));
        assert_eq!(modes, [mode], "{mode:?} after {cpu:?} us");
        assert!(
            !disagreements()
                .lock()
                .cooling(ids.document_id, std::time::Instant::now())
        );
    }
    // The boundary: 80 % of the default budget is exhausted, one microsecond less is starved.
    let mut modes = Vec::new();
    let _ = decide_window(ids(), WindowMode::Incremental, |asked| {
        modes.push(asked);
        Ok(setup_timed_out(asked, Some(2_000_000)))
    });
    assert_eq!(modes, [WindowMode::Incremental, WindowMode::Full]);
    // An unknown CPU is never starvation.
    let mut modes = Vec::new();
    let _ = decide_window(ids(), WindowMode::Incremental, |asked| {
        modes.push(asked);
        Ok(setup_timed_out(asked, None))
    });
    assert_eq!(modes, [WindowMode::Incremental, WindowMode::Full]);
}

/// R9-11 and B-6: the host-side defects of an accepted window are `server_rejected` with a stable
/// reason each, never an internal error that the WebSocket answers as `contention`.
#[test]
fn the_host_side_defects_of_a_window_are_server_rejected_with_stable_reasons() {
    for (error, reason) in [
        (candidate_derivation_defect(), "candidate_derivation_failed"),
        (base_load_defect(), "document_base_unreadable"),
        (isolated_apply_defect(), "isolated_apply_failed"),
        (window_divergence_refusal(), "window_divergence"),
    ] {
        assert_eq!(error.kind(), ApiErrorKind::ServerRejected, "{reason}");
        assert!(!error.is_internal_failure(), "{reason}");
        let ApiError::Typed {
            details: Some(details), ..
        } = &error
        else {
            panic!("{reason}: a typed error with details, got {error:?}");
        };
        assert_eq!(details, &serde_json::json!({ "reason": reason }));
    }
}

/// An attempt in which the worker's setup guard fired, refused (the full window's CPU kill) or
/// accepted.
fn after_guard(fired: collab_core::setup_guard::Fired, accepted: bool) -> WindowAttempt {
    if accepted {
        let WindowAttempt::Prepared(mut prepared) = prepared(false) else {
            panic!("prepared() is Prepared");
        };
        prepared.setup_guard = Some(fired);
        return WindowAttempt::Prepared(prepared);
    }
    WindowAttempt::Rejected(RefusedAttempt {
        error: IsolatedApplyError::CpuCeiling,
        observation: collab_core::isolation::WorkerObservation {
            setup_guard: Some(fired),
            ..collab_core::isolation::WorkerObservation::default()
        },
        mode: WindowMode::Incremental,
        cooling: false,
    })
}

/// R9-2: a fired setup guard (any of the three) puts the document on the full window, so the
/// writes that follow skip the facts computation; the attempt itself is decided as before, with
/// no second attempt.
#[test]
fn a_fired_setup_guard_puts_the_document_on_the_full_window() {
    use collab_core::setup_guard::Fired;
    for fired in [Fired::Text, Fired::Cpu, Fired::Allocation] {
        for accepted in [false, true] {
            let ids = ids();
            let mut modes = Vec::new();
            let decided = decide_window(ids, WindowMode::Incremental, |mode| {
                modes.push(mode);
                Ok(after_guard(fired, accepted))
            })
            .expect("decides");
            assert_eq!(matches!(decided, WindowAttempt::Prepared(_)), accepted);
            assert_eq!(
                modes,
                [WindowMode::Incremental],
                "{fired:?}: the attempt is decided once"
            );
            assert!(
                disagreements()
                    .lock()
                    .cooling(ids.document_id, std::time::Instant::now()),
                "{fired:?}, accepted {accepted}: the document is on the full window"
            );
            let mut modes = Vec::new();
            let _ = decide_window(ids, WindowMode::Incremental, |mode| {
                modes.push(mode);
                Ok(prepared(false))
            })
            .expect("decides");
            assert_eq!(modes, [WindowMode::Full], "{fired:?}: the next write skips the setup");
        }
    }
    // An attempt whose worker fired no guard does not cool the document.
    let ids = ids();
    let _ = decide_window(ids, WindowMode::Incremental, |_| Ok(prepared(true))).expect("decides");
    assert!(
        !disagreements()
            .lock()
            .cooling(ids.document_id, std::time::Instant::now())
    );
}

/// The cooldown of a fired guard is the existing one on the tests' injectable clock: it ends
/// after the period, it is not a disagreement (a later run of divergences is counted from zero),
/// and entering it again while it lasts does not extend a log line's worth of state.
#[test]
fn the_cooldown_of_a_fired_guard_ends_normally_and_is_not_a_divergence() {
    let mut tracker = DisagreementTracker::default();
    let document = Uuid::new_v4();
    let start = 500_000;
    assert!(tracker.enter_full(document, at(start)), "entered");
    assert!(!tracker.enter_full(document, at(start + 1)), "already cooling");
    assert!(tracker.cooling(document, at(start + COOLDOWN_PERIOD.as_secs() - 1)));
    assert!(!tracker.cooling(document, at(start + 1 + COOLDOWN_PERIOD.as_secs())));
    // No disagreement was recorded: after the cooldown, `COOLDOWN_THRESHOLD - 1` divergences
    // do not put the document back on the full window.
    let later = start + 10 * COOLDOWN_PERIOD.as_secs();
    for step in 0..(COOLDOWN_THRESHOLD as u64 - 1) {
        assert!(!tracker.record(document, at(later + step)), "step {step}");
    }
    assert!(!tracker.cooling(document, at(later + 10)));
    // And a cooldown does not count disagreements toward the threshold either.
    let other = Uuid::new_v4();
    tracker.enter_full(other, at(later));
    assert!(
        tracker
            .by_document
            .get(&other)
            .is_some_and(|entry| entry.recent.is_empty()),
        "a guard is not a disagreement"
    );
}

/// The mutant "setup-timeout backstop skipped" is caught by the backstop tests.
#[test]
fn the_mutant_without_the_setup_timeout_backstop_is_caught() {
    assert!(caught_by(
        WindowMutant::SetupBackstopSkipped,
        a_setup_that_timed_out_with_its_cpu_budget_used_is_decided_by_the_full_window_and_cools_the_document
    ));
    assert!(caught_by(
        WindowMutant::SetupBackstopSkipped,
        when_the_full_window_refuses_after_the_backstop_the_write_is_refused_with_its_content_answer
    ));
    a_setup_that_timed_out_with_its_cpu_budget_used_is_decided_by_the_full_window_and_cools_the_document();
}

#[test]
fn a_full_window_first_attempt_that_is_contradicted_is_refused_without_a_retry() {
    let mut modes = Vec::new();
    let refused = decide_window(ids(), WindowMode::Full, |mode| {
        modes.push(mode);
        Ok(diverged())
    });
    assert_eq!(
        modes,
        [WindowMode::Full],
        "a second full window would decide nothing new"
    );
    assert!(refused.is_err());
}

#[test]
fn a_divergence_that_is_refused_is_counted_every_time() {
    let before = WINDOW_CHECK_DIVERGENCES.load(std::sync::atomic::Ordering::Relaxed);
    let _ = decide_window(ids(), WindowMode::Incremental, |_| Ok(diverged()));
    assert!(WINDOW_CHECK_DIVERGENCES.load(std::sync::atomic::Ordering::Relaxed) >= before + 2);
}

/// Runs `body` with `mutant` active on this thread, and reports whether `body` caught it (a
/// panic of an assertion).
fn caught_by(mutant: WindowMutant, body: impl FnOnce() + std::panic::UnwindSafe) -> bool {
    WINDOW_MUTANT.with(|active| active.set(Some(mutant)));
    let outcome = std::panic::catch_unwind(body);
    WINDOW_MUTANT.with(|active| active.set(None));
    outcome.is_err()
}

#[test]
fn the_mutants_of_the_hosts_decision_are_caught() {
    // Without the check of a full window's document, a document over a limit is not a
    // divergence.
    assert!(caught_by(WindowMutant::NoHostCheckWithoutReport, || {
        let projection = over_the_depth_limit();
        assert!(verify_window_report(None, &projection).is_err());
    }));
    // A divergence that survives the full window is refused, never accepted.
    assert!(caught_by(WindowMutant::AcceptsSecondDivergence, || {
        let refused = decide_window(ids(), WindowMode::Incremental, |_| Ok(diverged()));
        assert!(refused.is_err());
    }));
    // And with no mutant the same bodies pass.
    let projection = over_the_depth_limit();
    assert!(verify_window_report(None, &projection).is_err());
    assert!(decide_window(ids(), WindowMode::Incremental, |_| Ok(diverged())).is_err());
}

/// R4-3: an attempt that carried no report ran the full computation already, so a second
/// full computation would repeat it; it is refused after one attempt, in either mode.
#[test]
fn a_diverged_attempt_without_a_report_is_refused_without_a_second_attempt() {
    let mut modes = Vec::new();
    let refused = decide_window(ids(), WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(diverged_with(false))
    });
    assert!(refused.is_err());
    assert_eq!(modes, [WindowMode::Incremental]);
}

/// R3-3: a full computation that the host's projection contradicts does not count toward the
/// cooldown, however often it happens; a contradicted incremental check does.
#[test]
fn only_a_contradicted_incremental_check_counts_toward_the_cooldown() {
    let tracker = parking_lot::Mutex::new(DisagreementTracker::default());
    let id = ids();
    for _ in 0..(COOLDOWN_THRESHOLD * 3) {
        let refused = decide_window_with(&tracker, id, WindowMode::Incremental, |_| Ok(diverged_with(false)));
        assert!(refused.is_err());
    }
    assert!(!tracker.lock().cooling(id.document_id, std::time::Instant::now()));
    for _ in 0..COOLDOWN_THRESHOLD {
        let decided = decide_window_with(&tracker, id, WindowMode::Incremental, |mode| {
            Ok(if mode == WindowMode::Full {
                prepared(false)
            } else {
                diverged()
            })
        });
        assert!(decided.is_ok());
    }
    assert!(tracker.lock().cooling(id.document_id, std::time::Instant::now()));
    // While cooling, the first attempt is the full window, whose contradiction does not renew
    // the cooldown or count at all.
    let mut modes = Vec::new();
    let refused = decide_window_with(&tracker, id, WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(diverged_with(false))
    });
    assert!(refused.is_err());
    assert_eq!(modes, [WindowMode::Full]);
}

fn at(seconds: u64) -> std::time::Instant {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    *START + std::time::Duration::from_secs(seconds)
}

#[test]
fn a_document_that_keeps_disagreeing_goes_to_the_full_window_directly() {
    let tracker = parking_lot::Mutex::new(DisagreementTracker::default());
    let ids = ids();
    for _ in 0..COOLDOWN_THRESHOLD {
        let _ = decide_window_with(&tracker, ids, WindowMode::Incremental, |mode| {
            Ok(if mode == WindowMode::Full {
                prepared(false)
            } else {
                diverged()
            })
        });
    }
    assert!(tracker.lock().cooling(ids.document_id, std::time::Instant::now()));
    // Now one window is enough: the first attempt is already the full one.
    let mut modes = Vec::new();
    let decided = decide_window_with(&tracker, ids, WindowMode::Incremental, |mode| {
        modes.push(mode);
        Ok(prepared(false))
    })
    .expect("decides");
    assert!(matches!(decided, WindowAttempt::Prepared(_)));
    assert_eq!(modes, [WindowMode::Full]);
    // Another document is not affected.
    let other = super::WindowIds {
        document_id: Uuid::new_v4(),
        ..ids
    };
    let mut other_modes = Vec::new();
    let _ = decide_window_with(&tracker, other, WindowMode::Incremental, |mode| {
        other_modes.push(mode);
        Ok(prepared(true))
    });
    assert_eq!(other_modes, [WindowMode::Incremental]);
}

#[test]
fn the_cooldown_needs_the_threshold_within_the_window_and_ends() {
    let mut tracker = DisagreementTracker::default();
    let document = Uuid::new_v4();
    // Spread over more than the window: never reaches the threshold.
    let spread = COOLDOWN_WINDOW.as_secs() / 2 + 1;
    for step in 0..10 {
        assert!(!tracker.record(document, at(step * spread)), "step {step}");
    }
    assert!(!tracker.cooling(document, at(10 * spread)));
    // The threshold within the window: entered exactly once, ends after the period.
    let start = 100_000;
    let mut entered = 0;
    for step in 0..(COOLDOWN_THRESHOLD as u64 + 2) {
        entered += usize::from(tracker.record(document, at(start + step)));
    }
    assert_eq!(entered, 1, "logged once");
    assert!(tracker.cooling(document, at(start + 10)));
    assert!(!tracker.cooling(document, at(start + 10 + COOLDOWN_PERIOD.as_secs())));
}

#[test]
fn the_tracker_is_bounded() {
    let mut tracker = DisagreementTracker::default();
    for index in 0..(COOLDOWN_MAX_DOCUMENTS as u64 * 3) {
        tracker.record(Uuid::new_v4(), at(index % 100));
        assert!(tracker.by_document.len() <= COOLDOWN_MAX_DOCUMENTS);
    }
    assert_eq!(tracker.by_document.len(), COOLDOWN_MAX_DOCUMENTS);
    assert!(
        tracker
            .by_document
            .values()
            .all(|entry| entry.recent.len() <= COOLDOWN_THRESHOLD)
    );
}
