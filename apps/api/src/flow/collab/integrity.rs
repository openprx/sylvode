//! Canonical per-document fingerprints for verify, rebuild, and restore drills.

use base64::Engine as _;
use collab_core::{CollabEngine, LoroCollabEngine};
use sea_orm::{
    AccessMode, DatabaseConnection, DbBackend, FromQueryResult, IsolationLevel, Statement, TransactionTrait,
};
use serde::Serialize;
use uuid::Uuid;

use super::bootstrap;
use crate::error::ApiError;

/// State that must compare exactly before and after a storage/rebuild operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentFingerprint {
    pub workspace_id: Option<Uuid>,
    pub scope_id: Uuid,
    pub object_id: Uuid,
    pub document_id: Uuid,
    pub head_seq: i64,
    pub head_frontier: String,
    pub semantic_hash: String,
    pub projection_seq: i64,
}

#[derive(FromQueryResult)]
struct IdentityAndProjection {
    workspace_id: Option<Uuid>,
    scope_id: Uuid,
    object_id: Uuid,
    projection_seq: i64,
}

/// Rebuilds one accepted document through the shared consistency loader and returns its exact
/// logical fingerprint.
///
/// A missing projection or any checksum/frontier/seq/decode mismatch fails closed; callers cannot
/// compare a partial row and call a restore healthy.
pub async fn document_fingerprint(db: &DatabaseConnection, document_id: Uuid) -> Result<DocumentFingerprint, ApiError> {
    let boot = bootstrap::load(db, document_id).await?;
    let mut engine = LoroCollabEngine::load(&boot.snapshot).map_err(|error| {
        tracing::error!(%error, %document_id, "document fingerprint snapshot decode failed");
        ApiError::internal()
    })?;
    for update in &boot.tail_updates {
        engine.import_update(&update.bytes).map_err(|error| {
            tracing::error!(%error, %document_id, seq = update.seq, "document fingerprint tail replay failed");
            ApiError::internal()
        })?;
    }
    if !engine.matches_frontier(&boot.head_frontier) {
        tracing::error!(%document_id, "document fingerprint replay frontier mismatch");
        return Err(ApiError::resync_required("resync_required", None));
    }
    let semantic_hash = engine
        .semantic_snapshot()
        .map_err(|error| {
            tracing::error!(%error, %document_id, "document fingerprint semantic snapshot failed");
            ApiError::internal()
        })?
        .semantic_hash();

    let identity = IdentityAndProjection::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT fo.workspace_id, fo.scope_id, fo.id AS object_id, fp.document_seq AS projection_seq \
         FROM collab_documents cd \
         JOIN flow_objects fo ON fo.id = cd.object_id \
         JOIN flow_object_projections fp ON fp.object_id = fo.id \
         WHERE cd.id = $1",
        vec![document_id.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(ApiError::internal)?;

    Ok(DocumentFingerprint {
        workspace_id: identity.workspace_id,
        scope_id: identity.scope_id,
        object_id: identity.object_id,
        document_id,
        head_seq: boot.head_seq,
        head_frontier: base64::engine::general_purpose::STANDARD.encode(boot.head_frontier),
        semantic_hash,
        projection_seq: identity.projection_seq,
    })
}

/// Enumerates every canonical collaboration document in stable id order and requires every one
/// to yield a complete fingerprint.
pub async fn all_document_fingerprints(db: &DatabaseConnection) -> Result<Vec<DocumentFingerprint>, ApiError> {
    #[derive(FromQueryResult)]
    struct Row {
        id: Uuid,
    }
    let rows = Row::find_by_statement(Statement::from_string(
        DbBackend::Postgres,
        "SELECT id FROM collab_documents ORDER BY id".to_string(),
    ))
    .all(db)
    .await?;
    let mut fingerprints = Vec::with_capacity(rows.len());
    for row in rows {
        fingerprints.push(document_fingerprint(db, row.id).await?);
    }
    Ok(fingerprints)
}

/// A stored Flow document whose history the tree check refuses, or could not check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TreeHistoryFinding {
    pub document_id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub object_id: Uuid,
    /// `too_large` (not checked, see [`TREE_HISTORY_SCAN_BYTES_MAX`]), `incomplete_history` (the
    /// stored tail does not replay to the stored head), or the step that refused and why: the
    /// snapshot, a tail update (with its sequence) or the whole history.
    pub reason: String,
}

/// What [`tree_history_findings`] read.
///
/// `scanned` counts the documents it examined (a row deleted after the enumeration is not
/// counted), `findings` every document that is not certified clean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TreeHistoryScan {
    pub scanned: usize,
    pub findings: Vec<TreeHistoryFinding>,
}

/// The stored bytes (snapshot plus tail) of one document the scan loads.
///
/// It is the bootstrap ceiling, so every document a client can open is checked. The whole-history check of such a document holds
/// the loaded document, its exported history (at most its stored bytes) and the fresh document it
/// is re-imported into; a document over the ceiling is reported `too_large` and not read.
pub const TREE_HISTORY_SCAN_BYTES_MAX: u64 = super::limits::BOOTSTRAP_DECODED_BYTES_MAX;

