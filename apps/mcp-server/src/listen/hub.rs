//! The listen hubs: one per caller credential, fed by the API's change-hint stream.
//!
//! A hub exists only while at least one listen stream of its credential is open, and only after
//! the API accepted the credential by opening its hint stream. It owns the credential (inside the
//! client), the upstream stream and the set of downstream streams. Two credentials never share a
//! hub: the map is keyed by the SHA-256 of the bearer token and every hub holds exactly one client.
//!
//! Nothing here ever waits for a downstream consumer. A hint sets a flag on each stream and wakes
//! it; a stream that does not read costs a few flags and one entry per URI it subscribed to (at
//! most one pending notification per URI), and the upstream read goes on.
//!
//! A stream may also hold resource subscriptions. Each acknowledged URI has a key (`SubKey`: a
//! task, a work item or the bot's inbox) and a hint sets the pending flag of the URIs with that key.
//! A hint that carries no valid id marks every URI of its kind (anything may have changed). When the
//! API reports a change of project access or of the tool surface, every acknowledged URI of the hub is
//! decided again as the caller, and a stream that holds one the caller may no longer read is ended
//! with its final result; the client listens again and gets the smaller acknowledgment.

use super::decide::{RECHECK_BUDGET, RECHECK_PERMITS, decide, until};
use super::limiter::{Attempt, Client, RefusalLimiter};
use super::uris::{KeyKind, SubKey, Subscribable, Verdict, parse_subscribable};
use super::{CallerKey, OpenError};
use crate::client::{FIRST_OPEN_TIMEOUT, HintEvent, HintOpenError, HintStream, RECONNECT_OPEN_TIMEOUT, SylvodeClient};
use crate::server::McpServer;
use crate::tasks_ext::draft::{self, DraftView};
use crate::tasks_ext::handle::Opened;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

/// How long a refused credential keeps being refused without asking the API again.
pub const REFUSAL_CACHE: Duration = Duration::from_secs(10);
/// Most credentials the refusal cache remembers at once. A full cache stops remembering; it never
/// grows, so made-up tokens cannot make it a memory leak.
const REFUSAL_CACHE_CAPACITY: usize = 10_000;
const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Why the API refused a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The credential is not valid (any more): revoked, expired, deactivated, unknown.
    Unauthorized,
    /// The credential is valid but has no push: not a bot token, or a bot that may not read.
    NotABot,
}

/// What opening a stream on a hub came to.
pub(super) enum Access {
    /// The stream is registered on a hub and receives pushes.
    Push(Registration),
    /// The credential gets no push (D5).
    NoPush,
}

/// Why no hub could be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AcquireError {
    Unauthorized,
    Unavailable,
    /// The API holds too many streams for this credential or process (`429`); retry later.
    Busy,
    /// The client address has had too many credentials refused lately.
    Throttled,
}

/// What a stream finds when it looks at its shared state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Take {
    /// The hub ended the stream (revoked); the final result is next.
    Ended,
    /// A tool list change is pending; one notification is next.
    Tools,
    /// A subscribed resource changed; one notification with this URI is next.
    Uri(Arc<str>),
    /// The resource list may have changed; one notification is next.
    ListChanged,
    /// A task changed: the `DetailedTask` to push (the handle as the client wrote it inside).
    Task(Box<Value>),
    Nothing,
}

/// One task a stream follows (`taskIds`), and what it was last told about it.
pub(super) struct TaskSub {
    draft_id: uuid::Uuid,
    handle: Arc<str>,
    opened: Opened,
    /// `(status, lastUpdatedAt)` of the last state pushed.
    last: Option<(String, String)>,
    /// The state to push next, at most one: a newer one replaces it.
    latest: Option<Value>,
    queued: bool,
    done: bool,
}

impl TaskSub {
    /// A subscription whose first push is `initial`, the state read while the stream opened.
    pub(super) const fn new(handle: Arc<str>, opened: Opened, initial: Value) -> Self {
        Self {
            draft_id: opened.draft_id,
            handle,
            opened,
            last: None,
            latest: Some(initial),
            queued: false,
            done: false,
        }
    }
}

/// The task states after which a task is not followed any more.
fn is_terminal(status: &str) -> bool {
    matches!(status, "completed" | "cancelled" | "failed")
}

/// The state one downstream stream shares with its hub: one flag per kind of notification and the
/// end marker. Setting a flag never blocks and its size does not depend on the number of hints.
pub(super) struct StreamShared {
    state: Mutex<SharedState>,
    wake: Notify,
}

impl Default for StreamShared {
    fn default() -> Self {
        Self {
            state: Mutex::new(SharedState {
                setup: Some(SetupHints::default()),
                ..SharedState::default()
            }),
            wake: Notify::new(),
        }
    }
}

/// Hints received while the URI-to-object mapping is still being authorized.
#[derive(Default)]
struct SetupHints {
    events: Vec<SetupEvent>,
    keys: usize,
}

#[derive(PartialEq, Eq)]
enum SetupEvent {
    Key(SubKey),
    Kind(KeyKind),
    All,
}

impl SetupHints {
    fn record(&mut self, event: SetupEvent) {
        if self.events.contains(&event) {
            return;
        }
        if matches!(event, SetupEvent::Key(_)) {
            if self.keys >= super::MAX_URIS_PER_REQUEST {
                // Setup precedes the ack. Keep the first bounded set of hints without
                // changing the authorization or quota decision for any requested URI.
                return;
            }
            self.keys = self.keys.saturating_add(1);
        }
        self.events.push(event);
    }
}

// One flag per kind of notification and the end marker: a state machine would only rename them.
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
struct SharedState {
    setup: Option<SetupHints>,
    /// Whether the stream asked for, and was granted, tool list changes.
    wants_tools: bool,
    tools_pending: bool,
    ended: bool,
    /// The acknowledged URIs, as the client wrote them.
    uris: Vec<Arc<str>>,
    /// Indexes into `uris` by the key a hint is matched on.
    by_key: HashMap<SubKey, Vec<usize>>,
    /// Each dirty URI appears once, in the order its first pending hint arrived.
    pending: VecDeque<usize>,
    /// URI delivery waits until a check covers the latest access-change generation.
    access_generation: u64,
    authorized_generation: u64,
    /// Only these URIs still need a verdict for the current generation.
    unchecked: Vec<Arc<str>>,
    /// Whether the stream asked for, and was granted, resource list changes.
    wants_list: bool,
    list_pending: bool,
    /// The tasks the stream follows, and the ones with a state waiting to be pushed.
    tasks: Vec<TaskSub>,
    task_queue: VecDeque<usize>,
}

impl SharedState {
    fn mark_pending(&mut self, indexes: impl IntoIterator<Item = usize>) {
        for index in indexes {
            if !self.pending.contains(&index) {
                self.pending.push_back(index);
            }
        }
    }
}

