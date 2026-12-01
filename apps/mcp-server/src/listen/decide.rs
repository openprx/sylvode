//! Deciding many subscriptions at once, within a time budget and a bound on parallel API calls.

use super::uris::{Subscribable, Verdict};
use crate::server::McpServer;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// API checks in flight at once for one batch, so one request cannot flood the API.
const PARALLEL_CHECKS: usize = 8;
/// The time the acknowledgment of a listen request may spend on its subscriptions (the spec wants
/// the acknowledgment within 5 s).
pub const ACK_BUDGET: Duration = Duration::from_secs(4);
/// The time a re-check of the open subscriptions of one credential may take.
pub const RECHECK_BUDGET: Duration = Duration::from_secs(30);
/// API checks of re-checks in flight at once in the whole process, over every credential, so a
/// change that every hub reacts to at once cannot flood the API.
pub static RECHECK_PERMITS: Semaphore = Semaphore::const_new(32);

/// A ready future may win Tokio's timeout poll after expiry. Check the absolute clock as well.
pub(super) async fn until<T>(deadline: Instant, future: impl Future<Output = T>) -> Result<T, ()> {
    let value = tokio::time::timeout_at(deadline, future).await.map_err(|_| ())?;
    check_deadline(deadline)?;
    Ok(value)
}

pub(super) fn check_deadline(deadline: Instant) -> Result<(), ()> {
    if Instant::now() >= deadline { Err(()) } else { Ok(()) }
}

/// The verdict of each item, in order; `None` for one not decided in time. The checks that are
/// still running when the budget ends are abandoned.
pub async fn decide(
    server: &Arc<McpServer>,
    items: &[(Arc<str>, Subscribable)],
    deadline: Instant,
    process_wide: Option<&'static Semaphore>,
) -> Vec<Option<Verdict>> {
    let permits = Arc::new(Semaphore::new(PARALLEL_CHECKS));
    let mut checks = JoinSet::new();
    for (index, (uri, subscribable)) in items.iter().enumerate() {
        let server = Arc::clone(server);
        let permits = Arc::clone(&permits);
        let uri = Arc::clone(uri);
        let subscribable = subscribable.clone();
        checks.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return (index, Verdict::Unavailable);
            };
            let _process_permit = match process_wide {
                Some(pool) => match pool.acquire().await {
                    Ok(permit) => Some(permit),
                    Err(_) => return (index, Verdict::Unavailable),
                },
                None => None,
            };
            (index, server.subscription_verdict(&uri, &subscribable).await)
        });
    }
    let mut verdicts = vec![None; items.len()];
    while let Ok(Some(finished)) = until(deadline, checks.join_next()).await {
        if let Ok((index, verdict)) = finished
            && let Some(slot) = verdicts.get_mut(index)
        {
            *slot = Some(verdict);
        }
    }
    verdicts
}

/// One followed task, decided: its handle opened for the principal and its draft read.
pub struct DecidedTask {
    pub opened: crate::tasks_ext::handle::Opened,
    pub view: crate::tasks_ext::draft::DraftView,
}

/// Decides task handles as the credential of `server`: each must open for `principal`, be unexpired,
/// and name a draft the credential can read now. `None` for one that fails or is not decided in
/// time; the reason is never told apart.
pub async fn decide_tasks(
    server: &Arc<McpServer>,
    principal: &str,
    handles: &[Arc<str>],
    deadline: Instant,
) -> Vec<Option<DecidedTask>> {
    let permits = Arc::new(Semaphore::new(PARALLEL_CHECKS));
    let mut checks = JoinSet::new();
    for (index, handle) in handles.iter().enumerate() {
        let server = Arc::clone(server);
        let permits = Arc::clone(&permits);
        let handle = Arc::clone(handle);
        let principal = principal.to_string();
        checks.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return (index, None);
            };
            let opened = server
                .settings()
                .ring
                .as_ref()
                .and_then(|ring| crate::tasks_ext::handle::open(ring, &principal, &handle));
            let Some(opened) = opened else { return (index, None) };
            let view = server.draft_view(&opened.draft_id).await;
            (index, view.map(|view| DecidedTask { opened, view }))
        });
    }
    let mut decided: Vec<Option<DecidedTask>> = handles.iter().map(|_| None).collect();
    while let Ok(Some(finished)) = until(deadline, checks.join_next()).await {
        if let Ok((index, task)) = finished
            && let Some(slot) = decided.get_mut(index)
        {
            *slot = task;
        }
    }
    decided
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Poll, Waker};

    #[tokio::test(start_paused = true)]
    async fn delayed_poll_rejects_ready_setup_and_decisions_at_or_after_deadline() {
        for elapsed_secs in [3, 4, 6] {
            let start = Instant::now();
            let deadline = start + ACK_BUDGET;
            let (release, ready) = tokio::sync::oneshot::channel();
            let checked = until(deadline, ready);
            tokio::pin!(checked);

            // Setup/decision collection is first polled while pending, then becomes ready while
            // its waiter is not polled. Advance only Tokio's injected clock: no sleep or network.
            assert!(matches!(
                checked.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));
            tokio::time::advance(Duration::from_secs(3)).await;
            release.send(()).expect("the pending setup still owns its receiver");
            tokio::time::advance(Duration::from_secs(elapsed_secs - 3)).await;

            let result = checked.await;
            if elapsed_secs < ACK_BUDGET.as_secs() {
                assert!(matches!(result, Ok(Ok(()))));
            } else {
                assert!(result.is_err(), "a ready result at {elapsed_secs}s is too late");
            }
        }
    }
}
