//! Regression tests for the third adversarial review of the incremental write window.
//!
//! Like the round-two tests, every test builds its input from raw documents and hand-encoded
//! updates, runs the window as the worker does and compares it with `next`, with a fresh load of the
//! accepted document and with the host's oracle (see `window_round2_tests`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stdout,
    clippy::similar_names
)]

use std::sync::Arc;

use loro::{
    Container, ContainerID, ContainerType, LoroDoc, LoroText, LoroTree, TreeID, TreeParentId, ValueOrContainer,
};

use super::hand_encoded::{accepted, frontier_strings, raw_edit, rewrite_deps, set_node};
use super::window_fixtures::{Case, FactsFrom};
use super::window_round2_tests::{flat_page_of, grow_by, judge};
use super::{CollabEngine, LoroCollabEngine};
use crate::facts::BaseFacts;

fn create_node(engine: &mut LoroCollabEngine, id: &str, parent: Option<&str>) {
    engine
        .apply_content_operation(&crate::operation::Operation::CreateNode {
            id: id.into(),
            parent: parent.map(Into::into),
            index: 0,
            kind: crate::operation::NodeKind::NavigatorNode,
        })
        .unwrap();
}

fn deps_of(snapshot: &[u8]) -> Vec<String> {
    let doc = LoroDoc::new();
    doc.import(snapshot).unwrap();
    frontier_strings(&doc)
}

fn json_of(doc: &LoroDoc, from: &loro::VersionVector) -> serde_json::Value {
    serde_json::to_value(
        doc.export_json_updates_without_peer_compression(from, &doc.oplog_vv())
            .unwrap(),
    )
    .unwrap()
}