impl StreamShared {
    /// Declares what the stream receives: tool list changes, and the acknowledged URIs with their
    /// keys (in acknowledgment order).
    fn configure(
        &self,
        wants_tools: bool,
        subscriptions: &mut Vec<(Arc<str>, SubKey)>,
        reserve: impl FnOnce(usize) -> usize,
    ) {
        let mut state = self.state.lock();
        let setup = state.setup.take().unwrap_or_default();
        if state.ended || state.access_generation != state.authorized_generation {
            subscriptions.clear();
        } else {
            subscriptions.truncate(reserve(subscriptions.len()));
        }
        state.wants_tools = wants_tools;
        state.uris = subscriptions.iter().map(|(uri, _)| Arc::clone(uri)).collect();
        state.by_key.clear();
        for (index, (_, key)) in subscriptions.iter().enumerate() {
            state.by_key.entry(*key).or_default().push(index);
        }
        for event in setup.events {
            state.mark_pending(subscriptions.iter().enumerate().filter_map(|(i, (_, key))| {
                let matches = match event {
                    SetupEvent::Key(wanted) => *key == wanted,
                    SetupEvent::Kind(kind) => key.kind() == Some(kind),
                    SetupEvent::All => true,
                };
                matches.then_some(i)
            }));
        }
        state.tools_pending &= wants_tools;
        let pending = state.tools_pending || !state.pending.is_empty();
        drop(state);
        if pending {
            self.wake.notify_one();
        }
    }

    /// Declares the resource-list flag and the followed tasks of the stream. The first state of each
    /// task is pushed right after the acknowledgment.
    fn configure_push(&self, wants_list: bool, tasks: Vec<TaskSub>) {
        let mut state = self.state.lock();
        state.wants_list = wants_list;
        state.tasks = tasks;
        let mut queue = VecDeque::new();
        for (index, task) in state.tasks.iter_mut().enumerate() {
            if task.latest.is_some() {
                task.queued = true;
                queue.push_back(index);
            }
        }
        state.task_queue = queue;
        let pending = !state.task_queue.is_empty();
        drop(state);
        if pending {
            self.wake.notify_one();
        }
    }

    /// The resource list may have changed.
    fn mark_list(&self) {
        let mut state = self.state.lock();
        if !state.wants_list || state.ended {
            return;
        }
        state.list_pending = true;
        drop(state);
        self.wake.notify_one();
    }

    fn wants_list(&self) -> bool {
        self.state.lock().wants_list
    }

    /// The followed drafts that are still open.
    fn followed_drafts(&self) -> Vec<uuid::Uuid> {
        self.state
            .lock()
            .tasks
            .iter()
            .filter(|task| !task.done)
            .map(|task| task.draft_id)
            .collect()
    }

    /// A draft was read again: queue a push for each followed task whose state differs from the
    /// last one pushed. At most one push waits per task, and it is always the latest state.
    fn apply_draft(&self, view: &DraftView) {
        let mut state = self.state.lock();
        if state.ended {
            return;
        }
        let mut queue = Vec::new();
        for (index, task) in state.tasks.iter_mut().enumerate() {
            if task.done || task.draft_id != view.id {
                continue;
            }
            let detailed = draft::detailed(&task.handle, &task.opened, view);
            let key = (
                detailed
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                detailed
                    .get("lastUpdatedAt")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            );
            let waiting_is_same = task.latest.as_ref().is_some_and(|waiting| {
                waiting.get("status") == detailed.get("status")
                    && waiting.get("lastUpdatedAt") == detailed.get("lastUpdatedAt")
            });
            if task.last.as_ref() == Some(&key) || waiting_is_same {
                continue;
            }
            task.latest = Some(detailed);
            if !task.queued {
                task.queued = true;
                queue.push(index);
            }
        }
        let any = !queue.is_empty();
        state.task_queue.extend(queue);
        drop(state);
        if any {
            self.wake.notify_one();
        }
    }

    /// Marks the URIs with `key`.
    fn mark_key(&self, key: &SubKey) {
        let mut state = self.state.lock();
        if let Some(setup) = &mut state.setup {
            setup.record(SetupEvent::Key(*key));
            return;
        }
        let marked = state.by_key.get(key).cloned().unwrap_or_default();
        if marked.is_empty() {
            return;
        }
        state.mark_pending(marked);
        drop(state);
        self.wake.notify_one();
    }

    /// Marks every URI whose key is of `kind`.
    fn mark_kind(&self, kind: KeyKind) {
        let mut state = self.state.lock();
        if let Some(setup) = &mut state.setup {
            setup.record(SetupEvent::Kind(kind));
            return;
        }
        let marked: Vec<usize> = state
            .by_key
            .iter()
            .filter(|(key, _)| key.kind() == Some(kind))
            .flat_map(|(_, indexes)| indexes.iter().copied())
            .collect();
        if marked.is_empty() {
            return;
        }
        state.mark_pending(marked);
        drop(state);
        self.wake.notify_one();
    }

    fn invalidate_access(&self, reason: RecheckReason) {
        let mut state = self.state.lock();
        if state.ended {
            return;
        }
        if matches!(reason, RecheckReason::Reconnect) {
            let all = 0..state.uris.len();
            state.mark_pending(all);
            if let Some(setup) = &mut state.setup {
                setup.record(SetupEvent::All);
            }
        }
        state.tools_pending |= state.setup.is_some() || state.wants_tools;
        // A tool-only registration can receive the hint even during setup.
        if state.setup.is_some() || !state.uris.is_empty() {
            state.access_generation = state.access_generation.wrapping_add(1);
            let SharedState { unchecked, uris, .. } = &mut *state;
            unchecked.clone_from(uris);
        }
        drop(state);
        self.wake.notify_one();
    }

    fn recheck_snapshot(&self) -> Option<(u64, Vec<Arc<str>>)> {
        let state = self.state.lock();
        (!state.ended && !state.unchecked.is_empty()).then(|| (state.access_generation, state.unchecked.clone()))
    }

    fn finish_recheck(&self, generation: u64, verdicts: &HashMap<Arc<str>, Verdict>) -> RecheckResult {
        let mut state = self.state.lock();
        if state.ended {
            return RecheckResult::Finished;
        }
        let denied = state
            .unchecked
            .iter()
            .any(|uri| verdicts.get(uri) == Some(&Verdict::Denied));
        let result = if denied {
            state.ended = true;
            RecheckResult::Denied
        } else {
            if state.access_generation != generation {
                return RecheckResult::Finished;
            }
            state
                .unchecked
                .retain(|uri| !matches!(verdicts.get(uri), Some(Verdict::Granted(_))));
            if !state.unchecked.is_empty() {
                return RecheckResult::Retry;
            }
            state.authorized_generation = generation;
            RecheckResult::Finished
        };
        drop(state);
        self.wake.notify_one();
        result
    }

    fn end(&self) {
        {
            let mut state = self.state.lock();
            state.ended = true;
            state.tools_pending = false;
        }
        self.wake.notify_one();
    }

    /// The next thing the stream must do; clears the flag it reports.
    pub(super) fn take(&self) -> Take {
        let mut state = self.state.lock();
        if std::mem::take(&mut state.tools_pending) {
            Take::Tools
        } else if std::mem::take(&mut state.list_pending) {
            Take::ListChanged
        } else if state.ended {
            Take::Ended
        } else if state.access_generation != state.authorized_generation {
            // Delivery of everything but the end is suspended while access is being decided again.
            Take::Nothing
        } else if let Some(task) = next_task(&mut state) {
            Take::Task(Box::new(task))
        } else if let Some(index) = state.pending.pop_front() {
            state
                .uris
                .get(index)
                .map_or(Take::Nothing, |uri| Take::Uri(Arc::clone(uri)))
        } else {
            Take::Nothing
        }
    }

    pub(super) async fn changed(&self) {
        self.wake.notified().await;
    }
}

