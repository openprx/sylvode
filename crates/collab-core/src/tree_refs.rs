//! Parent existence and retained tree membership for the ops added by an import.
//!
//! Patched Loro checks acyclicity in the causal version of each placement. The application
//! also checks self and forward references, parents held by the named tree, and whether a
//! snapshot reload lost a node touched by this update. Legacy nodes outside the update
//! are not scanned in the write window.

use std::collections::HashMap;

use loro::{
    ContainerID, ID, IdSpan, JsonChange, JsonOp, JsonOpContent, JsonTreeOp, LoroDoc, LoroTree, TreeID, VersionVector,
};

use crate::error::CollabError;

/// The reason of the refusal of an update that names a tree parent that does not exist when the op
/// runs.
pub const TREE_PARENT_MISSING_REASON: &str = "tree_parent_missing";
/// The reason of the refusal of an update that moves a node below itself.
pub const TREE_PARENT_CYCLE_REASON: &str = "tree_parent_cycle";

/// Whether `reason` is the reason of a refusal of this module.
#[must_use]
pub fn is_tree_reference_reason(reason: &str) -> bool {
    reason == TREE_PARENT_MISSING_REASON || reason == TREE_PARENT_CYCLE_REASON
}

fn refusal(reason: &str) -> CollabError {
    CollabError::OperationFailed { reason: reason.into() }
}

