use std::sync::Arc;

use tokio::sync::Barrier;
use uuid::Uuid;

use super::{LockedPhaseProbe, begin_locked_phase_measurement};

#[tokio::test]
async fn concurrent_locked_phase_probe_sessions_take_only_their_own_crossings() {
    let shared_document_id = Uuid::new_v4();
    let first_probe = LockedPhaseProbe::new(shared_document_id);
    let second_probe = LockedPhaseProbe::new(shared_document_id);
    let both_started = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));

    let first_scope = first_probe.clone();
    let first = tokio::spawn({
        let both_started = Arc::clone(&both_started);
        let release = Arc::clone(&release);
        async move {
            first_scope
                .scope(async move {
                    let measurement = begin_locked_phase_measurement(shared_document_id)
                        .expect("the first session is installed in this task");
                    both_started.wait().await;
                    release.wait().await;
                    drop(measurement);
                })
                .await;
        }
    });
    let second_scope = second_probe.clone();
    let second = tokio::spawn({
        let both_started = Arc::clone(&both_started);
        let release = Arc::clone(&release);
        async move {
            second_scope
                .scope(async move {
                    let first_measurement = begin_locked_phase_measurement(shared_document_id)
                        .expect("the second session is installed in this task");
                    let second_measurement = begin_locked_phase_measurement(shared_document_id)
                        .expect("one session may observe more than one crossing");
                    both_started.wait().await;
                    release.wait().await;
                    drop(first_measurement);
                    drop(second_measurement);
                })
                .await;
        }
    });

    first.await.expect("the first concurrent task completes");
    second.await.expect("the second concurrent task completes");

    assert_eq!(first_probe.take_samples().len(), 1);
    assert_eq!(second_probe.take_samples().len(), 2);
}