/// The next task state to push, and the bookkeeping that goes with pushing it: the state becomes
/// the last one pushed, and a task that reached a final state is not followed any more.
fn next_task(state: &mut SharedState) -> Option<Value> {
    while let Some(index) = state.task_queue.pop_front() {
        let Some(task) = state.tasks.get_mut(index) else {
            continue;
        };
        task.queued = false;
        let Some(latest) = task.latest.take() else { continue };
        let status = latest
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let updated = latest
            .get("lastUpdatedAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        task.done = is_terminal(&status);
        task.last = Some((status, updated));
        return Some(latest);
    }
    None
}

struct HubInner {
    streams: HashMap<u64, Arc<StreamShared>>,
    next_id: u64,
    ended: bool,
}

#[derive(Clone, Copy)]
enum RecheckReason {
    PolicyChange,
    Reconnect,
}

enum RecheckResult {
    Finished,
    Denied,
    Retry,
}

/// Whether a re-check of the subscriptions is running, and whether another was asked for meanwhile.
#[derive(Default)]
struct Recheck {
    running: bool,
    again: bool,
}

#[derive(Clone)]
enum UpstreamState {
    Ready,
    Backoff(Arc<ReconnectProbe>),
    Refused(Refusal),
}

/// All openers during one retry share its wake-up and that exact attempt's answer.
struct ReconnectProbe {
    start: Notify,
    result: watch::Sender<Option<Result<(), HintOpenError>>>,
}

/// The streams of one credential and the upstream that feeds them.
pub(super) struct Hub {
    key: CallerKey,
    inner: Mutex<HubInner>,
    /// Stops the upstream task: the last stream left, or the hub ended.
    stop: CancellationToken,
    /// Decides subscriptions as the hub's credential.
    authority: Arc<McpServer>,
    recheck: Mutex<Recheck>,
    upstream: Mutex<UpstreamState>,
    drafts: Mutex<DraftRefresh>,
    list: Mutex<ListRefresh>,
}

/// The drafts followed by tasks that may have changed, and whether a read of them is running.
#[derive(Default)]
struct DraftRefresh {
    running: bool,
    dirty: HashSet<uuid::Uuid>,
    all: bool,
}

/// The snapshot of the bot's active task ids and the refresh that compares against it.
#[derive(Default)]
struct ListRefresh {
    snapshot: Option<Vec<String>>,
    running: bool,
    again: bool,
    /// The next refresh only takes the baseline.
    baseline: bool,
    last_run: Option<Instant>,
}

/// The fewest seconds between two refreshes of the active task ids of one hub.
const LIST_REFRESH_SPACING: Duration = Duration::from_secs(2);

impl Hub {
    fn new(key: CallerKey, authority: Arc<McpServer>) -> Arc<Self> {
        Arc::new(Self {
            key,
            authority,
            recheck: Mutex::new(Recheck::default()),
            upstream: Mutex::new(UpstreamState::Ready),
            drafts: Mutex::new(DraftRefresh::default()),
            list: Mutex::new(ListRefresh::default()),
            inner: Mutex::new(HubInner {
                streams: HashMap::new(),
                next_id: 0,
                ended: false,
            }),
            stop: CancellationToken::new(),
        })
    }

    fn begin_backoff(&self) -> Arc<ReconnectProbe> {
        let probe = Arc::new(ReconnectProbe {
            start: Notify::new(),
            result: watch::channel(None).0,
        });
        *self.upstream.lock() = UpstreamState::Backoff(Arc::clone(&probe));
        probe
    }

    /// Adds a stream; `None` when the hub has ended in the meantime.
    fn register(self: &Arc<Self>, hubs: &Arc<Hubs>) -> Option<Registration> {
        let shared = Arc::new(StreamShared::default());
        let id = {
            let mut inner = self.inner.lock();
            if inner.ended {
                return None;
            }
            let id = inner.next_id;
            inner.next_id += 1;
            inner.streams.insert(id, Arc::clone(&shared));
            id
        };
        Some(Registration {
            hub: Arc::clone(self),
            hubs: Arc::clone(hubs),
            id,
            shared,
        })
    }

    /// A task or work item changed (`id`), or an unknown one of that kind did (`None`).
    fn broadcast_object(&self, kind: KeyKind, id: Option<uuid::Uuid>) {
        let key = id.map(|id| match kind {
            KeyKind::Task => SubKey::Task(id),
            KeyKind::Issue => SubKey::Issue(id),
            KeyKind::Draft => SubKey::Draft(id),
        });
        for shared in self.inner.lock().streams.values() {
            match &key {
                Some(key) => shared.mark_key(key),
                None => shared.mark_kind(kind),
            }
        }
    }

    fn broadcast_inbox(&self) {
        for shared in self.inner.lock().streams.values() {
            shared.mark_key(&SubKey::Inbox);
        }
    }

    /// A draft changed (`id`), or an unknown one did (`None`): read the followed drafts it may
    /// concern, once for the whole hub, and queue a push for each task whose state moved. One read
    /// runs at a time; hints that come meanwhile are folded into the next pass.
    #[allow(clippy::significant_drop_tightening)]
    fn mark_drafts(self: &Arc<Self>, id: Option<uuid::Uuid>) {
        let followed: HashSet<uuid::Uuid> = self
            .inner
            .lock()
            .streams
            .values()
            .flat_map(|shared| shared.followed_drafts())
            .collect();
        {
            let mut state = self.drafts.lock();
            match id {
                Some(id) if followed.contains(&id) => {
                    state.dirty.insert(id);
                }
                Some(_) => return,
                None if followed.is_empty() => return,
                None => state.all = true,
            }
            if state.running {
                return;
            }
            state.running = true;
        }
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let ids: Vec<uuid::Uuid> = {
                    let mut state = hub.drafts.lock();
                    let all = std::mem::take(&mut state.all);
                    let dirty = std::mem::take(&mut state.dirty);
                    if !all && dirty.is_empty() {
                        state.running = false;
                        return;
                    }
                    if all {
                        hub.inner
                            .lock()
                            .streams
                            .values()
                            .flat_map(|shared| shared.followed_drafts())
                            .collect::<HashSet<_>>()
                            .into_iter()
                            .collect()
                    } else {
                        dirty.into_iter().collect()
                    }
                };
                for draft_id in ids {
                    let read = tokio::select! {
                        () = hub.stop.cancelled() => return,
                        read = hub.authority.draft_view(&draft_id) => read,
                    };
                    if let Some(view) = read {
                        hub.apply_draft(&view);
                    }
                }
            }
        });
    }

    /// Hands a freshly read draft to every stream that follows it.
    fn apply_draft(&self, view: &DraftView) {
        for shared in self.inner.lock().streams.values() {
            shared.apply_draft(view);
        }
    }

    /// The resource list may have changed for every stream that follows it ("maybe changed"):
    /// access changes, a reconnect, dropped hints.
    fn broadcast_list_changed(&self) {
        for shared in self.inner.lock().streams.values() {
            shared.mark_list();
        }
    }

    /// Whether any stream of the hub follows the resource list.
    fn follows_list(&self) -> bool {
        self.inner.lock().streams.values().any(|shared| shared.wants_list())
    }

    /// Takes (or refreshes) the snapshot of the bot's active task ids; a change from the snapshot
    /// notifies every stream that follows the list. At most one refresh is in flight and two start
    /// at least [`LIST_REFRESH_SPACING`] apart. `baseline` takes the first snapshot without
    /// notifying.
    #[allow(clippy::significant_drop_tightening)]
    fn refresh_list(self: &Arc<Self>, baseline: bool) {
        {
            let mut state = self.list.lock();
            state.baseline |= baseline;
            if state.running {
                state.again = true;
                return;
            }
            state.running = true;
        }
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let wait = hub
                    .list
                    .lock()
                    .last_run
                    .map(|last| LIST_REFRESH_SPACING.saturating_sub(last.elapsed()));
                if let Some(wait) = wait.filter(|wait| !wait.is_zero()) {
                    tokio::select! {
                        () = hub.stop.cancelled() => return,
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                let (is_baseline, ()) = {
                    let mut state = hub.list.lock();
                    state.last_run = Some(Instant::now());
                    (std::mem::take(&mut state.baseline), ())
                };
                let ids = tokio::select! {
                    () = hub.stop.cancelled() => return,
                    ids = hub.authority.active_task_ids() => ids,
                };
                let notify = {
                    let mut state = hub.list.lock();
                    // A failed baseline stays empty: the next successful refresh replaces it.
                    ids.is_some_and(|ids| {
                        let first_baseline = is_baseline && state.snapshot.is_none();
                        let changed = state.snapshot.as_ref() != Some(&ids);
                        state.snapshot = Some(ids);
                        changed && !first_baseline
                    })
                };
                if notify {
                    hub.broadcast_list_changed();
                }
                let again = {
                    let mut state = hub.list.lock();
                    let again = std::mem::take(&mut state.again);
                    state.running = again;
                    again
                };
                if !again {
                    return;
                }
            }
        });
    }

    /// Decides every acknowledged URI of the hub again; see [`recheck_once`]. One re-check runs at a
    /// time; a request that comes while one runs makes it run once more.
    fn request_recheck(self: &Arc<Self>, reason: RecheckReason) {
        // Invalidate in-flight URI decisions and suspend established grants before
        // starting the asynchronous checks.
        for shared in self.inner.lock().streams.values() {
            shared.invalidate_access(reason);
        }
        {
            let mut state = self.recheck.lock();
            if state.running {
                state.again = true;
                return;
            }
            state.running = true;
        }
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let retry = tokio::select! {
                    () = hub.stop.cancelled() => return,
                    retry = recheck_once(&hub) => retry,
                };
                let requested = {
                    let mut state = hub.recheck.lock();
                    let requested = std::mem::take(&mut state.again);
                    state.running = requested || retry;
                    requested
                };
                if !requested && !retry {
                    return;
                }
                if !requested {
                    tokio::select! {
                        () = hub.stop.cancelled() => return,
                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                }
            }
        });
    }

    /// Ends every stream with its final result and refuses further registrations.
    fn end_all(&self) {
        let streams = {
            let mut inner = self.inner.lock();
            inner.ended = true;
            std::mem::take(&mut inner.streams)
        };
        for shared in streams.values() {
            shared.end();
        }
        self.stop.cancel();
    }
}

