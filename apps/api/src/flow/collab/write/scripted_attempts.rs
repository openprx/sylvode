use super::{LazyLock, Mutex, Uuid};
use collab_core::isolation::{IsolatedApplyError, IsolatedApplySuccess, WindowMode, WorkerObservation};
use std::collections::{HashMap, VecDeque};

pub enum Scripted {
    /// This attempt is refused as the host would report it.
    Refuse(IsolatedApplyError, WorkerObservation),
    /// This attempt is accepted: the document is applied in process.
    InProcess,
    /// This attempt is accepted with this incremental report, which the host's projection of the
    /// document may contradict (a divergence).
    InProcessReporting(collab_core::window_check::WindowReport),
    /// This attempt returns the given worker response, including report and touched blocks.
    Applied(Box<IsolatedApplySuccess>),
    /// This attempt panics on the blocking thread that runs the window (a defect of the host
    /// code around the isolated apply).
    Panic,
}

#[derive(Default)]
struct Script {
    queue: VecDeque<Scripted>,
    modes: Vec<WindowMode>,
}

static SCRIPTS: LazyLock<Mutex<HashMap<Uuid, Script>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Registers `script` for `document_id`.
pub fn enable(document_id: Uuid, script: Vec<Scripted>) {
    SCRIPTS.lock().insert(
        document_id,
        Script {
            queue: script.into(),
            modes: Vec::new(),
        },
    );
}

/// The window modes the attempts on `document_id` ran in, in order.
pub fn modes(document_id: Uuid) -> Vec<WindowMode> {
    SCRIPTS
        .lock()
        .get(&document_id)
        .map(|script| script.modes.clone())
        .unwrap_or_default()
}

pub(super) fn next(document_id: Uuid, mode: WindowMode) -> Option<Scripted> {
    let mut scripts = SCRIPTS.lock();
    let script = scripts.get_mut(&document_id)?;
    script.modes.push(mode);
    let next = script.queue.pop_front().unwrap_or(Scripted::InProcess);
    drop(scripts);
    Some(next)
}
