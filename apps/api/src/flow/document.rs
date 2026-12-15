//! Load the accepted head of one collaborative document into a private engine.

use collab_core::{CollabEngine, LoroCollabEngine};
use sea_orm::{DatabaseConnection, DbBackend, FromQueryResult, Statement};
use uuid::Uuid;

use super::collab::{bootstrap, cache::HeadKey, runtime};
use super::command::map_collab_error;
use crate::error::ApiError;

#[derive(FromQueryResult)]
struct DocumentHeadRow {
    head_seq: i64,
    head_frontier: Vec<u8>,
    format_version: String,
}

pub async fn load_head_engine(db: &DatabaseConnection, document_id: Uuid) -> Result<LoroCollabEngine, ApiError> {
    if let Some(head) = DocumentHeadRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT head_seq, head_frontier, format_version FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(db)
    .await?
    {
        let key = HeadKey {
            head_seq: head.head_seq,
            frontier: &head.head_frontier,
            format_version: &head.format_version,
        };
        if let Ok(Some(engine)) = runtime::runtime().cache.fork_matching(document_id, &key) {
            return Ok(engine);
        }
    }

    let boot = bootstrap::load(db, document_id).await?;
    let engine = engine_from_boot(&boot)?;
    let decoded = boot
        .snapshot
        .len()
        .saturating_add(boot.tail_updates.iter().map(|update| update.bytes.len()).sum());
    if let Ok(cached) = engine.fork() {
        let base_bytes = boot
            .tail_updates
            .is_empty()
            .then(|| std::sync::Arc::new(boot.snapshot.clone()));
        runtime::runtime().cache.seed_with_base(
            document_id,
            cached,
            boot.format_version,
            boot.head_seq,
            boot.head_frontier,
            u64::try_from(decoded).unwrap_or(u64::MAX),
            base_bytes,
        );
    }
    Ok(engine)
}

pub(super) fn engine_from_boot(boot: &bootstrap::BootstrapResult) -> Result<LoroCollabEngine, ApiError> {
    let decoded = boot
        .snapshot
        .len()
        .saturating_add(boot.tail_updates.iter().map(|update| update.bytes.len()).sum());
    let observed = u64::try_from(decoded).unwrap_or(u64::MAX);
    bootstrap::check_bootstrap_decoded_bytes(observed)?;
    let mut engine = LoroCollabEngine::load(&boot.snapshot).map_err(|err| map_collab_error(&err))?;
    for update in &boot.tail_updates {
        engine
            .import_update(&update.bytes)
            .map_err(|err| map_collab_error(&err))?;
    }
    Ok(engine)
}