/// A stream's place on its hub. Dropping it removes the stream, and the last one out stops the
/// upstream and removes the hub: no hub without a stream.
pub(super) struct Registration {
    hub: Arc<Hub>,
    hubs: Arc<Hubs>,
    id: u64,
    pub(super) shared: Arc<StreamShared>,
}

impl Registration {
    /// A reused hub may be reconnecting. Do not acknowledge new subscriptions in that gap;
    /// the same absolute setup deadline covers waiting for its next `hello`. A
    /// definite no-push response releases the registration and yields an empty ack.
    pub(super) async fn wait_ready(self, deadline: tokio::time::Instant) -> Result<Option<Self>, OpenError> {
        let upstream = self.hub.upstream.lock().clone();
        let probe = match upstream {
            UpstreamState::Ready => return Ok(Some(self)),
            UpstreamState::Refused(Refusal::NotABot) => return Ok(None),
            UpstreamState::Refused(Refusal::Unauthorized) => return Err(OpenError::Unauthorized),
            UpstreamState::Backoff(probe) => probe,
        };
        let mut result = probe.result.subscribe();
        probe.start.notify_one();
        let answer = until(deadline, async {
            tokio::select! {
                biased;
                _ = result.wait_for(Option::is_some) => {}
                () = self.hub.stop.cancelled() => {}
            }
            // A refusal publishes its verdict before cancelling the hub. Cancellation
            // may become ready between the two select polls, so read the verdict either way.
            (*result.borrow()).unwrap_or(Err(HintOpenError::Unavailable))
        })
        .await
        .map_err(|()| OpenError::Unavailable)?;
        match answer {
            Ok(()) => Ok(Some(self)),
            Err(HintOpenError::NotABot) => Ok(None),
            Err(HintOpenError::Unauthorized) => Err(OpenError::Unauthorized),
            Err(HintOpenError::TooMany) => Err(OpenError::Busy),
            Err(HintOpenError::Unavailable) => Err(OpenError::Unavailable),
        }
    }

    /// Decisions about to start cover invalidations received while waiting for hello.
    pub(super) fn begin_decisions(&self) {
        let mut state = self.shared.state.lock();
        state.authorized_generation = state.access_generation;
    }

    /// Declares the resource-list flag and the followed tasks of the stream. The first stream that
    /// follows the list makes the hub take its baseline snapshot.
    pub(super) fn configure_push(&self, wants_list: bool, tasks: Vec<TaskSub>) {
        self.shared.configure_push(wants_list, tasks);
        if wants_list && self.hub.list.lock().snapshot.is_none() {
            self.hub.refresh_list(true);
        }
    }

    /// Declares what the stream receives after its URI decisions complete.
    pub(super) fn configure(
        &self,
        wants_tools: bool,
        subscriptions: &mut Vec<(Arc<str>, SubKey)>,
        reserve: impl FnOnce(usize) -> usize,
    ) {
        self.shared.configure(wants_tools, subscriptions, reserve);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let last = {
            let mut inner = self.hub.inner.lock();
            inner.streams.remove(&self.id);
            let last = inner.streams.is_empty() && !inner.ended;
            if last {
                inner.ended = true;
            }
            last
        };
        if last {
            self.hub.stop.cancel();
            self.hubs.remove(&self.hub);
        }
    }
}

#[derive(Default)]
struct HubsState {
    hubs: HashMap<CallerKey, Arc<Hub>>,
    /// One gate per credential whose hub is being opened, so concurrent first listens share one
    /// upstream request.
    opening: HashMap<CallerKey, Arc<tokio::sync::Mutex<()>>>,
    refused: HashMap<CallerKey, (Instant, Refusal)>,
}

/// All hubs of a process and the refusal cache.
#[derive(Default)]
pub(super) struct Hubs {
    state: Mutex<HubsState>,
    /// Counts refused listen attempts, including cached refusals, per client address.
    limiter: RefusalLimiter,
}

impl Hubs {
    /// Hubs alive right now.
    pub(super) fn hub_count(&self) -> usize {
        self.state.lock().hubs.len()
    }

    fn remove(&self, hub: &Arc<Hub>) {
        let mut state = self.state.lock();
        if state.hubs.get(&hub.key).is_some_and(|known| Arc::ptr_eq(known, hub)) {
            state.hubs.remove(&hub.key);
        }
    }

    fn refuse(&self, key: CallerKey, refusal: Refusal) {
        let now = Instant::now();
        let mut state = self.state.lock();
        if state.refused.len() >= REFUSAL_CACHE_CAPACITY && !state.refused.contains_key(&key) {
            state.refused.retain(|_, (until, _)| *until > now);
            if state.refused.len() >= REFUSAL_CACHE_CAPACITY {
                return;
            }
        }
        state.refused.insert(key, (now + REFUSAL_CACHE, refusal));
    }