/// Like `rewrite_deps`, but a change that depends on an earlier change of the same `peer` keeps
/// that dependency.
fn rewrite_first_deps(
    base: &[u8],
    author: &LoroDoc,
    from: &loro::VersionVector,
    deps: &[String],
    peer: u64,
) -> Vec<u8> {
    use serde_json::Value;
    let mut json = json_of(author, from);
    let own = format!("@{peer}");
    for change in json["changes"].as_array_mut().unwrap() {
        let kept: Vec<Value> = change["deps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d.as_str().is_some_and(|d| d.ends_with(&own)))
            .cloned()
            .collect();
        change["deps"] = if kept.is_empty() {
            Value::from(deps.iter().map(|d| Value::String(d.clone())).collect::<Vec<_>>())
        } else {
            Value::from(kept)
        };
    }
    let doc = LoroDoc::new();
    doc.import(base).unwrap();
    let before = doc.oplog_vv();
    doc.import_json_updates(serde_json::to_string(&json).unwrap()).unwrap();
    doc.export(loro::ExportMode::updates(&before)).unwrap()
}

// ---------------------------------------------------------------------------------------------
// R3-1: a path through a second tree node under the engine tree
// ---------------------------------------------------------------------------------------------

const PX: u64 = 5_252;

/// A page whose live engine node `j` has its metadata map registered under a child tree nested in
/// the metadata of another engine node `n` (round two's trick, one level deeper). Returns the
/// base, `j`, the base before the nesting, and `anchor`.
fn nested_meta_base() -> (Vec<u8>, TreeID, Vec<u8>, TreeID) {
    let mut engine = LoroCollabEngine::new_empty(41);
    create_node(&mut engine, "anchor", None);
    create_node(&mut engine, "n", Some("anchor"));
    let anchor = *engine.id_to_tree.get("anchor").unwrap();
    let n = *engine.id_to_tree.get("n").unwrap();
    let base0 = engine.export_snapshot().unwrap();
    let a = raw_edit(&base0, PX, |raw| {
        let sub = raw
            .get_tree("tree")
            .get_meta(n)
            .unwrap()
            .insert_container("sub", LoroTree::new())
            .unwrap();
        sub.enable_fractional_index(0);
        let j = sub.create(TreeParentId::Root).unwrap();
        assert_eq!(j, TreeID::new(PX, 1));
    });
    let base1 = accepted(&base0, &a);
    let author = scratch_author(&base0, anchor, false);
    let j = TreeID::new(PX, 1);
    author.set_peer_id(99).unwrap();
    let from = author.oplog_vv();
    author.get_tree("tree").mov(j, TreeParentId::Node(anchor)).unwrap();
    set_node(&author, j, "j", "collection_field");
    author.commit();
    let mov = rewrite_deps(&base1, &author, &from, &deps_of(&base1));
    let base2 = accepted(&base1, &mov).as_ref().clone();
    (base2, j, base0, anchor)
}

/// An author holding `base0` plus `j = (PX, 1)` as a node of the engine tree (under `anchor` when
/// `under`, a root otherwise), so that the library lets it write `j`'s metadata.
fn scratch_author(base0: &[u8], anchor: TreeID, under: bool) -> LoroDoc {
    let author = LoroDoc::new();
    author.import(base0).unwrap();
    author.set_peer_id(PX).unwrap();
    author.get_map("scratch").insert("x", 1).unwrap();
    author.commit();
    let tree = author.get_tree("tree");
    tree.enable_fractional_index(0);
    let parent = if under {
        TreeParentId::Node(anchor)
    } else {
        TreeParentId::Root
    };
    assert_eq!(tree.create(parent).unwrap(), TreeID::new(PX, 1));
    author.commit();
    author
}

#[test]
fn r3_1_kind_change_on_a_node_whose_meta_is_nested_under_another_node_is_not_decided_incrementally() {
    let (base, j, base0, anchor) = nested_meta_base();
    // The nesting is real: the path of `j`'s metadata map runs through the other node first.
    let engine = LoroCollabEngine::load(&base).unwrap();
    let path = engine
        .doc()
        .get_path_to_container(&ContainerID::new_normal(j.id(), ContainerType::Map))
        .unwrap();
    println!("{path:?}");
    let author = scratch_author(&base0, anchor, true);
    author.set_peer_id(779).unwrap();
    let from = author.oplog_vv();
    author
        .get_tree("tree")
        .get_meta(j)
        .unwrap()
        .insert("kind", "navigator_node")
        .unwrap();
    author.commit();
    let update = rewrite_first_deps(&base, &author, &from, &deps_of(&base), 779);
    let judged = judge(&base, &update);
    println!("{judged:?}");
    judged.assert_sound("nested kind change");
    assert!(!judged.incremental, "{judged:?}");
}

#[test]
fn r3_1_text_over_the_block_limit_on_a_node_whose_meta_is_nested_is_refused() {
    let (base, j, base0, anchor) = nested_meta_base();
    let author = scratch_author(&base0, anchor, true);
    let deliver = |target: &[u8], peer: u64, edit: &dyn Fn(&LoroDoc)| {
        author.set_peer_id(peer).unwrap();
        let from = author.oplog_vv();
        edit(&author);
        author.commit();
        rewrite_first_deps(target, &author, &from, &deps_of(target), peer)
    };
    let grow = deliver(&base, 600, &|a: &LoroDoc| {
        let meta = a.get_tree("tree").get_meta(j).unwrap();
        meta.insert_container("text", LoroText::new())
            .unwrap()
            .insert(0, &"t".repeat(60_000))
            .unwrap();
    });
    let base = accepted(&base, &grow).as_ref().clone();
    assert!(BaseFacts::compute(&LoroCollabEngine::load(&base).unwrap()).is_some());
    let update = deliver(&base, 779, &|a: &LoroDoc| {
        let meta = a.get_tree("tree").get_meta(j).unwrap();
        let Some(ValueOrContainer::Container(Container::Text(text))) = meta.get("text") else {
            panic!()
        };
        text.insert(0, &"u".repeat(50_000)).unwrap();
    });
    let judged = judge(&base, &update);
    println!("{judged:?}");
    assert!(
        judged.next.as_ref().is_err_and(|e| e.contains("text_block_chars")),
        "{judged:?}"
    );
    judged.assert_sound("nested text over the limit");
    assert!(!judged.incremental, "{judged:?}");
}

// ---------------------------------------------------------------------------------------------
// The corpus extension
// ---------------------------------------------------------------------------------------------

fn case(label: String, kind: &'static str, base: &[u8], update: Vec<u8>) -> Case {
    Case {
        label,
        family: "round3",
        kind,
        base: Arc::new(base.to_vec()),
        update,
        expect: None,
        facts: FactsFrom::Base,
    }
}

/// An edit of a document.
type Edit<'a> = dyn Fn(&LoroDoc) + 'a;

fn nested_meta_cases(scale: u64) -> Vec<Case> {
    let (base, j, base0, anchor) = nested_meta_base();
    let mut cases = Vec::new();
    for k in 0..scale {
        let peer = 9_500 + k;
        let edits: [(&'static str, &Edit<'_>); 3] = [
            ("nested_kind", &|a: &LoroDoc| {
                a.get_tree("tree")
                    .get_meta(j)
                    .unwrap()
                    .insert("kind", "navigator_node")
                    .unwrap();
            }),
            ("nested_property", &|a: &LoroDoc| {
                a.get_tree("tree")
                    .get_meta(j)
                    .unwrap()
                    .insert("prop:note", "x")
                    .unwrap();
            }),
            ("nested_text", &|a: &LoroDoc| {
                a.get_tree("tree")
                    .get_meta(j)
                    .unwrap()
                    .insert_container("text", LoroText::new())
                    .unwrap()
                    .insert(0, &"t".repeat(50))
                    .unwrap();
            }),
        ];
        for (offset, (kind, edit)) in (0u64..).zip(edits) {
            let author = scratch_author(&base0, anchor, true);
            author.set_peer_id(peer + offset * 100).unwrap();
            let from = author.oplog_vv();
            edit(&author);
            author.commit();
            let update = rewrite_first_deps(&base, &author, &from, &deps_of(&base), peer + offset * 100);
            cases.push(case(format!("round3/{kind}/{k}"), kind, &base, update));
        }
    }
    cases
}

// ---------------------------------------------------------------------------------------------
// R3-4: the incremental window is O(created nodes)
// ---------------------------------------------------------------------------------------------

/// A legacy page with `unnamed` tree nodes that have no logical id, 1,000 per update.
fn unnamed_page(unnamed: usize) -> Vec<u8> {
    let mut engine = LoroCollabEngine::new_empty(51);
    create_node(&mut engine, "anchor", None);
    let mut base = engine.export_snapshot().unwrap();
    let mut left = unnamed;
    let mut peer = 52_000;
    while left > 0 {
        let step = left.min(1_000);
        base = accepted(
            &base,
            &raw_edit(&base, peer, |raw| {
                let tree = raw.get_tree("tree");
                tree.enable_fractional_index(0);
                for _ in 0..step {
                    tree.create(TreeParentId::Root).unwrap();
                }
            }),
        )
        .as_ref()
        .clone();
        left -= step;
        peer += 1;
    }
    base
}

#[test]
fn r3_4_an_incremental_window_does_not_read_the_unnamed_nodes_of_the_page() {
    let mut reads = Vec::new();
    for unnamed in [500usize, 2_000, 4_000] {
        let base = unnamed_page(unnamed);
        let update = raw_edit(&base, 53_000, |raw| {
            let tree = raw.get_tree("tree");
            tree.enable_fractional_index(0);
            let n = tree.create(TreeParentId::Root).unwrap();
            set_node(raw, n, "fresh", "navigator_node");
        });
        let mut engine = LoroCollabEngine::load(&base).unwrap();
        engine.prewarm_for_writes();
        let facts = BaseFacts::compute(&engine);
        assert!(facts.is_some());
        crate::walk_counter::reset();
        let accepted = crate::window_check::run_window(&mut engine, facts.as_ref(), &update, &mut |_| {}).unwrap();
        assert!(accepted.report.is_some(), "{accepted:?}");
        reads.push(crate::walk_counter::id_reads());
        judge(&base, &update).assert_sound("one create on a page of unnamed nodes");
    }
    println!("id reads for 500, 2,000 and 4,000 unnamed nodes: {reads:?}");
    assert_eq!(reads, [1, 1, 1], "the window reads the created node only");
}

// ---------------------------------------------------------------------------------------------
// R3-3: a write that rewrites the logical id of an existing node
// ---------------------------------------------------------------------------------------------

/// Two chains: `a0 .. a20` (depth 20) and `b0 .. b30` (depth 30), all navigators.
fn two_chains() -> Vec<u8> {
    let mut engine = LoroCollabEngine::new_empty(81);
    for (name, length) in [("a", 21), ("b", 31)] {
        for index in 0..length {
            create_node(
                &mut engine,
                &format!("{name}{index}"),
                (index > 0).then(|| format!("{name}{}", index - 1)).as_deref(),
            );
        }
    }
    engine.export_snapshot().unwrap()
}

fn rename_to(base: &[u8], node: &str, value: &str) -> Vec<u8> {
    let node = super::hand_encoded::tree_id_of(base, node);
    raw_edit(base, 8_100, |raw| {
        raw.get_tree("tree")
            .get_meta(node)
            .unwrap()
            .insert("logical_id", value)
            .unwrap();
    })
}

/// Setting `b30`'s id to the id of a shallow node: the worker's stale caches keep the old id and
/// accept, while the host's fresh load keeps one of the two nodes with the duplicate id and, for
/// some targets, reads `b30`'s children at the shallow node's depth (`tree_depth`).
#[test]
fn r3_3_an_existing_nodes_logical_id_is_never_rewritten_inside_the_window() {
    let base = two_chains();
    let mut over_the_limit_for_a_fresh_load = 0;
    for target in 1..=10 {
        let update = rename_to(&base, "b30", &format!("a{target}"));
        // With the switch off (no facts) the window is `next`'s: it accepts.
        let mut plain = LoroCollabEngine::load(&base).unwrap();
        plain.prewarm_for_writes();
        let next = crate::window_check::run_window(&mut plain, None, &update, &mut |_| {});
        assert!(next.is_ok(), "a{target}: {next:?}");
        over_the_limit_for_a_fresh_load += usize::from(plain.fresh_load_decision().is_err());
        // With facts the write is refused, as a plain refusal and before the host.
        let mut engine = LoroCollabEngine::load(&base).unwrap();
        engine.prewarm_for_writes();
        let facts = BaseFacts::compute(&engine);
        assert!(facts.is_some());
        let refused = crate::window_check::run_window(&mut engine, facts.as_ref(), &update, &mut |_| {});
        assert_eq!(
            refused.as_ref().err(),
            Some(&crate::error::CollabError::OperationFailed {
                reason: "logical_id_rewritten".into()
            }),
            "a{target}: {refused:?}"
        );
    }
    println!("fresh loads over the limit: {over_the_limit_for_a_fresh_load} of 10");
    assert!(
        over_the_limit_for_a_fresh_load >= 1,
        "the hole of `next` exists for at least one target"
    );
}

/// A node that the same update creates may be named, and a block map with a key of that name is
/// not a tree node's metadata.
#[test]
fn r3_3_naming_a_node_the_update_creates_is_not_a_rewrite() {
    let base = two_chains();
    let update = raw_edit(&base, 8_101, |raw| {
        let tree = raw.get_tree("tree");
        tree.enable_fractional_index(0);
        let n = tree.create(TreeParentId::Root).unwrap();
        set_node(raw, n, "brand_new", "navigator_node");
    });
    let judged = judge(&base, &update);
    judged.assert_sound("a create with a name");
    assert!(judged.incremental, "{judged:?}");
}

// ---------------------------------------------------------------------------------------------
// R3-2: the work budget charges the payload of a value
// ---------------------------------------------------------------------------------------------

fn block_attributes(raw: &LoroDoc, index: usize) -> loro::LoroMap {
    let list = super::floor_equivalence_tests::children(raw);
    let Some(ValueOrContainer::Container(Container::Map(block))) = list.get(index) else {
        panic!()
    };
    match block.get("attributes") {
        Some(ValueOrContainer::Container(Container::Map(attributes))) => attributes,
        _ => block.insert_container("attributes", loro::LoroMap::new()).unwrap(),
    }
}

/// Each write puts one value of about 64 KB into the `attributes` of some block: a list of 20,000
/// small integers. Without a charge for the payload each write adds two items and the page grows
/// without a work bound (each write is decided incrementally and the payload is re-read by every
/// full projection and by the host).
#[test]
fn r3_2_a_list_value_in_block_attributes_cannot_grow_a_flat_page_without_a_bound() {
    let (incremental, first_fallback, base) = grow_by(flat_page_of(400), 40, &|raw, write| {
        let values: Vec<i64> = (0..20_000).map(|i| i % 7).collect();
        block_attributes(raw, usize::try_from(write).unwrap() % 400)
            .insert(&format!("p{write}"), values)
            .unwrap();
    });
    println!("list values: {incremental} incremental writes, then {first_fallback:?}");
    assert!(incremental >= 1);
    assert_eq!(first_fallback.as_deref(), Some("WorkBudget"));
    assert!(incremental <= 12, "{incremental} writes of 160 KB of payload each");
    assert!(BaseFacts::compute(&LoroCollabEngine::load(&base).unwrap()).is_none());
}

/// The same with a 60,000-character string per write.
#[test]
fn r3_2_a_string_value_in_block_attributes_cannot_grow_a_flat_page_without_a_bound() {
    let (incremental, first_fallback, base) = grow_by(flat_page_of(400), 60, &|raw, write| {
        block_attributes(raw, usize::try_from(write).unwrap() % 400)
            .insert(&format!("p{write}"), "s".repeat(60_000))
            .unwrap();
    });
    println!("string values: {incremental} incremental writes, then {first_fallback:?}");
    assert!(incremental >= 1);
    assert_eq!(first_fallback.as_deref(), Some("WorkBudget"));
    assert!(incremental <= 30, "{incremental} writes of 60 KB each");
    assert!(BaseFacts::compute(&LoroCollabEngine::load(&base).unwrap()).is_none());
}

/// A nested value counts all of its payload: maps of lists of strings.
#[test]
fn r3_2_a_nested_value_in_block_attributes_is_charged_by_its_payload() {
    let (incremental, first_fallback, _) = grow_by(flat_page_of(400), 60, &|raw, write| {
        let mut entries = std::collections::HashMap::new();
        for key in 0..40 {
            let strings: Vec<String> = (0..10).map(|_| "n".repeat(150)).collect();
            entries.insert(format!("k{key}"), loro::LoroValue::from(strings));
        }
        block_attributes(raw, usize::try_from(write).unwrap() % 400)
            .insert(&format!("p{write}"), loro::LoroValue::from(entries))
            .unwrap();
    });
    println!("nested values: {incremental} incremental writes, then {first_fallback:?}");
    assert_eq!(first_fallback.as_deref(), Some("WorkBudget"));
    assert!(incremental <= 30, "{incremental} writes of 60 KB each");
}

/// `prop:*` strings on a legacy node, which the projection clones for every node.
#[test]
fn r3_2_property_strings_on_a_legacy_node_cannot_grow_a_page_without_a_bound() {
    let mut engine = LoroCollabEngine::new_empty(63);
    create_node(&mut engine, "anchor", None);
    let anchor = *engine.id_to_tree.get("anchor").unwrap();
    let (incremental, first_fallback, _) = grow_by(engine.export_snapshot().unwrap(), 60, &|raw, write| {
        let meta = raw.get_tree("tree").get_meta(anchor).unwrap();
        meta.insert(&format!("prop:big{write}"), "s".repeat(60_000)).unwrap();
    });
    println!("property strings: {incremental} incremental writes, then {first_fallback:?}");
    assert!(incremental >= 1);
    assert_eq!(first_fallback.as_deref(), Some("WorkBudget"));
    assert!(incremental <= 30, "{incremental} writes of 60 KB each");
}

/// The items an update adds to a page never exceed the bound the window keeps (the sum of
/// `work::op_work` over its ops): on every shape of this round and the earlier growth shapes.
#[test]
fn r3_2_the_bound_on_the_items_an_update_adds_holds() {
    let page = flat_page_of(400);
    let shapes: Vec<(&str, Box<Edit>)> = vec![
        (
            "list",
            Box::new(|raw: &LoroDoc| {
                let values: Vec<i64> = (0..5_000).collect();
                block_attributes(raw, 3).insert("p", values).unwrap();
            }),
        ),
        (
            "string",
            Box::new(|raw: &LoroDoc| {
                block_attributes(raw, 4).insert("p", "s".repeat(10_000)).unwrap();
            }),
        ),
        (
            "many small keys",
            Box::new(|raw: &LoroDoc| {
                let attributes = block_attributes(raw, 5);
                for i in 0..3_000 {
                    attributes.insert(&format!("k{i}"), i64::from(i)).unwrap();
                }
            }),
        ),
        (
            "overwrite",
            Box::new(|raw: &LoroDoc| {
                let attributes = block_attributes(raw, 6);
                for i in 0..200 {
                    attributes.insert("same", "x".repeat(100 + i)).unwrap();
                }
            }),
        ),
        (
            "text and blocks",
            Box::new(|raw: &LoroDoc| {
                let list = super::floor_equivalence_tests::children(raw);
                for i in 0..30 {
                    let block = list.insert_container(list.len(), loro::LoroMap::new()).unwrap();
                    block.insert("nodeName", "paragraph").unwrap();
                    block
                        .insert_container("children", loro::LoroList::new())
                        .unwrap()
                        .insert_container(0, LoroText::new())
                        .unwrap()
                        .insert(0, &format!("block {i} {}", "w".repeat(600)))
                        .unwrap();
                }
            }),
        ),
    ];
    for (label, edit) in shapes {
        let update = raw_edit(&page, 61_000, |raw| edit(raw));
        let mut engine = LoroCollabEngine::load(&page).unwrap();
        let before = engine.projection_items(u64::MAX).unwrap().unwrap();
        let trace = engine.import_client_update_traced(&update, None).unwrap();
        let after = engine.projection_items(u64::MAX).unwrap().unwrap();
        let bound = trace.summary.work_added();
        println!("{label}: items {before} -> {after}, bound {bound}");
        assert!(after <= before + bound, "{label}: {after} > {before} + {bound}");
    }
}

// ---------------------------------------------------------------------------------------------
// R3-8: a create under a parent the document never had
// ---------------------------------------------------------------------------------------------

/// The rewrite of an existing node's logical id to the id of a shallow node of another chain: `next`
/// accepts it on stale caches, the host's fresh load refuses it for some targets. The worker with
/// facts refuses it; the switch-off test records the host's refusal for the rest.
fn id_rewrite_cases(scale: u64) -> Vec<Case> {
    let base = two_chains();
    let mut cases = Vec::new();
    for k in 0..scale {
        for target in 1..=10u64 {
            let update = raw_edit(&base, 9_800 + k * 20 + target, |raw| {
                let node = super::hand_encoded::tree_id_of(&base, "b30");
                raw.get_tree("tree")
                    .get_meta(node)
                    .unwrap()
                    .insert("logical_id", format!("a{target}").as_str())
                    .unwrap();
            });
            cases.push(case(
                format!("round3/id_rewrite/{k}/a{target}"),
                "id_rewrite_to_shallow",
                &base,
                update,
            ));
        }
    }
    cases
}

pub(super) fn round3_cases(scale: u64) -> Vec<Case> {
    let mut cases = nested_meta_cases(scale);
    cases.extend(id_rewrite_cases(scale));
    cases
}

/// A page with one node `anchor`, and the peer id of its head.
fn anchored_base() -> (Vec<u8>, TreeID) {
    let mut engine = LoroCollabEngine::new_empty(91);
    create_node(&mut engine, "anchor", None);
    let anchor = *engine.id_to_tree.get("anchor").unwrap();
    (engine.export_snapshot().unwrap(), anchor)
}

/// The update of `peer` on top of `base`: `build` authors it with the API, `mutate` rewrites its
/// ops (hand-encoding what the API refuses to author).
fn hostile_update(
    base: &[u8],
    peer: u64,
    build: impl FnOnce(&LoroDoc),
    mutate: impl FnOnce(&mut serde_json::Value),
) -> Result<Vec<u8>, loro::LoroError> {
    let author = LoroDoc::new();
    author.import(base).unwrap();
    author.set_peer_id(peer).unwrap();
    let from = author.oplog_vv();
    author.get_tree("tree").enable_fractional_index(0);
    build(&author);
    author.commit();
    let mut json = json_of(&author, &from);
    mutate(&mut json);
    let doc = LoroDoc::new();
    doc.import(base).unwrap();
    let before = doc.oplog_vv();
    if let Err(error) = doc.import_json_updates(serde_json::to_string(&json).expect("test: fixture JSON")) {
        assert_eq!(doc.oplog_vv(), before, "a refused tree import advanced the history");
        return Err(error);
    }
    Ok(doc
        .export(loro::ExportMode::updates(&before))
        .expect("test: an accepted fixture exports"))
}

/// The library's own import refuses `update` (the encoder of a refused update cannot even produce
/// its bytes), rolls the document back, and the refusal reaches every path as `reason`: the
/// decoder error that the window, the host's package check and the client entry all map with
/// `tree_refs::import_error`.
fn assert_refused_at_import(label: &str, update: &Result<Vec<u8>, loro::LoroError>, message: &str, reason: &str) {
    let Err(error) = update else {
        panic!("{label}: the library accepted the update");
    };
    assert!(
        matches!(error, loro::LoroError::DecodeError(text) if text.contains(message)),
        "{label}: expected the library's refusal '{message}', got {error:?}"
    );
    let mapped = crate::tree_refs::import_error(error, "update");
    let refused = match &mapped {
        crate::CollabError::OperationFailed { reason } => reason.as_str(),
        crate::CollabError::DecodeFailed { .. } => "decode_failed",
        _ => "other",
    };
    assert_eq!(refused, reason, "{label}: the typed refusal: {mapped:?}");
}

/// Rewrites the parent of every op of `kind` ("create" or "move").
fn set_parent(json: &mut serde_json::Value, kind: &str, parent: &str) {
    let mut rewritten = 0;
    for change in json["changes"].as_array_mut().unwrap() {
        for op in change["ops"].as_array_mut().unwrap() {
            if op["content"]["type"] == kind {
                op["content"]["parent"] = serde_json::Value::String(parent.to_owned());
                rewritten += 1;
            }
        }
    }
    assert!(rewritten > 0, "no {kind} op to rewrite");
}

fn assert_accepted_everywhere(label: &str, base: &[u8], update: &[u8]) {
    let judged = judge(base, update);
    assert_eq!(judged.tree_reference, None, "{label}: {judged:?}");
    judged.assert_sound(label);
    assert!(judged.window.is_ok(), "{label}: {judged:?}");
    let mut engine = LoroCollabEngine::load(base).unwrap();
    let before = engine.doc().oplog_vv();
    engine.import_update(update).unwrap();
    crate::tree_refs::refuse_unresolved_tree_parents(engine.doc(), &before).expect(label);
}

/// The library's refusal of a parent outside the op's causal history.
const MISSING_IN_HISTORY: &str = "which is not in the tree's causal history";

/// The create of a node under a parent the base never had, by the head's own peer and by a new
/// peer, with and without a logical id: the update the report verified crashes a subscribed
/// client. Refused as `tree_parent_missing` by every path.
#[test]
fn r3_8_a_create_under_a_missing_parent_is_refused() {
    for named in [true, false] {
        for peer in [91, 9_100] {
            let (base, anchor) = anchored_base();
            let update = hostile_update(
                &base,
                peer,
                |author| {
                    let n = author.get_tree("tree").create(TreeParentId::Node(anchor)).unwrap();
                    if named {
                        set_node(author, n, "orphan", "navigator_node");
                    }
                },
                |json| set_parent(json, "create", "5@9999"),
            );
            assert_refused_at_import(
                &format!("named={named} peer={peer}"),
                &update,
                "which is not in the tree's causal history",
                "decode_failed",
            );
        }
    }
}

/// The other shapes of the same family, each of which panics a subscribed client (probed with
/// `loro-crdt` 1.18 while the check was written; `frontend/tests/flow-dangling-parent.test.ts` keeps
/// the create under a missing parent as the client's regression).
#[test]
fn r3_8_the_related_shapes_are_refused() {
    let (base, anchor) = anchored_base();
    // A forward reference: the parent is created by a later op of the same change.
    let update = hostile_update(
        &base,
        91,
        |author| {
            let tree = author.get_tree("tree");
            tree.create(TreeParentId::Node(anchor)).unwrap();
            tree.create(TreeParentId::Node(anchor)).unwrap();
        },
        |json| {
            let ops = json["changes"][0]["ops"].as_array_mut().unwrap();
            let later = ops[1]["content"]["target"].clone();
            ops[0]["content"]["parent"] = later;
        },
    );
    assert_refused_at_import("forward reference", &update, MISSING_IN_HISTORY, "decode_failed");
    // A node that is its own parent.
    let update = hostile_update(
        &base,
        91,
        |author| {
            author.get_tree("tree").create(TreeParentId::Node(anchor)).unwrap();
        },
        |json| {
            let op = &mut json["changes"][0]["ops"][0];
            op["content"]["parent"] = op["content"]["target"].clone();
        },
    );
    assert_refused_at_import("self parent", &update, MISSING_IN_HISTORY, "decode_failed");
    // A move of an existing node to a missing parent, and of a new node.
    let update = hostile_update(
        &base,
        91,
        |author| {
            let tree = author.get_tree("tree");
            let n = tree.create(TreeParentId::Node(anchor)).unwrap();
            author.commit();
            let m = tree.create(TreeParentId::Node(anchor)).unwrap();
            author.commit();
            tree.mov(m, TreeParentId::Node(n)).unwrap();
        },
        |json| set_parent(json, "move", "7@9999"),
    );
    assert_refused_at_import("move to a missing parent", &update, MISSING_IN_HISTORY, "decode_failed");
    // A parent in another tree of the same document: a node created in a second root tree, named
    // as the parent of a node of the engine tree.
    let update = hostile_update(
        &base,
        91,
        |author| {
            let other = author.get_tree("other_tree");
            other.enable_fractional_index(0);
            other.create(TreeParentId::Root).unwrap();
            author.commit();
            author.get_tree("tree").create(TreeParentId::Node(anchor)).unwrap();
        },
        |json| {
            let mut creates = Vec::new();
            for change in json["changes"].as_array().unwrap() {
                for op in change["ops"].as_array().unwrap() {
                    if op["content"]["type"] == "create" {
                        creates.push(op["content"]["target"].clone());
                    }
                }
            }
            let mut seen = 0;
            for change in json["changes"].as_array_mut().unwrap() {
                for op in change["ops"].as_array_mut().unwrap() {
                    if op["content"]["type"] == "create" {
                        if seen == 1 {
                            op["content"]["parent"] = creates[0].clone();
                        }
                        seen += 1;
                    }
                }
            }
        },
    );
    assert_refused_at_import("parent in another tree", &update, MISSING_IN_HISTORY, "decode_failed");
    // A dangling node in a tree the engine does not read at all.
    let update = hostile_update(
        &base,
        91,
        |author| {
            let fresh = author.get_tree("fresh_tree");
            fresh.enable_fractional_index(0);
            let x = fresh.create(TreeParentId::Root).unwrap();
            fresh.create(TreeParentId::Node(x)).unwrap();
        },
        |json| {
            let mut first = true;
            for change in json["changes"].as_array_mut().unwrap() {
                for op in change["ops"].as_array_mut().unwrap() {
                    if op["content"]["type"] == "create" && op["content"]["parent"].is_string() {
                        if first {
                            op["content"]["parent"] = serde_json::Value::String("3@9999".into());
                        }
                        first = false;
                    }
                }
            }
        },
    );
    assert_refused_at_import(
        "dangling node in an unread tree",
        &update,
        MISSING_IN_HISTORY,
        "decode_failed",
    );
    // A move below the node's own descendant.
    let update = hostile_update(
        &base,
        91,
        |author| {
            let tree = author.get_tree("tree");
            let x = tree.create(TreeParentId::Node(anchor)).unwrap();
            let y = tree.create(TreeParentId::Node(x)).unwrap();
            let q = tree.create(TreeParentId::Node(anchor)).unwrap();
            author.commit();
            tree.mov(q, TreeParentId::Node(y)).unwrap();
            tree.mov(q, TreeParentId::Node(x)).unwrap();
        },
        |json| {
            let ops = json["changes"].as_array().unwrap().last().unwrap()["ops"].clone();
            let creates: Vec<_> = json["changes"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|c| c["ops"].as_array().unwrap().clone())
                .filter(|op| op["content"]["type"] == "create")
                .map(|op| op["content"]["target"].clone())
                .collect();
            let _ = ops;
            // The last move becomes: x under y (y is a child of x).
            let last = json["changes"].as_array_mut().unwrap().last_mut().unwrap();
            let moves = last["ops"].as_array_mut().unwrap();
            let target = moves.len() - 1;
            moves[target]["content"]["target"] = creates[0].clone();
            moves[target]["content"]["parent"] = creates[1].clone();
        },
    );
    // The library refuses it in the author's version and every path maps it to
    // `tree_parent_cycle`; the end-to-end paths run on stored bytes in
    // `r3_8_hostile_tree_moves_are_refused_on_every_path`.
    assert_refused_at_import(
        "move below a descendant",
        &update,
        "would create a parent cycle in its causal history",
        "tree_parent_cycle",
    );
}

/// A parent that exists is never refused: a deleted one (a child of a deleted parent is deleted
/// with it, which is not dangling), a parent a concurrent update deleted, a parent created earlier
/// in the same change, and a parent moved into the tree by an earlier op of the update.
#[test]
fn r3_8_deleted_and_concurrently_deleted_parents_are_not_dangling() {
    let (base, anchor) = anchored_base();
    // A deleted parent: delete a node in one update, create under it in the next.
    let first = hostile_update(
        &base,
        91,
        |author| {
            let tree = author.get_tree("tree");
            let n = tree.create(TreeParentId::Node(anchor)).unwrap();
            author.commit();
            tree.delete(n).unwrap();
        },
        |_| {},
    )
    .expect("test: causally valid tree history");
    assert_accepted_everywhere("delete", &base, &first);
    let deleted_base = accepted(&base, &first);
    let deleted = {
        let doc = LoroDoc::new();
        doc.import(&deleted_base).unwrap();
        let tree = doc.get_tree("tree");
        tree.nodes()
            .into_iter()
            .find(|n| tree.is_node_deleted(n).unwrap())
            .unwrap()
    };
    let under_deleted = hostile_update(
        &deleted_base,
        91,
        |author| {
            author.get_tree("tree").create(TreeParentId::Node(deleted)).unwrap();
        },
        |_| {},
    )
    .expect("test: causally valid tree history");
    assert_accepted_everywhere("create under a deleted parent", &deleted_base, &under_deleted);
    // The same on the state: the node is held by the tree and is deleted, not missing.
    let mut after = LoroCollabEngine::load(&deleted_base).unwrap();
    after.import_client_update(&under_deleted).unwrap();
    let tree = after.doc().get_tree("tree");
    let child = tree
        .nodes()
        .into_iter()
        .find(|n| n.peer == 91 && !tree.is_node_deleted(n).unwrap_or(false));
    assert!(child.is_none(), "a child of a deleted parent is deleted with it");
    assert!(tree.contains(deleted));
    // A concurrent delete: the client creates under a node on the version before the server
    // accepted the delete of that node.
    let mut engine = LoroCollabEngine::new_empty(91);
    create_node(&mut engine, "anchor", None);
    create_node(&mut engine, "victim", Some("anchor"));
    let base0 = engine.export_snapshot().unwrap();
    let victim = *engine.id_to_tree.get("victim").unwrap();
    let client = hostile_update(
        &base0,
        7_001,
        |author| {
            author.get_tree("tree").create(TreeParentId::Node(victim)).unwrap();
        },
        |_| {},
    )
    .expect("test: causally valid tree history");
    let server_delete = hostile_update(
        &base0,
        7_002,
        |author| {
            author.get_tree("tree").delete(victim).unwrap();
        },
        |_| {},
    )
    .expect("test: causally valid tree history");
    let base1 = accepted(&base0, &server_delete);
    assert_accepted_everywhere("concurrent delete of the parent", &base1, &client);
    // A parent created earlier in the same change, and a child created after a move that brought
    // its parent into the tree.
    let update = hostile_update(
        &base,
        91,
        |author| {
            let tree = author.get_tree("tree");
            let x = tree.create(TreeParentId::Node(anchor)).unwrap();
            tree.create(TreeParentId::Node(x)).unwrap();
        },
        |_| {},
    )
    .expect("test: causally valid tree history");
    assert_accepted_everywhere("parent created earlier", &base, &update);
}

/// The incremental check reads only what the update names: the number of tree ops and state
/// lookups of the check is the same on a page of 20 nodes and one of 2,000.
#[test]
fn r3_8_the_tree_check_does_not_read_the_document() {
    let measure = |nodes: usize| {
        let mut engine = LoroCollabEngine::new_empty(91);
        create_node(&mut engine, "anchor", None);
        for i in 0..nodes {
            create_node(&mut engine, &format!("n{i}"), Some("anchor"));
        }
        let anchor = *engine.id_to_tree.get("anchor").unwrap();
        let base = engine.export_snapshot().unwrap();
        let update = hostile_update(
            &base,
            91,
            |author| {
                let tree = author.get_tree("tree");
                let x = tree.create(TreeParentId::Node(anchor)).unwrap();
                tree.create(TreeParentId::Node(x)).unwrap();
                tree.create(TreeParentId::Node(anchor)).unwrap();
            },
            |_| {},
        )
        .expect("test: causally valid tree history");
        let mut engine = LoroCollabEngine::load(&base).unwrap();
        engine.prewarm_for_writes();
        let facts = BaseFacts::compute(&engine);
        crate::walk_counter::reset();
        crate::window_check::run_window(&mut engine, facts.as_ref(), &update, &mut |_| {}).unwrap();
        crate::walk_counter::tree_ref_counts()
    };
    let small = measure(20);
    let large = measure(2_000);
    assert_eq!(small, large, "the check's reads depend on the page");
    assert_eq!(small.0, 3, "three tree ops");
    assert!(small.1 <= 3, "at most one state lookup per op: {small:?}");
}

// Both moves were legal when authored. Merging them keeps one edge, and re-importing
// the package must reach that same decision using each author's causal history.
#[test]
fn sv14_concurrent_moves_survive_host_and_package_round_trip() {
    let (base, anchor) = anchored_base();
    let siblings = raw_edit(&base, 501, |doc| {
        let tree = doc.get_tree("tree");
        tree.create(anchor).expect("test: left child");
        tree.create(anchor).expect("test: right child");
    });
    let base = accepted(&base, &siblings);
    let seed = LoroCollabEngine::load(&base).expect("test: siblings");
    let [left, right] =
        <[TreeID; 2]>::try_from(seed.tree.children(anchor).expect("test: children")).expect("test: two siblings");
    let moves = [(501, left, right), (502, right, left)];
    let mut engine = seed;
    for (peer, target, parent) in moves {
        let update = raw_edit(&base, peer, |doc| {
            doc.get_tree("tree")
                .mov(target, parent)
                .expect("test: legal move on fork");
        });
        let before = engine.export_snapshot().expect("test: host base");
        engine.import_client_update(&update).expect("test: concurrent write");
        engine = LoroCollabEngine::load(&engine.export_snapshot().expect("test: candidate")).expect("test: reload");
        engine
            .refuse_unresolved_tree_parents_over(&before)
            .expect("test: host accepts concurrent write");
    }
    assert_ne!(
        engine.tree.parent(left) == Some(TreeParentId::Node(right)),
        engine.tree.parent(right) == Some(TreeParentId::Node(left)),
        "concurrent moves retain exactly one edge"
    );
    engine
        .refuse_unresolved_tree_parents_in_history()
        .expect("test: accepted concurrent edits survive package validation");
}

#[test]
fn sv14_delete_supersedes_a_move() {
    let (base, anchor) = anchored_base();
    let update = raw_edit(&base, 502, |doc| {
        let tree = doc.get_tree("tree");
        let a = tree.create(anchor).expect("test: create a");
        let b = tree.create(anchor).expect("test: create b");
        tree.mov(a, b).expect("test: move a");
        tree.delete(a).expect("test: delete a");
        tree.mov(b, a).expect("test: move b under retained a");
    });
    let mut engine = LoroCollabEngine::load(&base).expect("test: load base");
    crate::window_check::run_window(&mut engine, None, &update, &mut |_| {}).expect("test: window accepts delete");
    let host = LoroCollabEngine::load(&engine.export_snapshot().expect("test: candidate")).expect("test: reload");
    host.refuse_unresolved_tree_parents_over(&base)
        .expect("test: host accepts delete");
    host.refuse_unresolved_tree_parents_in_history()
        .expect("test: package accepts delete");
}

// Exported by Loro 1.18.0 at c3932870, copied verbatim from a164c1d3.
#[test]
fn sv14_honest_text_edit_on_legacy_snapshot_with_vanished_node() {
    let base = include_bytes!("fixtures/legacy_1_18/orphan_2.bin");
    let mut engine = LoroCollabEngine::load(base).expect("test: legacy snapshot");
    let vanished = TreeID::new(6_000, 0);
    assert!(
        !engine.tree.contains(vanished),
        "legacy state has already lost the node"
    );
    assert!(
        engine.doc().oplog_vv().includes_id(loro::ID::new(6_000, 0)),
        "legacy history retains its creation"
    );
    let update = raw_edit(base, 510, |doc| {
        doc.get_text("notes")
            .insert(0, "hello")
            .expect("test: edit separate text");
    });
    crate::window_check::run_window(&mut engine, None, &update, &mut |_| {}).expect("test: unrelated edit accepted");
    let host = LoroCollabEngine::load(&engine.export_snapshot().expect("test: candidate")).expect("test: reload");
    host.refuse_unresolved_tree_parents_over(base)
        .expect("test: host accepts unrelated edit");
    assert_eq!(
        host.doc().get_text("notes").to_string(),
        "hello",
        "accepted text survives reload"
    );
}

#[cfg(unix)]
#[test]
fn sv14_cost_of_first_move_on_ten_thousand_node_history() {
    use crate::setup_guard::{SetupGuard, thread_cpu_nanos};
    const NODES: usize = 10_000;
    let doc = LoroDoc::new();
    doc.set_peer_id(501).expect("test: fixture peer");
    let tree = doc.get_tree("tree");
    tree.enable_fractional_index(0);
    let root = tree.create(TreeParentId::Root).expect("test: fixture root");
    let mut children = Vec::with_capacity(NODES - 1);
    for _ in 1..NODES {
        children.push(tree.create(root).expect("test: fixture child"));
    }
    for child in &children {
        tree.mov(*child, TreeParentId::Root).expect("test: fixture move");
    }
    let first = children[0];
    tree.mov(first, root).expect("test: move number ten thousand");
    doc.commit();
    let base = doc.export(loro::ExportMode::Snapshot).expect("test: cost base");
    let update = raw_edit(&base, 502, |author| {
        author
            .get_tree("tree")
            .mov(first, children[1])
            .expect("test: measured move");
    });
    let guard = SetupGuard::start();
    let mut engine = LoroCollabEngine::load(&base).expect("test: cost base loads");
    engine.prewarm_for_writes();
    let setup = BaseFacts::compute_guarded(&engine, &guard);
    if setup.needs_fresh_engine() {
        drop(engine);
        engine = LoroCollabEngine::load(&base).expect("test: fresh base");
        engine.prewarm_for_writes();
    }
    let start = thread_cpu_nanos().expect("test: CPU clock");
    let before = crate::test_alloc::allocated_bytes();
    let result = crate::window_check::run_window(&mut engine, setup.facts.as_ref(), &update, &mut |_| {});
    let bytes = crate::test_alloc::allocated_bytes() - before;
    let cpu_ns = thread_cpu_nanos().expect("test: CPU clock") - start;
    println!("first move: {cpu_ns} ns thread CPU, {bytes} allocated bytes, {result:?}");
    result.expect("test: honest first move accepted");
    assert!(
        bytes <= 128 * 1024 * 1024 && cpu_ns <= 50_000_000,
        "first move exceeds window: {cpu_ns} ns, {bytes} bytes"
    );
}

// Loro JS 1.18.0, peer 71: create and name a root, delete it, undo the deletion,
// then export a snapshot. Undo created a new placement generation for the root.
#[test]
fn sv14_delete_of_a_node_restored_by_legacy_undo() {
    let base = include_bytes!("fixtures/legacy_1_18/delete_undo.bin");
    let mut engine = LoroCollabEngine::load(base).expect("test: legacy undo snapshot");
    let restored = TreeID::new(71, 3);
    assert_eq!(engine.tree.roots(), vec![restored], "fixture has the restored root");
    assert_eq!(
        engine.tree.parent(TreeID::new(71, 0)),
        Some(TreeParentId::Deleted),
        "original generation stays deleted"
    );
    let update = raw_edit(base, 511, |doc| {
        doc.get_tree("tree")
            .delete(restored)
            .expect("test: delete restored root");
    });
    crate::window_check::run_window(&mut engine, None, &update, &mut |_| {}).expect("test: window accepts delete");
    let host = LoroCollabEngine::load(&engine.export_snapshot().expect("test: candidate")).expect("test: reload");
    host.refuse_unresolved_tree_parents_over(base)
        .expect("test: host accepts delete");
    host.refuse_unresolved_tree_parents_in_history()
        .expect("test: package accepts delete");
    assert_eq!(
        host.tree.parent(restored),
        Some(TreeParentId::Deleted),
        "restored generation is deleted"
    );
}

/// Hostile tree moves stored as bytes, because the patched library refuses to produce them. Built
/// once with Loro 1.18.0 (unpatched) by the collab-core of `ed464f51` through a throwaway dumper
/// that is not part of the repository: each case is a base snapshot, a hand-encoded update (a JSON
/// update whose move parent was rewritten, imported and re-exported as binary), and the snapshot a
/// wrong worker would return after importing it without any check. SHA-256 of the update files:
/// `a` f2952341ef95cbe46de285dc9c1b5d710f2321f91590757f4b39b0436c224803,
/// `b` 005a2111b6c623e26007dbbf133d1df4d3d73606438d19337e31ad94e8627128,
/// `c` 8af613d5b382a1488546896de425667d2bfd5134598683ab1263aebb4640fd88,
/// `d` ad0564d7c6cb923a5e92977570aca391b5eb047aeaba9abda260db23d8e28818.
/// An unpatched subscribed `loro-crdt` 1.19.1 panics importing `a`, `b` and `c` on their base;
/// `d` is cyclic only in its author's version (a client at that version panics).
mod hostile_1_18 {
    macro_rules! case {
        ($name:literal) => {
            (
                $name,
                include_bytes!(concat!("fixtures/hostile_1_18/", $name, "_base.bin")).as_slice(),
                include_bytes!(concat!("fixtures/hostile_1_18/", $name, "_update.bin")).as_slice(),
                include_bytes!(concat!("fixtures/hostile_1_18/", $name, "_candidate.bin")).as_slice(),
            )
        };
    }
    /// `(name, base, update, wrong worker's candidate)`; each name says the shape:
    /// a: one change moves x below its child y;
    /// b: one change moves t below its child n, then n to the anchor (a later repair);
    /// c: t below w, whose ancestor n is t's child, then n to the anchor (repair via an ancestor);
    /// d: the base has B below A; the server moved B to the anchor; an author at the earlier
    ///    version moves A below B (valid at the server head, cyclic in the author's version).
    pub(super) type Case = (&'static str, &'static [u8], &'static [u8], &'static [u8]);
    pub(super) const CASES: [Case; 4] = [
        case!("a_cycle_in_one_change"),
        case!("b_cycle_repaired_later"),
        case!("c_repair_via_an_ancestor"),
        case!("d_stale_author_version"),
    ];
}

/// Every hostile shape is refused as `tree_parent_cycle` by the window with and without facts, by
/// the client import entry, and by the package check of a document that holds it, and a refusal
/// leaves the base untouched. The host's own check of a wrong worker's candidate reads only what
/// needs no base (the author-version check runs in the worker's import), so it does not see them:
/// pinned here so that the trust placed in the worker is explicit.
#[test]
fn r3_8_hostile_tree_moves_are_refused_on_every_path() {
    let cycle = Err("operation failed: tree_parent_cycle".to_owned());
    for (name, base, update, candidate) in hostile_1_18::CASES {
        for with_facts in [true, false] {
            let mut engine = LoroCollabEngine::load(base).expect("test: the base loads");
            engine.prewarm_for_writes();
            let before = engine.doc().oplog_vv();
            let computed = BaseFacts::compute(&engine);
            assert!(
                !with_facts || computed.is_some(),
                "{name}: the facts-on run must have facts to pass"
            );
            let facts = if with_facts { computed.as_ref() } else { None };
            let outcome = crate::window_check::run_window(&mut engine, facts, update, &mut |_| {})
                .map(|_| ())
                .map_err(|e| e.to_string());
            assert_eq!(outcome, cycle, "{name}: the window (facts: {with_facts})");
            assert_eq!(
                engine.doc().oplog_vv(),
                before,
                "{name}: the refusal rolled the import back"
            );
        }
        let mut entry = LoroCollabEngine::load(base).expect("test: the base loads");
        assert_eq!(
            entry
                .import_client_update(update)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            cycle,
            "{name}: the client import entry"
        );
        let stored = LoroCollabEngine::load(candidate).expect("test: a snapshot loads without its history checked");
        assert_eq!(
            stored
                .refuse_unresolved_tree_parents_in_history()
                .map_err(|e| e.to_string()),
            cycle,
            "{name}: the package check"
        );
        // The candidate holds every node (the unchecked import resolved or repaired the cycle), so
        // the host's base-free rules have nothing to refuse: the cycle is in the history, which
        // only the worker's import (and the package re-import) checks.
        assert_eq!(
            stored
                .refuse_unresolved_tree_parents_over(base)
                .map_err(|e| e.to_string()),
            Ok(()),
            "{name}: the host's base-free check of a wrong worker's candidate"
        );
    }
}

/// A node restored by an undo or diff build older than loro-dev/loro#468: its placement was
/// recorded by a move with another id, so its own id (`5@99`) is not in the history. Exported once
/// with Loro 1.18.0 from `ed464f51` (anchored base, then that move hand-encoded) by a throwaway
/// dumper; SHA-256 3d26da6876f25055fc41820eccc4bd621cdf281a1e36c7c024316c733eeda435.
const LEGACY_REVIVED_PARENT: &[u8] = include_bytes!("fixtures/legacy_1_18/revived_parent.bin");

/// An honest child created under that restored node with the library's API is accepted by the
/// client entry, the window with and without facts, and the package check of the result (the
/// library finds the parent in the child's causal history through the op that placed it; the
/// application takes the tree holding it as the evidence). `ed464f51` refused it as
/// `tree_parent_missing`.
#[test]
fn r3_8_a_child_under_a_restored_legacy_node_is_accepted() {
    let revived = TreeID::new(99, 5);
    let editor = LoroDoc::new();
    editor
        .import(LEGACY_REVIVED_PARENT)
        .expect("test: the legacy base imports");
    editor.set_peer_id(3).expect("test: peer id");
    let from = editor.oplog_vv();
    editor.get_tree("tree").enable_fractional_index(0);
    let child = editor
        .get_tree("tree")
        .create(TreeParentId::Node(revived))
        .expect("test: an honest child of the restored node");
    editor.commit();
    let update = editor
        .export(loro::ExportMode::updates(&from))
        .expect("test: the update exports");
    let mut entry = LoroCollabEngine::load(LEGACY_REVIVED_PARENT).expect("test: the legacy base loads");
    entry
        .import_client_update(&update)
        .expect("the client entry accepts a child of a restored node");
    assert_eq!(
        entry.tree.parent(child),
        Some(TreeParentId::Node(revived)),
        "the child is placed"
    );
    for with_facts in [true, false] {
        let mut engine = LoroCollabEngine::load(LEGACY_REVIVED_PARENT).expect("test: the legacy base loads");
        engine.prewarm_for_writes();
        let computed = BaseFacts::compute(&engine);
        assert!(
            !with_facts || computed.is_some(),
            "the facts-on run must have facts to pass"
        );
        let facts = if with_facts { computed.as_ref() } else { None };
        crate::window_check::run_window(&mut engine, facts, &update, &mut |_| {})
            .unwrap_or_else(|error| panic!("the window (facts: {with_facts}) accepts it: {error}"));
    }
    let stored = LoroCollabEngine::load(&entry.export_snapshot().expect("test: exports")).expect("test: reloads");
    stored
        .refuse_unresolved_tree_parents_in_history()
        .expect("the package check accepts the history");
    stored
        .refuse_unresolved_tree_parents_over(LEGACY_REVIVED_PARENT)
        .expect("the host check accepts the candidate");
}

/// A snapshot sent as the first write on an empty document is loaded without the library's
/// history check, so the client entry checks the whole history itself: a stored cycle is refused.
#[test]
fn r3_8_a_hostile_snapshot_on_an_empty_base_is_refused() {
    for (name, _, _, candidate) in hostile_1_18::CASES {
        let mut empty = LoroCollabEngine::new_empty(7);
        assert!(empty.doc().oplog_vv().is_empty(), "test: the base has no history");
        assert_eq!(
            empty
                .import_client_update(candidate)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Err("operation failed: tree_parent_cycle".to_owned()),
            "{name}: the empty-base client entry"
        );
    }
}

/// The replay import the package worker runs on each tail update, on the stored worker fixtures of
/// `tests/import_worker.rs` (Linux-only there): the missing parent is the library's decode refusal,
/// the repaired cycle is `tree_parent_cycle`.
#[test]
fn r3_8_the_stored_package_tails_are_refused_by_the_replay_import() {
    let replay = |snapshot: &[u8], tail: &[u8]| {
        let mut engine = LoroCollabEngine::load(snapshot).expect("test: the upload's snapshot loads");
        engine.import_update_causally_complete(tail).map(|_| ())
    };
    let missing = replay(
        include_bytes!("fixtures/hostile_1_18/worker_missing_parent_snapshot.bin"),
        include_bytes!("fixtures/hostile_1_18/worker_missing_parent_tail.bin"),
    );
    assert!(
        matches!(&missing, Err(crate::CollabError::DecodeFailed { input: "update", reason })
            if reason.contains("which is not in the tree's causal history")),
        "the missing parent: {missing:?}"
    );
    let cycle = replay(
        include_bytes!("fixtures/hostile_1_18/worker_repaired_cycle_snapshot.bin"),
        include_bytes!("fixtures/hostile_1_18/worker_repaired_cycle_tail.bin"),
    );
    assert!(
        matches!(&cycle, Err(crate::CollabError::OperationFailed { reason }) if reason == "tree_parent_cycle"),
        "the repaired cycle: {cycle:?}"
    );
}