/// The one-time upgrade check of stored tree histories.
///
/// For every Flow document, in one read-only repeatable-read transaction: the stored sizes are
/// checked against `bytes_max` before anything is fetched, the snapshot and the tail between the
/// snapshot's and the head's sequence are read, the tail must be gapless, it is replayed with
/// every dependency present, the replay must reach the stored head frontier, and the whole history
/// is then re-imported as updates into an empty document with the patched library
/// (`refuse_unresolved_tree_parents_in_history`), which refuses a tree placement that is cyclic
/// in its author's version. Histories stored before the library enforced that are only checked
/// here: a live write that overlaps them re-sends ops the server already holds, and those are not
/// re-validated on import. A document is reported unless all of that passed.
///
/// Read-only: it writes nothing (no integrity record, no repair).
///
/// # Errors
/// A database failure.
pub async fn tree_history_findings(db: &DatabaseConnection) -> Result<TreeHistoryScan, ApiError> {
    tree_history_findings_within(db, TREE_HISTORY_SCAN_BYTES_MAX).await
}

/// [`tree_history_findings`] with another per-document ceiling.
pub(crate) async fn tree_history_findings_within(
    db: &DatabaseConnection,
    bytes_max: u64,
) -> Result<TreeHistoryScan, ApiError> {
    #[derive(FromQueryResult)]
    struct DocumentRow {
        id: Uuid,
    }
    let documents = DocumentRow::find_by_statement(Statement::from_string(
        DbBackend::Postgres,
        "SELECT id FROM collab_documents ORDER BY id".to_string(),
    ))
    .all(db)
    .await?;
    let mut scan = TreeHistoryScan {
        scanned: 0,
        findings: Vec::new(),
    };
    for document in documents {
        if let Some(examined) = examine_tree_history(db, document.id, bytes_max).await? {
            scan.scanned += 1;
            if let Some(finding) = examined {
                scan.findings.push(finding);
            }
        }
    }
    Ok(scan)
}

/// One document in one database snapshot: `None` when it no longer exists, `Some(None)` when it is
/// certified clean, `Some(Some(finding))` otherwise.
async fn examine_tree_history(
    db: &DatabaseConnection,
    document_id: Uuid,
    bytes_max: u64,
) -> Result<Option<Option<TreeHistoryFinding>>, ApiError> {
    #[derive(FromQueryResult)]
    struct Stored {
        object_id: Uuid,
        workspace_id: Option<Uuid>,
        snapshot_seq: i64,
        head_seq: i64,
        head_frontier: Vec<u8>,
        total_bytes: i64,
    }
    #[derive(FromQueryResult)]
    struct Snapshot {
        snapshot: Vec<u8>,
    }
    #[derive(FromQueryResult)]
    struct TailRow {
        seq: i64,
        bytes: Vec<u8>,
    }
    let tx = db
        .begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly))
        .await?;
    let head = Stored::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT cd.object_id, fo.workspace_id, cd.snapshot_seq, cd.head_seq, cd.head_frontier,                 octet_length(cd.snapshot)::bigint + COALESCE((SELECT sum(octet_length(u.bytes))                     FROM collab_updates u WHERE u.document_id = cd.id                       AND u.seq > cd.snapshot_seq AND u.seq <= cd.head_seq), 0)::bigint AS total_bytes          FROM collab_documents cd LEFT JOIN flow_objects fo ON fo.id = cd.object_id WHERE cd.id = $1",
        vec![document_id.into()],
    ))
    .one(&tx)
    .await?;
    let Some(head) = head else {
        tx.commit().await?;
        return Ok(None);
    };
    let finding = |reason: String| TreeHistoryFinding {
        document_id,
        workspace_id: head.workspace_id,
        object_id: head.object_id,
        reason,
    };
    if u64::try_from(head.total_bytes).map_or(true, |bytes| bytes > bytes_max) {
        tx.commit().await?;
        return Ok(Some(Some(finding(format!(
            "too_large: {} stored bytes over {bytes_max}",
            head.total_bytes
        )))));
    }
    let snapshot = Snapshot::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&tx)
    .await?
    .ok_or_else(ApiError::internal)?;
    let tail = TailRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT seq, bytes FROM collab_updates WHERE document_id = $1 AND seq > $2 AND seq <= $3 ORDER BY seq",
        vec![document_id.into(), head.snapshot_seq.into(), head.head_seq.into()],
    ))
    .all(&tx)
    .await?;
    tx.commit().await?;
    let gapless = tail.len() == usize::try_from(head.head_seq.saturating_sub(head.snapshot_seq)).unwrap_or(usize::MAX)
        && tail
            .iter()
            .zip(head.snapshot_seq.saturating_add(1)..)
            .all(|(row, expected)| row.seq == expected);
    if !gapless {
        return Ok(Some(Some(finding(
            "incomplete_history: the stored tail has a gap before the head".to_owned(),
        ))));
    }
    let reason = tree_history_refusal(
        &snapshot.snapshot,
        tail.iter().map(|row| (row.seq, row.bytes.as_slice())),
        &head.head_frontier,
    );
    Ok(Some(reason.map(finding)))
}

/// Why the history of one stored document is not certified, if it is not.
fn tree_history_refusal<'a>(
    snapshot: &[u8],
    tail: impl Iterator<Item = (i64, &'a [u8])>,
    head_frontier: &[u8],
) -> Option<String> {
    let mut engine = match LoroCollabEngine::load(snapshot) {
        Ok(engine) => engine,
        Err(error) => return Some(format!("snapshot: {error}")),
    };
    for (seq, bytes) in tail {
        if let Err(error) = engine.import_update_causally_complete(bytes) {
            return Some(format!("tail update {seq}: {error}"));
        }
    }
    if !engine.matches_frontier(head_frontier) {
        return Some("incomplete_history: the replay does not reach the stored head".to_owned());
    }
    engine
        .refuse_unresolved_tree_parents_in_history()
        .err()
        .map(|error| format!("history: {error}"))
}