    /// A revoked credential: every stream of its hub ends at once and the key is refused for
    /// [`REFUSAL_CACHE`].
    fn revoke(&self, hub: &Arc<Hub>, refusal: Refusal) {
        self.refuse(hub.key, refusal);
        let previous = std::mem::replace(&mut *hub.upstream.lock(), UpstreamState::Refused(refusal));
        if let UpstreamState::Backoff(probe) = previous {
            let error = match refusal {
                Refusal::Unauthorized => HintOpenError::Unauthorized,
                Refusal::NotABot => HintOpenError::NotABot,
            };
            probe.result.send_replace(Some(Err(error)));
        }
        hub.end_all();
        self.remove(hub);
    }

    /// What is already known about `key`: its refusal, or a registration on its live hub.
    /// Cached authentication refusals count just like upstream refusals; live hubs and valid
    /// credentials without push remain exempt.
    // The refusal check, the hub lookup, the registration and the removal of an ended hub must stay
    // under one guard; dropping it earlier would split the check-then-mutate.
    #[allow(clippy::significant_drop_tightening)]
    fn known(self: &Arc<Self>, key: &CallerKey, peer: Option<Client>) -> Result<Option<Access>, AcquireError> {
        let mut state = self.state.lock();
        if let Some((until, refusal)) = state.refused.get(key).copied() {
            if until > Instant::now() {
                return match refusal {
                    Refusal::Unauthorized => {
                        if let Some(client) = peer
                            && self.limiter.admit(client).is_none()
                        {
                            return Err(AcquireError::Throttled);
                        }
                        Err(AcquireError::Unauthorized)
                    }
                    Refusal::NotABot => Ok(Some(Access::NoPush)),
                };
            }
            state.refused.remove(key);
        }
        let Some(hub) = state.hubs.get(key).cloned() else {
            return Ok(None);
        };
        if let Some(registration) = hub.register(self) {
            return Ok(Some(Access::Push(registration)));
        }
        // The hub ended between its last stream leaving and its removal.
        state.hubs.remove(key);
        Ok(None)
    }

    fn gate(&self, key: CallerKey) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(self.state.lock().opening.entry(key).or_default())
    }

    /// The registration of a new stream of the credential behind `client`: on the live hub of
    /// its key, else on a new one once the API has accepted the credential.
    pub(super) async fn acquire(
        self: &Arc<Self>,
        key: CallerKey,
        client: &SylvodeClient,
        server: &Arc<McpServer>,
        peer: Option<Client>,
        shutdown: &CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<Access, AcquireError> {
        if let Some(access) = self.known(&key, peer)? {
            return Ok(access);
        }
        // Past this point the credential costs the API a request.
        if peer.is_some_and(|client| self.limiter.throttled(client)) {
            return Err(AcquireError::Throttled);
        }
        let gate = GateRelease {
            hubs: self,
            key,
            gate: self.gate(key),
        };
        let _open = until(deadline, gate.gate.lock())
            .await
            .map_err(|()| AcquireError::Unavailable)?;
        self.open_locked(key, client, server, peer, shutdown, deadline).await
    }

    async fn open_locked(
        self: &Arc<Self>,
        key: CallerKey,
        client: &SylvodeClient,
        server: &Arc<McpServer>,
        peer: Option<Client>,
        shutdown: &CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<Access, AcquireError> {
        // Another first listen may have finished while this one waited for the gate.
        if let Some(access) = self.known(&key, peer)? {
            return Ok(access);
        }
        // The attempt is counted before the API is asked, so the limit holds under concurrency. It
        // stays counted by default (also when this request is dropped half way) and is given back
        // only on a definite answer that does not refuse the credential.
        let attempt = match peer {
            Some(client) => Some(self.limiter.admit(client).ok_or(AcquireError::Throttled)?),
            None => None,
        };
        let give_back = |attempt: Option<Attempt<'_>>| {
            if let Some(attempt) = attempt {
                attempt.give_back();
            }
        };
        match until(deadline, client.open_change_hints(FIRST_OPEN_TIMEOUT))
            .await
            .map_err(|()| AcquireError::Unavailable)?
        {
            Ok(stream) => {
                give_back(attempt);
                let hub = Hub::new(key, Arc::clone(server));
                let Some(registration) = hub.register(self) else {
                    return Err(AcquireError::Unavailable);
                };
                self.state.lock().hubs.insert(key, Arc::clone(&hub));
                tokio::spawn(run_hub(Arc::clone(self), hub, client.clone(), stream, shutdown.clone()));
                Ok(Access::Push(registration))
            }
            Err(HintOpenError::Unauthorized) => {
                self.refuse(key, Refusal::Unauthorized);
                Err(AcquireError::Unauthorized)
            }
            Err(HintOpenError::NotABot) => {
                give_back(attempt);
                self.refuse(key, Refusal::NotABot);
                Ok(Access::NoPush)
            }
            // A full API is not a verdict on the credential; the caller backs off and retries.
            Err(HintOpenError::TooMany) => {
                give_back(attempt);
                Err(AcquireError::Busy)
            }
            Err(HintOpenError::Unavailable) => {
                give_back(attempt);
                Err(AcquireError::Unavailable)
            }
        }
    }
}

/// Removes the opening gate of a key when its last user leaves, also when the opening request is
/// dropped half way (a client that hung up), so made-up tokens cannot leave gates behind.
struct GateRelease<'a> {
    hubs: &'a Hubs,
    key: CallerKey,
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for GateRelease<'_> {
    fn drop(&mut self) {
        let mut state = self.hubs.state.lock();
        // The map's reference and this one: nobody else is waiting on the gate.
        if Arc::strong_count(&self.gate) <= 2 {
            state.opening.remove(&self.key);
        }
    }
}

/// Checks unresolved grants once per distinct URI. A temporary failure or exhausted budget
/// keeps delivery suspended and asks the worker to retry the remaining checks.
async fn recheck_once(hub: &Arc<Hub>) -> bool {
    let streams: Vec<_> = hub
        .inner
        .lock()
        .streams
        .values()
        .filter_map(|shared| {
            let (generation, uris) = shared.recheck_snapshot()?;
            Some((Arc::clone(shared), generation, uris))
        })
        .collect();
    let mut seen: HashSet<Arc<str>> = HashSet::new();
    let mut items: Vec<(Arc<str>, Subscribable)> = Vec::new();
    for (_, _, uris) in &streams {
        for uri in uris {
            if seen.insert(Arc::clone(uri))
                && let Some(parsed) = parse_subscribable(uri)
            {
                items.push((Arc::clone(uri), parsed));
            }
        }
    }
    if items.is_empty() {
        return false;
    }
    let deadline = tokio::time::Instant::now() + RECHECK_BUDGET;
    let decisions = decide(&hub.authority, &items, deadline, Some(&RECHECK_PERMITS)).await;
    let verdicts = items
        .into_iter()
        .zip(decisions)
        .filter_map(|((uri, _), verdict)| Some((uri, verdict?)))
        .collect();
    let mut ended = 0_usize;
    let mut retry = false;
    for (shared, generation, _) in streams {
        match shared.finish_recheck(generation, &verdicts) {
            RecheckResult::Retry => retry = true,
            RecheckResult::Denied => ended += 1,
            RecheckResult::Finished => {}
        }
    }
    if ended > 0 {
        tracing::info!(
            ended,
            "Ended listen streams: a subscribed resource is no longer confirmed readable"
        );
    }
    retry
}

