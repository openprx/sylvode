//! Canonical per-document fingerprints for verify, rebuild, and restore drills.

use base64::Engine as _;
use collab_core::{CollabEngine, CollabError, LoroCollabEngine};
use futures_util::TryStreamExt as _;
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
    /// snapshot or tail is incomplete or disagrees with its stored frontier), or a refusal from
    /// the snapshot, a tail update (with its sequence) or the whole history.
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

/// Maximum combined size of the stored snapshot, both frontiers and the selected tail payloads.
/// The scanner checks their lengths in the database before fetching any of them.
pub const TREE_HISTORY_SCAN_BYTES_MAX: u64 = super::limits::BOOTSTRAP_DECODED_BYTES_MAX;

/// The one-time upgrade check of stored tree histories.
///
/// Each document is read in a repeatable-read transaction. The combined payload size must fit
/// before any payload is fetched. The snapshot must import completely at its stored frontier.
/// Tail sequences must be contiguous and every update must have its dependencies.
/// After replay reaches the stored head, the whole history is re-imported into an empty document
/// with the patched library (`refuse_unresolved_tree_parents_in_history`). This checks historical
/// tree placements for cycles in their author's version, including operations already stored
/// before the library enforced the rule.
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
        tail_count: i64,
        total_bytes: i64,
    }
    #[derive(FromQueryResult)]
    struct SnapshotRow {
        snapshot: Vec<u8>,
        snapshot_frontier: Vec<u8>,
        head_frontier: Vec<u8>,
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
        r"SELECT cd.object_id, fo.workspace_id, cd.snapshot_seq, cd.head_seq, tail.tail_count,
                 octet_length(cd.snapshot)::bigint + octet_length(cd.snapshot_frontier)
                     + octet_length(cd.head_frontier) + tail.payload_bytes AS total_bytes
          FROM collab_documents cd
          LEFT JOIN flow_objects fo ON fo.id = cd.object_id
          CROSS JOIN LATERAL (
              SELECT count(*) AS tail_count, COALESCE(sum(octet_length(u.bytes)), 0) AS payload_bytes
              FROM collab_updates u
              WHERE u.document_id = cd.id AND u.seq > cd.snapshot_seq AND u.seq <= cd.head_seq
          ) tail
          WHERE cd.id = $1",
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
    // (document_id, seq) is unique. The interval contains every sequence exactly once
    // if and only if its row count equals its width.
    if head.head_seq.checked_sub(head.snapshot_seq) != Some(head.tail_count) {
        tx.commit().await?;
        return Ok(Some(Some(finding(
            "incomplete_history: the stored tail has a gap before the head".to_owned(),
        ))));
    }
    let payload = SnapshotRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot, snapshot_frontier, head_frontier FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&tx)
    .await?
    .ok_or_else(ApiError::internal)?;
    let mut engine = match certified_snapshot(&payload.snapshot, &payload.snapshot_frontier, head.snapshot_seq) {
        Ok(engine) => engine,
        Err(reason) => {
            tx.commit().await?;
            return Ok(Some(Some(finding(reason))));
        }
    };
    let mut tail = TailRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT seq, bytes FROM collab_updates WHERE document_id = $1 AND seq > $2 AND seq <= $3 ORDER BY seq",
        vec![document_id.into(), head.snapshot_seq.into(), head.head_seq.into()],
    ))
    .stream(&tx)
    .await?;
    let mut refusal = None;
    while let Some(row) = tail.try_next().await? {
        if let Err(error) = engine.import_update_causally_complete(&row.bytes) {
            refusal = Some(match error {
                CollabError::CausalDependencyMissing => format!("incomplete_history: tail update {}: {error}", row.seq),
                _ => format!("tail update {}: {error}", row.seq),
            });
            break;
        }
    }
    drop(tail);
    tx.commit().await?;
    if let Some(reason) = refusal {
        return Ok(Some(Some(finding(reason))));
    }
    if !engine.matches_frontier(&payload.head_frontier) {
        return Ok(Some(Some(finding(
            "incomplete_history: the replay does not reach the stored head".to_owned(),
        ))));
    }
    let refusal = engine.refuse_unresolved_tree_parents_in_history().err();
    Ok(Some(refusal.map(|error| finding(format!("history: {error}")))))
}

fn certified_snapshot(snapshot: &[u8], frontier: &[u8], seq: i64) -> Result<LoroCollabEngine, String> {
    // The shared loader discards ImportStatus. Inspect it on an identically configured empty
    // document, releasing that document before loading the replay engine. Snapshots have their
    // own size limit, so importing them through the update API would refuse valid snapshots.
    let pending = {
        let doc = loro::LoroDoc::new();
        collab_core::page_inline::configure(&doc);
        doc.import(snapshot).map(|status| status.pending.is_some())
    };
    if matches!(pending, Ok(true)) {
        return Err(format!(
            "incomplete_history: snapshot at sequence {seq} has missing dependencies"
        ));
    }
    // Prefer the loader's typed decoder and tree errors when either import failed.
    let engine = LoroCollabEngine::load(snapshot).map_err(|error| format!("snapshot: {error}"))?;
    pending.map_err(|error| format!("snapshot: {error}"))?;
    if !engine.matches_frontier(frontier) {
        return Err(format!(
            "incomplete_history: snapshot at sequence {seq} does not match its stored frontier"
        ));
    }
    Ok(engine)
}
