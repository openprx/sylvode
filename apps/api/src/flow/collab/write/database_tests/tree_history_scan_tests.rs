//! The one-time upgrade scan of stored tree histories (`integrity::tree_history_findings`): a
//! document whose stored history holds a tree cycle written before the library refused one is
//! reported with its workspace and reason, honest documents are not, and nothing is written.

use collab_core::{CollabEngine, LoroCollabEngine};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use uuid::Uuid;

use super::{TEST_DATABASE_URL_ENV, create_page, scratch, seed_workspace, state_for};
use crate::flow::collab::integrity::{tree_history_findings, tree_history_findings_within};

/// A clean history (the base the hostile change was written on), for a stored head it does not
/// reach.
const STORED_CLEAN_BASE: &[u8] = include_bytes!(
    "../../../../../../../crates/collab-core/src/engine/fixtures/hostile_1_18/b_cycle_repaired_later_base.bin"
);

/// Replaces a document's stored history with `snapshot`, with no tail; its head names `head`.
async fn store(db: &sea_orm::DatabaseConnection, document_id: Uuid, snapshot: &[u8], head: &[u8]) {
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE collab_documents SET snapshot = $1, snapshot_frontier = $2, head_frontier = $2, \
         snapshot_seq = head_seq WHERE id = $3",
        vec![snapshot.to_vec().into(), head.to_vec().into(), document_id.into()],
    ))
    .await
    .expect("test: the stored history is replaced");
}

fn frontier_of(snapshot: &[u8]) -> Vec<u8> {
    LoroCollabEngine::load(snapshot)
        .expect("test: the snapshot loads")
        .frontier()
        .as_bytes()
        .to_vec()
}

/// The snapshot a server running Loro 1.18 stored after accepting a change that moved a node below
/// its own child and repaired the cycle with a later move (built once with the unpatched library;
/// see `collab-core`'s `hostile_1_18` fixtures).
const STORED_REPAIRED_CYCLE: &[u8] = include_bytes!(
    "../../../../../../../crates/collab-core/src/engine/fixtures/hostile_1_18/b_cycle_repaired_later_candidate.bin"
);

#[derive(FromQueryResult)]
struct Stored {
    snapshot: Vec<u8>,
    integrity_records: i64,
}

async fn stored(db: &sea_orm::DatabaseConnection, document_id: Uuid) -> Stored {
    Stored::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot, (SELECT count(*) FROM flow_integrity_records) AS integrity_records \
         FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(db)
    .await
    .expect("test: the document reads")
    .expect("test: the document exists")
}

#[tokio::test]
async fn the_scan_reports_a_stored_tree_cycle_and_writes_nothing() {
    let scratch = scratch_or_skip!("tree-history-scan");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_, honest) = create_page(&state, workspace_id, owner_id).await;
    let (hostile_object, hostile) = create_page(&state, workspace_id, owner_id).await;
    // The stored history of the second page is the pre-upgrade one, with no tail after it.
    store(
        &state.db,
        hostile,
        STORED_REPAIRED_CYCLE,
        &frontier_of(STORED_REPAIRED_CYCLE),
    )
    .await;
    let before = stored(&state.db, hostile).await;

    let scan = tree_history_findings(&state.db).await.expect("the scan runs");

    assert!(scan.scanned >= 2, "both pages are scanned: {scan:?}");
    assert_eq!(scan.findings.len(), 1, "only the stored cycle is reported: {scan:?}");
    let finding = &scan.findings[0];
    assert_eq!(finding.document_id, hostile, "the hostile document");
    assert_eq!(finding.object_id, hostile_object, "its object");
    assert_eq!(finding.workspace_id, Some(workspace_id), "its workspace");
    assert!(
        finding.reason.contains("tree_parent_cycle"),
        "the reason names the cycle: {}",
        finding.reason
    );
    assert!(
        scan.findings.iter().all(|f| f.document_id != honest),
        "the honest page passes"
    );
    let after = stored(&state.db, hostile).await;
    assert_eq!(after.snapshot, before.snapshot, "the scan changes no document");
    assert_eq!(
        after.integrity_records, before.integrity_records,
        "the scan records nothing"
    );
    scratch.drop_self().await;
}

/// A stored history that does not reach the stored head is never certified: a tail pruned below
/// the head (a sequence gap, as a compaction racing a read would leave) and a snapshot whose
/// history is clean but older than the head frontier are both `incomplete_history`.
#[tokio::test]
async fn a_history_that_does_not_reach_the_stored_head_is_reported_incomplete() {
    let scratch = scratch_or_skip!("tree-history-scan-incomplete");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_, pruned) = create_page(&state, workspace_id, owner_id).await;
    let (_, behind) = create_page(&state, workspace_id, owner_id).await;
    // The head claims one more update than the tail holds.
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE collab_documents SET head_seq = head_seq + 1 WHERE id = $1",
            vec![pruned.into()],
        ))
        .await
        .expect("test: the head is advanced past the tail");
    // A clean history whose frontier is not the stored head.
    store(
        &state.db,
        behind,
        STORED_CLEAN_BASE,
        &frontier_of(STORED_REPAIRED_CYCLE),
    )
    .await;

    let scan = tree_history_findings(&state.db).await.expect("the scan runs");

    for document in [pruned, behind] {
        let finding = scan
            .findings
            .iter()
            .find(|finding| finding.document_id == document)
            .unwrap_or_else(|| panic!("{document} must not be certified clean: {scan:?}"));
        assert!(
            finding.reason.starts_with("incomplete_history"),
            "{document}: the reason is the incomplete history: {}",
            finding.reason
        );
    }
    scratch.drop_self().await;
}

/// A document whose stored bytes exceed the ceiling is not read and is reported `too_large`.
#[tokio::test]
async fn a_document_over_the_ceiling_is_reported_too_large_and_not_read() {
    let scratch = scratch_or_skip!("tree-history-scan-too-large");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_, document) = create_page(&state, workspace_id, owner_id).await;

    let scan = tree_history_findings_within(&state.db, 16)
        .await
        .expect("the scan runs");

    let finding = scan
        .findings
        .iter()
        .find(|finding| finding.document_id == document)
        .unwrap_or_else(|| panic!("the large document is reported: {scan:?}"));
    assert!(
        finding.reason.starts_with("too_large"),
        "the reason is the size: {}",
        finding.reason
    );
    assert!(scan.scanned >= 1, "the document counts as examined: {scan:?}");
    scratch.drop_self().await;
}