/// How one pass over an upstream stream ended.
enum Pass {
    /// The hub or the process is stopping.
    Stop,
    /// The API says the credential is no longer good.
    Revoked,
    /// The stream broke, lagged or ended; reconnect.
    Dropped,
}

async fn read_upstream(hub: &Arc<Hub>, stream: &mut HintStream, shutdown: &CancellationToken) -> Pass {
    loop {
        let next = tokio::select! {
            biased;
            () = hub.stop.cancelled() => return Pass::Stop,
            () = shutdown.cancelled() => return Pass::Stop,
            next = stream.next_event() => next,
        };
        match next {
            Ok(Some(event)) => match event {
                // A change of project access can change what `tools/list` shows, so it is a
                // tool-list hint too. Pushing more than needed only costs a re-list.
                HintEvent::Tools => hub.request_recheck(RecheckReason::PolicyChange),
                HintEvent::AccessChanged => {
                    hub.request_recheck(RecheckReason::PolicyChange);
                    hub.broadcast_list_changed();
                }
                HintEvent::Task(id) => hub.broadcast_object(KeyKind::Task, id),
                HintEvent::Issue(id) => hub.broadcast_object(KeyKind::Issue, id),
                HintEvent::Inbox => {
                    hub.broadcast_inbox();
                    if hub.follows_list() {
                        hub.refresh_list(false);
                    }
                }
                HintEvent::Draft(id) => {
                    hub.broadcast_object(KeyKind::Draft, id);
                    hub.mark_drafts(id);
                }
                HintEvent::Revoked => return Pass::Revoked,
                HintEvent::Lagged | HintEvent::Shutdown => return Pass::Dropped,
                HintEvent::Unknown => {}
            },
            Ok(None) | Err(_) => return Pass::Dropped,
        }
    }
}

/// The upstream task of one hub: reads hints, fans them out, reconnects after a drop and ends the
/// hub when the API revokes the credential.
async fn run_hub(
    hubs: Arc<Hubs>,
    hub: Arc<Hub>,
    client: SylvodeClient,
    mut stream: HintStream,
    shutdown: CancellationToken,
) {
    let mut failures = 0_u32;
    let mut opened = Instant::now();
    loop {
        match read_upstream(&hub, &mut stream, &shutdown).await {
            Pass::Stop => return,
            Pass::Revoked => {
                client.evict_identity().await;
                tracing::info!("A listen hub ended: the credential is revoked or expired");
                hubs.revoke(&hub, Refusal::Unauthorized);
                return;
            }
            Pass::Dropped => {}
        }
        drop(stream);
        // A stream that lived a while earns a fresh start; one that drops at once backs off.
        failures = if opened.elapsed() >= BACKOFF_MAX {
            0
        } else {
            failures.saturating_add(1)
        };
        let Some(next) = reconnect(&hubs, &hub, &client, &shutdown, &mut failures).await else {
            return;
        };
        stream = next;
        opened = Instant::now();
    }
}

/// The upstream reader alone owns reconnect attempts, including ones requested by openers.
async fn reconnect(
    hubs: &Hubs,
    hub: &Arc<Hub>,
    client: &SylvodeClient,
    shutdown: &CancellationToken,
    failures: &mut u32,
) -> Option<HintStream> {
    let mut probe = hub.begin_backoff();
    loop {
        tokio::select! {
            biased;
            () = hub.stop.cancelled() => return None,
            () = shutdown.cancelled() => return None,
            () = probe.start.notified() => {}
            () = tokio::time::sleep(jittered(backoff(*failures), rand::random::<f64>())) => {}
        }
        let opened_stream = tokio::select! {
            biased;
            () = hub.stop.cancelled() => return None,
            () = shutdown.cancelled() => return None,
            result = client.open_change_hints(RECONNECT_OPEN_TIMEOUT) => result,
        };
        match opened_stream {
            Ok(next) => {
                // Hints committed while the upstream was away are lost: maybe changed.
                // Access may have changed in the gap. Suspend the established URI grants
                // before exposing any catch-up updates.
                hub.request_recheck(RecheckReason::Reconnect);
                hub.broadcast_list_changed();
                hub.mark_drafts(None);
                *hub.upstream.lock() = UpstreamState::Ready;
                probe.result.send_replace(Some(Ok(())));
                return Some(next);
            }
            Err(HintOpenError::Unauthorized) => {
                tracing::info!("A listen hub ended: the API no longer accepts the credential");
                hubs.revoke(hub, Refusal::Unauthorized);
                return None;
            }
            Err(HintOpenError::NotABot) => {
                tracing::info!("A listen hub ended: the credential no longer has push");
                hubs.revoke(hub, Refusal::NotABot);
                return None;
            }
            Err(error @ (HintOpenError::TooMany | HintOpenError::Unavailable)) => {
                let next = hub.begin_backoff();
                probe.result.send_replace(Some(Err(error)));
                probe = next;
                *failures = failures.saturating_add(1);
            }
        }
    }
}

/// The wait before reconnect attempt number `failures` (1 s, doubling, at most 30 s).
fn backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(5);
    (BACKOFF_START * 2_u32.pow(doublings)).min(BACKOFF_MAX)
}

/// Equal jitter: `base` scaled into `[base / 2, base]` by `fraction` in `[0, 1]`, so hubs dropped
/// together do not reconnect in lockstep.
fn jittered(base: Duration, fraction: f64) -> Duration {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        1.0
    };
    base.mul_f64(0.5 + fraction / 2.0)
}

