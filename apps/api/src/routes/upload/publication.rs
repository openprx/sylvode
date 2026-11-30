//! Journal both storage keys before I/O and publish only after rechecking live authority.
use super::{UploadResponse, UploadScope};
use crate::{
    error::ApiError,
    locks::{self, WriteCredential, WriterScope, WsMode},
    middleware::scoped_bot::{Level, Secondary, ensure_bot_level},
    services::object_storage::ObjectStorage,
};
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};

pub(super) struct Publication<'a> {
    pub scope: UploadScope,
    pub credential: &'a WriteCredential,
    pub upload: &'a UploadResponse,
}

impl Publication<'_> {
    pub async fn stage(
        &self,
        state: &AppState,
        storage: &ObjectStorage,
        bytes: &[u8],
        thumbnail: Option<&[u8]>,
        mime: &str,
    ) -> Result<(), ApiError> {
        let key = self.upload.object_key.as_str();
        let thumb = self.upload.thumbnail_object_key.as_deref();
        let kind = if self.credential.bot_id().is_some() {
            "bot"
        } else {
            "user"
        };
        let size = i64::try_from(bytes.len()).map_err(|_| ApiError::Internal)?;
        state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO pending_multipart_uploads
             (object_key,thumbnail_key,workspace_id,project_id,uploader_id,uploader_kind,size_bytes,content_type,store_id)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            [
                key.into(),
                thumb.into(),
                self.scope.workspace_id.into(),
                self.scope.project_id.into(),
                self.credential.actor().into(),
                kind.into(),
                size.into(),
                mime.into(),
                storage.store_id().into(),
            ],
        )).await?;
        // Hold only the journal row during storage I/O. Cleanup skips a live put even if its deadline passes.
        let tx = state.db.begin().await?;
        let pinned = tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE pending_multipart_uploads SET cleanup_after=now()+interval '1 hour'
                 WHERE object_key=$1 AND NOT discarding AND cleanup_after>clock_timestamp()",
                [key.into()],
            ))
            .await?;
        if pinned.rows_affected() != 1 {
            return Err(ApiError::Internal);
        }
        storage.put(key, bytes).await?;
        if let (Some(key), Some(data)) = (thumb, thumbnail) {
            storage.put(key, data).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn publish(&self, state: &AppState, dimensions: Option<(u32, u32)>) -> Result<(), ApiError> {
        let scope = self.scope;
        let locks = locks::begin(&state.db, scope.workspace_id, WsMode::Guard).await?;
        let target = if scope.project_id.is_some() {
            WriterScope::Project
        } else {
            WriterScope::Workspace
        };
        let (locks, _) = locks.credential(self.credential, target).await?;
        if let Some(project) = scope.project_id {
            if crate::flow::repository::fetch_project_workspace(locks.tx(), project).await? != Some(scope.workspace_id)
            {
                return Err(ApiError::not_found("project not found"));
            }
            ensure_bot_level(
                locks.tx(),
                self.credential.bot_id(),
                Secondary::Project(project),
                Level::Write,
            )
            .await?;
        }
        let published = locks.tx().execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "WITH staged AS (
                DELETE FROM pending_multipart_uploads WHERE object_key=$1 AND workspace_id=$2
                AND project_id IS NOT DISTINCT FROM $3 AND uploader_id=$4
                AND NOT discarding AND cleanup_after>clock_timestamp() RETURNING *
             ) INSERT INTO upload_objects (object_key,thumbnail_key,workspace_id,project_id,uploader_id,uploader_kind,size_bytes,content_type,image_width,image_height)
               SELECT object_key,thumbnail_key,workspace_id,project_id,uploader_id,uploader_kind,size_bytes,content_type,$5,$6 FROM staged",
            [
                self.upload.object_key.as_str().into(),
                scope.workspace_id.into(),
                scope.project_id.into(),
                self.credential.actor().into(),
                dimensions.map(|d| i64::from(d.0)).into(),
                dimensions.map(|d| i64::from(d.1)).into(),
            ],
        )).await?;
        if published.rows_affected() != 1 {
            return Err(ApiError::Internal);
        }
        locks.commit().await
    }
}

pub async fn cleanup_pending(state: &AppState, limit: i64) -> Result<usize, ApiError> {
    let storage = ObjectStorage::from_runtime_config()?;
    let store = storage.store_id();
    let mut removed = 0;
    for _ in 0..limit {
        let tx = state.db.begin().await?;
        let Some((key, thumbnail)) = locks::next_pending_upload(&tx, &store).await? else {
            break;
        };
        let deletion = async {
            storage.delete(&key).await?;
            if let Some(thumb) = thumbnail {
                storage.delete(&thumb).await?;
            }
            Ok::<_, ApiError>(())
        }
        .await;
        let sql = if let Err(error) = deletion {
            tracing::warn!(%error, %key, "pending multipart cleanup will retry");
            "UPDATE pending_multipart_uploads SET discarding=true,cleanup_after=now()+interval '1 minute' WHERE object_key=$1"
        } else {
            removed += 1;
            "DELETE FROM pending_multipart_uploads WHERE object_key=$1"
        };
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, [key.into()]))
            .await?;
        tx.commit().await?;
    }
    Ok(removed)
}