/// Whether the history of `doc` holds the create of `node` in `container`. Read only for a parent
/// the state does not hold, so one change is decoded at most once per refused update.
fn created_in(doc: &LoroDoc, container: &ContainerID, node: TreeID) -> bool {
    let span = IdSpan::new(node.peer, node.counter, node.counter.saturating_add(1));
    doc.export_json_in_id_span(span)
        .iter()
        .flat_map(|change| &change.ops)
        .any(|op| {
            &op.container == container
                && matches!(&op.content, JsonOpContent::Tree(JsonTreeOp::Create { target, .. }) if *target == node)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Create,
    Move,
}

/// One `create` or `move` of the update.
#[derive(Debug)]
struct TreeOp {
    container: ContainerID,
    target: TreeID,
    /// `None` for the root.
    parent: Option<TreeID>,
    kind: Kind,
    /// The library applies ops in `(lamport, peer)` order.
    position: (u32, u64),
}

/// The tree ops of one import, collected by [`Self::visit_change`] and [`Self::visit`] during the
/// scan of the ops the import added.
#[derive(Debug, Default)]
pub(crate) struct TreeRefs {
    ops: Vec<TreeOp>,
    /// First counter and Lamport timestamp of the current change.
    current: Option<(i32, u32)>,
}

impl TreeRefs {
    /// A change of the import, before its ops.
    pub(crate) const fn visit_change(&mut self, change: &JsonChange) {
        self.current = Some((change.id.counter, change.lamport));
    }

    /// An op of the change last given to [`Self::visit_change`]; `peer` is the change's peer.
    pub(crate) fn visit(&mut self, peer: u64, op: &JsonOp) {
        let JsonOpContent::Tree(tree) = &op.content else {
            return;
        };
        let (target, parent, kind) = match tree {
            JsonTreeOp::Create { target, parent, .. } => (*target, *parent, Kind::Create),
            JsonTreeOp::Move { target, parent, .. } => (*target, *parent, Kind::Move),
            JsonTreeOp::Delete { .. } => return,
        };
        let Some((start, lamport)) = self.current else {
            return;
        };
        let offset = u32::try_from(i64::from(op.counter).saturating_sub(i64::from(start))).unwrap_or(0);
        self.ops.push(TreeOp {
            container: op.container.clone(),
            target,
            parent,
            kind,
            position: (lamport.saturating_add(offset), peer),
        });
        #[cfg(test)]
        crate::walk_counter::record_tree_op();
    }

    /// Decides the import: `doc` is the document after it and `before` the op log version before it.
    ///
    /// # Errors
    /// `tree_parent_missing` or `tree_parent_cycle`.
    pub(crate) fn verdict(&self, doc: &LoroDoc, before: &VersionVector) -> Result<(), CollabError> {
        if self.ops.is_empty() {
            return Ok(());
        }
        // The earliest create of every node of the update, per tree: a parent the update creates
        // must be created before the op that names it.
        let mut created: HashMap<(&ContainerID, TreeID), (u32, u64)> = HashMap::new();
        // The earliest move of every node of the update, per tree: a node the base never had is
        // brought into the tree by a move (hand-encoded input), and from then on it can be a parent.
        let mut first_move: HashMap<(&ContainerID, TreeID), (u32, u64)> = HashMap::new();
        for op in &self.ops {
            match op.kind {
                Kind::Create => {
                    let slot = created.entry((&op.container, op.target)).or_insert(op.position);
                    *slot = (*slot).min(op.position);
                }
                Kind::Move => {
                    let slot = first_move.entry((&op.container, op.target)).or_insert(op.position);
                    *slot = (*slot).min(op.position);
                }
            }
        }
        // The ops of the update per node, per tree: a node the update creates and does not touch
        // again is a new node whose place is its create's parent (rule 5).
        let mut touched: HashMap<(&ContainerID, TreeID), usize> = HashMap::new();
        for op in &self.ops {
            *touched.entry((&op.container, op.target)).or_default() += 1;
        }
        // The trees the update names, by container. A container that is not a reachable tree has
        // no state to consult (`None`).
        let mut trees: HashMap<&ContainerID, Option<LoroTree>> = HashMap::new();
        for op in &self.ops {
            trees
                .entry(&op.container)
                .or_insert_with(|| match doc.get_container(op.container.clone()) {
                    Some(loro::Container::Tree(tree)) => Some(tree),
                    _ => None,
                });
        }
        // Each node's membership is read once: siblings share their parent's read.
        let mut membership: HashMap<(&ContainerID, TreeID), bool> = HashMap::new();
        let mut holds = |container, node| {
            *membership.entry((container, node)).or_insert_with(|| {
                #[cfg(test)]
                crate::walk_counter::record_tree_lookup();
                trees
                    .get(container)
                    .and_then(Option::as_ref)
                    .is_none_or(|tree| tree.contains(node))
            })
        };
        // A parent of this tree that the state no longer holds was dropped by a snapshot reload
        // (rule 5); it is decided after every parent of another tree (rule 3), so that the first
        // refusal does not depend on whether the state was reloaded.
        let mut vanished = false;
        for op in &self.ops {
            let Some(parent) = op.parent else { continue };
            if parent.is_deleted_root() {
                continue;
            }
            if parent == op.target {
                return Err(refusal(match op.kind {
                    Kind::Create => TREE_PARENT_MISSING_REASON,
                    Kind::Move => TREE_PARENT_CYCLE_REASON,
                }));
            }
            if let Some(position) = created.get(&(&op.container, parent)) {
                if *position >= op.position {
                    return Err(refusal(TREE_PARENT_MISSING_REASON));
                }
            } else {
                // A node the base never had exists once an earlier move of the update has
                // brought it into the tree.
                let moved_in = first_move
                    .get(&(&op.container, parent))
                    .is_some_and(|position| *position < op.position);
                let known_before = moved_in || before.includes_id(ID::new(parent.peer, parent.counter));
                // A node restored by an old undo or diff build is held by the tree although its own
                // id is not in the history: its placement was recorded by an op with another id.
                // The library has already checked that such a parent is in the op's causal history
                // (`is_visible_tree_parent_by_target`), so holding it is the evidence here.
                // Only a tree that is actually there counts: a container without a tree handle
                // has no state to consult, which is not evidence that it holds the parent.
                let held_by_a_tree = || {
                    trees
                        .get(&op.container)
                        .and_then(Option::as_ref)
                        .is_some_and(|tree| tree.contains(parent))
                };
                if !known_before && !held_by_a_tree() {
                    return Err(refusal(TREE_PARENT_MISSING_REASON));
                }
                if !holds(&op.container, parent) {
                    if moved_in || created_in(doc, &op.container, parent) {
                        vanished = true;
                    } else {
                        return Err(refusal(TREE_PARENT_MISSING_REASON));
                    }
                }
            }
        }
        if vanished {
            return Err(refusal(TREE_PARENT_CYCLE_REASON));
        }
        // Every other target must be held. A new node created once by the update is placed below
        // its create's parent, which is a held node, the root, or a node this pass reads itself.
        for op in &self.ops {
            let new_node = op.kind == Kind::Create
                && touched.get(&(&op.container, op.target)) == Some(&1)
                && !before.includes_id(ID::new(op.target.peer, op.target.counter));
            if !new_node && !holds(&op.container, op.target) {
                return Err(refusal(TREE_PARENT_CYCLE_REASON));
            }
        }
        Ok(())
    }
}

/// The host's check of the document a worker returned.
///
/// Scans the ops of `doc` that are not in `before` (the op log version of the base the worker was
/// given) with the rules of this module. A wrong worker that accepted an update the window refuses
/// is refused here.
///
/// # Errors
/// `tree_parent_missing`, `tree_parent_cycle`, or an update whose ops cannot all be read.
pub fn refuse_unresolved_tree_parents(doc: &LoroDoc, before: &VersionVector) -> Result<(), CollabError> {
    collect_refs(doc, before)?.verdict(doc, before)
}

fn collect_refs(doc: &LoroDoc, before: &VersionVector) -> Result<TreeRefs, CollabError> {
    let mut refs = TreeRefs::default();
    crate::floor_guard::scan_imported_ops_visiting(doc, before, true, &mut |scanned| match scanned {
        crate::floor_guard::Scanned::Change(change) => refs.visit_change(change),
        crate::floor_guard::Scanned::Op(peer, op, _) => refs.visit(peer, op),
    })?;
    Ok(refs)
}

/// The host's check of the document a worker returned, for a base given as snapshot bytes: the
/// base's version is read from the blob header, so the base is not loaded.
///
/// The worker imported the update with the patched library, which refuses a placement that is
/// cyclic in its author's version (`OpLog::validate_tree_edge`), so that check is not repeated
/// here: the host re-reads only what does not need the base, rules 1-3 and the nodes a snapshot
/// reload dropped.
///
/// # Errors
/// `tree_parent_missing`, `tree_parent_cycle`, or a header that cannot be read.
pub fn refuse_unresolved_tree_parents_over(doc: &LoroDoc, base_snapshot: &[u8]) -> Result<(), CollabError> {
    let meta = LoroDoc::decode_import_blob_meta(base_snapshot, false).map_err(|e| CollabError::DecodeFailed {
        input: "snapshot",
        reason: e.to_string(),
    })?;
    refuse_unresolved_tree_parents(doc, &meta.partial_end_vv)
}

/// Re-imports the operations of `doc` that `base` lacks into `base`, so the library checks every
/// one of them. With an empty `base` it validates a whole package history, including the
/// operations an uploaded snapshot carries (loading a snapshot does not check its history).
pub(crate) fn validate_updates(doc: &LoroDoc, base: &LoroDoc) -> Result<(), CollabError> {
    let updates = doc
        .export(loro::ExportMode::updates(&base.oplog_vv()))
        .map_err(|e| CollabError::OperationFailed { reason: e.to_string() })?;
    let status = base.import(&updates).map_err(|e| import_error(&e, "update"))?;
    if status.pending.is_some() || base.oplog_vv() != doc.oplog_vv() {
        return Err(CollabError::CausalDependencyMissing);
    }
    Ok(())
}

pub(crate) fn import_error(error: &loro::LoroError, input: &'static str) -> CollabError {
    if matches!(error, loro::LoroError::DecodeError(reason)
        if reason.starts_with("Tree op ") && reason.ends_with(" would create a parent cycle in its causal history"))
    {
        return refusal(TREE_PARENT_CYCLE_REASON);
    }
    CollabError::DecodeFailed {
        input,
        reason: error.to_string(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
mod tests {
    use crate::LoroCollabEngine;
    use crate::engine::CollabEngine;

    #[test]
    fn maps_only_the_library_tree_cycle_decode_error_to_the_typed_refusal() {
        let cycle =
            loro::LoroError::DecodeError("Tree op 1@2 would create a parent cycle in its causal history".into());
        assert!(
            matches!(super::import_error(&cycle, "update"),
            crate::CollabError::OperationFailed { reason } if reason == super::TREE_PARENT_CYCLE_REASON),
            "library cycle refusals must retain the public reason"
        );
        let unrelated = loro::LoroError::DecodeError("invalid update header".into());
        assert!(
            matches!(
                super::import_error(&unrelated, "snapshot"),
                crate::CollabError::DecodeFailed { input: "snapshot", .. }
            ),
            "other decoder errors must retain their input kind"
        );
    }

    /// The restored-parent exception needs a tree that holds the parent: a parent whose id is not
    /// in the history, named in a container without a tree handle, is still refused.
    #[test]
    fn a_parent_outside_the_history_in_a_container_without_a_tree_is_missing() {
        let doc = loro::LoroDoc::new();
        let refs = super::TreeRefs {
            ops: vec![super::TreeOp {
                container: loro::ContainerID::new_normal(loro::ID::new(5, 0), loro::ContainerType::Tree),
                target: loro::TreeID::new(1, 0),
                parent: Some(loro::TreeID::new(99, 5)),
                kind: super::Kind::Create,
                position: (0, 1),
            }],
            ..super::TreeRefs::default()
        };
        assert!(
            matches!(
                refs.verdict(&doc, &loro::VersionVector::default()),
                Err(crate::error::CollabError::OperationFailed { reason }) if reason == super::TREE_PARENT_MISSING_REASON
            ),
            "no tree handle is no evidence of the parent"
        );
    }

    fn snapshots(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                snapshots(&path, out);
            } else if path.extension().is_some_and(|e| e == "snapshot") {
                out.push(path);
            }
        }
    }

    /// The history of every snapshot a real client library produced (undo, redo, paste, cut,
    /// split) passes the rules: nothing a client authors is refused. The one fixture that records
    /// a dangling reference is a block reference of the projection, not a tree parent.
    #[test]
    fn the_history_of_every_client_fixture_is_accepted() {
        let mut files = Vec::new();
        snapshots(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
            &mut files,
        );
        assert!(files.len() > 20, "{} fixtures", files.len());
        for file in files {
            let engine = LoroCollabEngine::load(&std::fs::read(&file).unwrap()).unwrap();
            let verdict = engine.refuse_unresolved_tree_parents_in_history();
            assert!(verdict.is_ok(), "{}: {verdict:?}", file.display());
        }
    }

    /// The base's version in the blob header of a snapshot is the version of the document the
    /// snapshot loads to (the host relies on it).
    #[test]
    fn the_snapshot_header_names_the_version_of_the_document() {
        let mut engine = LoroCollabEngine::new_empty(5);
        engine
            .apply_content_operation(&crate::operation::Operation::CreateNode {
                id: "a".into(),
                parent: None,
                index: 0,
                kind: crate::operation::NodeKind::NavigatorNode,
            })
            .unwrap();
        let snapshot = engine.export_snapshot().unwrap();
        let meta = loro::LoroDoc::decode_import_blob_meta(&snapshot, false).unwrap();
        assert_eq!(meta.partial_end_vv, engine.doc().oplog_vv());
    }
}