#[cfg(test)]
mod reconnect_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sequential_cached_refusals_throttle_the_twenty_first_attempt() -> Result<(), Box<dyn std::error::Error>> {
        use crate::client::{ClientConfig, TRANSPORT_LABEL_HTTP};
        use crate::listen::{ListenAuth, ListenConfig, ListenRegistry, OpenError};
        use axum::{Router, http::StatusCode, routing::get};
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let requests = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&requests);
        let router = Router::new().route(
            "/api/v1/bot/change-hints",
            get(move || {
                let counted = Arc::clone(&counted);
                async move {
                    counted.fetch_add(1, Ordering::Relaxed);
                    StatusCode::UNAUTHORIZED
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let client = SylvodeClient::new(ClientConfig {
            base_url: format!("http://{}", listener.local_addr()?),
            credential: Some(
                crate::client::OutboundCredential::classify(sv_credential::test_support::shaped(9))
                    .expect("fixture credential"),
            ),
            workspace_id: None,
            transport_label: TRANSPORT_LABEL_HTTP,
        })?;
        // Dropping the task set also stops the fixture if an assertion panics.
        let mut api = tokio::task::JoinSet::new();
        api.spawn(async move { axum::serve(listener, router).await });
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            let registry = ListenRegistry::new(ListenConfig::default());
            let hubs = &registry.inner.hubs;
            let key = [7; 32];
            let peer = Some(Client::Address("192.0.2.7".parse()?));
            let server = Arc::new(McpServer::new(client.clone(), platform::config::McpToolMode::Full));
            let auth = |key| ListenAuth::Token {
                key,
                client: client.clone(),
                server: Arc::clone(&server),
            };
            let id = json!(7);
            let params = json!({"notifications": {"toolsListChanged": true}});
            // The first refusal is upstream; all remaining ones reuse the same cached verdict.
            for attempt in 1..=super::super::limiter::MAX_REFUSALS {
                assert!(
                    matches!(
                        registry.open_from(peer, auth(key), &id, Some(&params)).await,
                        Err(OpenError::Unauthorized)
                    ),
                    "attempt {attempt} must be an authentication refusal"
                );
            }
            let Err(error) = registry.open_from(peer, auth(key), &id, Some(&params)).await else {
                return Err("the twenty-first attempt opened a stream".into());
            };
            assert_eq!(error, OpenError::Throttled);
            let rpc_error = error.into_rpc_error();
            assert_eq!(
                rpc_error.data.as_ref().and_then(|data| data.get("reason")),
                Some(&json!("throttled"))
            );
            let response = crate::http_modern::error_response(Some(id.clone()), rpc_error, true);
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(response.headers()["Retry-After"], "30");
            assert!(matches!(
                registry.open_from(peer, auth([8; 32]), &id, Some(&params)).await,
                Err(OpenError::Throttled)
            ));

            // Another address still gets its own twenty refusals. Exercise the post-gate cache
            // lookup too, as if these requests waited for the first opener to finish.
            let other = Some(Client::Address("192.0.2.8".parse()?));
            assert!(matches!(
                registry.open_from(other, auth(key), &id, Some(&params)).await,
                Err(OpenError::Unauthorized)
            ));
            let shutdown = CancellationToken::new();
            let deadline = tokio::time::Instant::now() + super::super::decide::ACK_BUDGET;
            for _ in 1..super::super::limiter::MAX_REFUSALS {
                assert!(matches!(
                    hubs.open_locked(key, &client, &server, other, &shutdown, deadline)
                        .await,
                    Err(AcquireError::Unauthorized)
                ));
            }
            assert!(matches!(
                hubs.open_locked(key, &client, &server, other, &shutdown, deadline)
                    .await,
                Err(AcquireError::Throttled)
            ));

            // A live hub and a known valid credential without push remain exempt for this address.
            let live_key = [9; 32];
            let hub = Hub::new(live_key, Arc::clone(&server));
            let _anchor = hub.register(hubs).ok_or("anchor registration failed")?;
            *hub.upstream.lock() = UpstreamState::Ready;
            hubs.state.lock().hubs.insert(live_key, hub);
            assert!(
                registry
                    .open_from(peer, auth(live_key), &id, Some(&params))
                    .await
                    .is_ok()
            );
            hubs.refuse([10; 32], Refusal::NotABot);
            assert!(
                registry
                    .open_from(peer, auth([10; 32]), &id, Some(&params))
                    .await
                    .is_ok()
            );
            assert_eq!(
                requests.load(Ordering::Relaxed),
                1,
                "cached refusals must not reopen upstream"
            );
            assert!(hubs.state.lock().opening.is_empty());
            assert_eq!(registry.open_streams(), 0);
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await;
        api.shutdown().await;
        result?
    }

    #[tokio::test]
    async fn a_reconnecting_hub_waits_before_ack_and_delivers_an_immediate_uri_hint()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::client::{ClientConfig, TRANSPORT_LABEL_HTTP};
        use crate::listen::{ListenAuth, ListenConfig, ListenRegistry};
        use axum::{Json, Router, routing::get};
        use serde_json::json;
        use std::future::Future;
        use std::task::{Context, Poll, Waker};

        let object = uuid::Uuid::from_u128(1);
        let project = uuid::Uuid::from_u128(2);
        let router = Router::new()
            .route(
                "/api/v1/issues/by-identifier/FX6-1",
                get(move || async move { Json(json!({"code": 0, "data": {"id": object, "project_id": project}})) }),
            )
            .route(
                "/api/v1/projects/{id}/agent-policy",
                get(|| async { Json(json!({"code": 0, "data": {}})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let client = SylvodeClient::new(ClientConfig {
            base_url: format!("http://{}", listener.local_addr()?),
            credential: Some(
                crate::client::OutboundCredential::classify(sv_credential::test_support::shaped(10))
                    .expect("fixture credential"),
            ),
            workspace_id: None,
            transport_label: TRANSPORT_LABEL_HTTP,
        })?;
        let api = tokio::spawn(async move { axum::serve(listener, router).await });
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            let registry = ListenRegistry::new(ListenConfig::default());
            let hubs = &registry.inner.hubs;
            let key = [6; 32];
            let server = Arc::new(McpServer::new(client.clone(), platform::config::McpToolMode::Full));
            let hub = Hub::new(key, Arc::clone(&server));
            let _anchor = hub.register(hubs).ok_or("anchor registration failed")?;
            hubs.state.lock().hubs.insert(key, Arc::clone(&hub));
            let retry = hub.begin_backoff();
            let auth = || ListenAuth::Token {
                key,
                client: client.clone(),
                server: Arc::clone(&server),
            };
            let uri = "sylvode://issues/FX6-1";
            let params = json!({"notifications": {"resourceSubscriptions": [uri]}});
            let id = json!(6);
            let open = registry.open(auth(), &id, Some(&params));
            tokio::pin!(open);
            assert!(matches!(
                open.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));

            // Tools-only setup has no API decisions to hide an early acknowledgment. Its first
            // poll must also wait for the existing hub's upstream, rather than return an ack.
            let tools = json!({"notifications": {"toolsListChanged": true}});
            let probe = registry.open(auth(), &id, Some(&tools));
            tokio::pin!(probe);
            assert!(matches!(
                probe.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));

            // The reconnect catches up *before* publishing readiness. Resource setup must retain
            // that hint, echo the exact URI in the first frame, and deliver it after the ack.
            hub.request_recheck(RecheckReason::Reconnect);
            *hub.upstream.lock() = UpstreamState::Ready;
            retry.result.send_replace(Some(Ok(())));
            let mut stream = open.await.map_err(|error| format!("open failed: {error:?}"))?;
            let _probe = probe.await.map_err(|error| format!("probe failed: {error:?}"))?;
            let ack = stream.next_message().await.ok_or("missing ack")?;
            assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
            assert_eq!(ack["params"]["notifications"]["resourceSubscriptions"], json!([uri]));
            // This update is produced immediately after the ack, before polling delivery again.
            hub.broadcast_object(KeyKind::Issue, Some(object));
            let update = stream.next_message().await.ok_or("missing update")?;
            assert_eq!(update["method"], "notifications/resources/updated");
            assert_eq!(update["params"]["uri"], uri);

            // The catch-up still obeys Fix 1: stale grants cannot release a suspended update.
            let shared = &stream.registration.as_ref().ok_or("missing registration")?.shared;
            shared.invalidate_access(RecheckReason::Reconnect);
            let (generation, _) = shared.recheck_snapshot().expect("suspended grant");
            shared.invalidate_access(RecheckReason::PolicyChange);
            shared.finish_recheck(
                generation,
                &HashMap::from([(Arc::from(uri), Verdict::Granted(SubKey::Issue(object)))]),
            );
            assert_eq!(shared.take(), Take::Nothing);
            shared.finish_recheck(generation + 1, &HashMap::from([(Arc::from(uri), Verdict::Denied)]));
            assert_eq!(
                stream.next_message().await.ok_or("missing completion")?["result"]["resultType"],
                "complete"
            );
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await;
        api.abort();
        let _ = api.await;
        result?
    }

    #[tokio::test]
    async fn mcp1_openers_wake_one_shared_probe_in_long_backoff() -> Result<(), Box<dyn std::error::Error>> {
        use crate::listen::{ListenAuth, ListenConfig, ListenRegistry};
        use axum::{
            Router,
            http::{StatusCode, header},
            response::IntoResponse,
            routing::get,
        };
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let requests = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&requests);
        let router = Router::new().route(
            "/api/v1/bot/change-hints",
            get(move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        StatusCode::TOO_MANY_REQUESTS.into_response()
                    } else {
                        (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            "event: hello\ndata: {}\n\n",
                        )
                            .into_response()
                    }
                }
            }),
        );
        let client = crate::client::test_api::client(crate::client::test_api::spawn(router).await?)?;
        let server = Arc::new(McpServer::new(client.clone(), platform::config::McpToolMode::Full));
        let registry = ListenRegistry::new(ListenConfig::default());
        let hubs = &registry.inner.hubs;
        let key = [3; 32];
        let hub = Hub::new(key, Arc::clone(&server));
        let _anchor = hub.register(hubs).ok_or("anchor")?;
        hubs.state.lock().hubs.insert(key, Arc::clone(&hub));
        let auth = || ListenAuth::Token {
            key,
            client: client.clone(),
            server: Arc::clone(&server),
        };
        let params = json!({"notifications":{"toolsListChanged":true}});
        let shutdown = CancellationToken::new();
        let mut failures = 6;
        let retry = reconnect(hubs, &hub, &client, &shutdown, &mut failures);
        tokio::pin!(retry);
        assert!(
            std::future::Future::poll(
                retry.as_mut(),
                &mut std::task::Context::from_waker(std::task::Waker::noop())
            )
            .is_pending()
        );
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        let opens = async {
            let id = json!(1);
            let open = || registry.open(auth(), &id, Some(&params));
            let refusal = open().await.err().ok_or("expected upstream cap refusal")?;
            assert_eq!(refusal, OpenError::Busy);
            let response = crate::http_modern::error_response(Some(id.clone()), refusal.into_rpc_error(), true);
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(response.headers()["Retry-After"], "30");
            let handles: [_; 2] = tokio::join!(Box::pin(open()), Box::pin(open())).into();
            for handle in handles {
                let mut handle = handle.map_err(|error| format!("reopen: {error:?}"))?;
                assert_eq!(
                    handle.next_message().await.ok_or("missing ack")?["params"]["notifications"],
                    params["notifications"]
                );
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (upstream, opened) =
            tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(retry, Box::pin(opens)) }).await?;
        opened?;
        assert!(upstream.is_some());
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[test]
    fn mcp1_setup_burst_keeps_grants_and_first_seen_order() {
        let shared = StreamShared::default();
        let a = SubKey::Issue(uuid::Uuid::from_u128(11));
        let b = SubKey::Issue(uuid::Uuid::from_u128(12));
        shared.mark_key(&b);
        shared.mark_key(&a);
        shared.mark_key(&b);
        for n in 100..205 {
            shared.mark_key(&SubKey::Issue(uuid::Uuid::from_u128(n)));
        }
        let mut grants = vec![
            (Arc::from("a"), a),
            (Arc::from("b"), b),
            (Arc::from("idle"), SubKey::Inbox),
        ];
        shared.configure(false, &mut grants, |wanted| wanted);
        assert_eq!(grants.len(), 3);
        assert_eq!(shared.take(), Take::Uri(Arc::from("b")));
        assert_eq!(shared.take(), Take::Uri(Arc::from("a")));
        assert_eq!(shared.take(), Take::Nothing);
    }

    #[test]
    fn mcp1_mixed_listener_keeps_tools_at_policy_end_and_stops_immediately_on_revocation() {
        for revoked in [false, true] {
            let shared = StreamShared::default();
            let key = SubKey::Issue(uuid::Uuid::from_u128(1));
            shared.configure(true, &mut vec![(Arc::from("sylvode://issues/MIX-1"), key)], |n| n);
            shared.invalidate_access(RecheckReason::PolicyChange);
            shared.mark_key(&key);
            let (generation, _) = shared.recheck_snapshot().expect("suspended grant");
            shared.finish_recheck(
                generation,
                &HashMap::from([(Arc::from("sylvode://issues/MIX-1"), Verdict::Denied)]),
            );
            if revoked {
                shared.end();
            } else {
                assert_eq!(shared.take(), Take::Tools);
            }
            assert_eq!(shared.take(), Take::Ended);
        }
    }

    #[test]
    fn the_jitter_stays_between_half_and_all_of_the_backoff() {
        let base = Duration::from_secs(8);
        assert_eq!(jittered(base, 0.0), Duration::from_secs(4));
        assert_eq!(jittered(base, 0.5), Duration::from_secs(6));
        assert_eq!(jittered(base, 1.0), base);
        assert_eq!(jittered(base, 7.0), base);
        assert_eq!(jittered(base, -1.0), Duration::from_secs(4));
        assert_eq!(jittered(base, f64::NAN), base);
    }

    #[test]
    fn the_backoff_starts_at_one_second_doubles_and_stops_at_thirty() {
        let waits: Vec<u64> = [0, 1, 2, 3, 4, 5, 6, 7, 100]
            .iter()
            .map(|n| backoff(*n).as_secs())
            .collect();
        assert_eq!(waits, vec![1, 1, 2, 4, 8, 16, 30, 30, 30]);
    }

    #[tokio::test]
    async fn a_failed_or_abandoned_open_leaves_no_gate_behind() {
        use crate::client::{ClientConfig, TRANSPORT_LABEL_HTTP};
        let client = SylvodeClient::new(ClientConfig {
            base_url: "http://127.0.0.1:1".to_string(),
            credential: Some(
                crate::client::OutboundCredential::classify(sv_credential::test_support::shaped(10))
                    .expect("fixture credential"),
            ),
            workspace_id: None,
            transport_label: TRANSPORT_LABEL_HTTP,
        })
        .expect("a client builds");
        let hubs = Arc::new(Hubs::default());
        let shutdown = CancellationToken::new();
        let key = [7_u8; 32];
        let server = Arc::new(McpServer::new(client.clone(), platform::config::McpToolMode::Full));
        let deadline = tokio::time::Instant::now() + super::super::decide::ACK_BUDGET;
        let failed = hubs.acquire(key, &client, &server, None, &shutdown, deadline).await;
        assert!(matches!(failed, Err(AcquireError::Unavailable)));
        assert!(hubs.state.lock().opening.is_empty());
        // An open that is dropped while it waits (the client hung up) cleans up too.
        let pending = {
            let hubs = Arc::clone(&hubs);
            let client = client.clone();
            let server = Arc::clone(&server);
            tokio::spawn(async move {
                hubs.acquire(key, &client, &server, None, &CancellationToken::new(), deadline)
                    .await
                    .is_ok()
            })
        };
        pending.abort();
        let _ = pending.await;
        assert!(hubs.state.lock().opening.is_empty());
        assert_eq!(hubs.hub_count(), 0);
    }

    #[test]
    fn a_full_refusal_cache_stops_remembering_instead_of_growing() {
        let hubs = Hubs::default();
        for n in 0..REFUSAL_CACHE_CAPACITY + 50 {
            let mut key = [0_u8; 32];
            key[..8].copy_from_slice(&(n as u64).to_le_bytes());
            hubs.refuse(key, Refusal::Unauthorized);
        }
        assert_eq!(hubs.state.lock().refused.len(), REFUSAL_CACHE_CAPACITY);
    }
}
