use super::{UploadAccess, UploadResponse};
use crate::middleware::scoped_bot::{BotAccess, Level, Secondary, ensure_bot_level};
use crate::{
    error::ApiError, middleware::bot_auth::require_workspace_access_from_auth, services::object_storage::ObjectStorage,
};
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, FromQueryResult, Deserialize)]
pub struct UploadScope {
    pub workspace_id: Uuid,
    pub project_id: Option<Uuid>,
}

impl UploadScope {
    pub(super) async fn authorize(
        self,
        state: &AppState,
        access: &UploadAccess,
        level: Level,
    ) -> Result<Uuid, ApiError> {
        let claims = access
            .claims
            .as_ref()
            .ok_or_else(|| ApiError::Unauthorized("missing access token".into()))?;
        let (actor_id, _, _) =
            require_workspace_access_from_auth(state, claims, access.bot.as_ref(), self.workspace_id).await?;
        if let Some(project_id) = self.project_id {
            if crate::flow::repository::fetch_project_workspace(&state.db, project_id).await? != Some(self.workspace_id)
            {
                return Err(ApiError::not_found("project not found"));
            }
            ensure_bot_level(
                &state.db,
                access.bot.as_ref().map(|bot| bot.bot_id),
                Secondary::Project(project_id),
                level,
            )
            .await?;
        } else if access.bot.is_some() && access.bot_access != Some(BotAccess::Workspace) {
            return Err(ApiError::Forbidden(
                "project_id is required for a project-scoped bot".into(),
            ));
        }
        Ok(actor_id)
    }
}

#[derive(FromQueryResult)]
pub(super) struct OwnedUpload {
    #[sea_orm(nested)]
    pub scope: UploadScope,
    pub content_type: Option<String>,
}

pub async fn resolve_upload_object_owner(state: &AppState, object_key: &str) -> Result<Option<UploadScope>, ApiError> {
    Ok(lookup(state, object_key).await?.map(|owner| owner.scope))
}

pub(super) async fn lookup(state: &AppState, object_key: &str) -> Result<Option<OwnedUpload>, ApiError> {
    let db = &state.db;
    if object_key.starts_with("signatures/") {
        return Ok(OwnedUpload::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT o.workspace_id, o.project_id, 'image/png'::text AS content_type FROM form_signature_objects o JOIN form_records r ON r.id=o.record_id AND r.form_id=o.form_id
             WHERE o.object_key=$1 AND o.state='attached' AND o.store_id=$2",
            [object_key.into(), ObjectStorage::from_runtime_config()?.store_id().into()],
        )).one(db).await?);
    }
    let owner = OwnedUpload::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id, project_id, CASE WHEN object_key=$1 THEN content_type ELSE 'image/png' END AS content_type
         FROM multipart_uploads WHERE object_key=$1 OR thumbnail_key=$1",
        [object_key.into()],
    ))
    .one(db)
    .await?;
    if owner.is_some() || !object_key.contains('/') {
        return Ok(owner);
    }
    // Only server-generated form media can inherit a source's owner. Client-supplied
    // URLs and storage keys never establish ownership, including for pre-migration files.
    let owners = OwnedUpload::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT DISTINCT u.workspace_id, u.project_id, NULL::text AS content_type FROM form_attachments a
         JOIN multipart_uploads u ON a.workspace_id=u.workspace_id AND a.project_id=u.project_id AND
             split_part(a.url,'?',1) IN ('/api/v1/uploads/' || u.object_key, '/uploads/' || u.object_key)
         WHERE a.media_metadata @> $1::text::jsonb OR a.media_metadata @> $2::text::jsonb
            OR a.media_metadata @> $3::text::jsonb LIMIT 2",
        [
            json!({"thumbnail":{"object_key":object_key,"source":"server"}})
                .to_string()
                .into(),
            json!({"preview":{"object_key":object_key,"source":"server"}})
                .to_string()
                .into(),
            json!({"variants":[{"policy":{"object_key":object_key,"source":"server"}}]})
                .to_string()
                .into(),
        ],
    ))
    .all(db)
    .await?;
    Ok(if owners.len() == 1 {
        owners.into_iter().next()
    } else {
        None
    })
}

pub(super) async fn record(
    state: &AppState,
    scope: UploadScope,
    uploader_id: Uuid,
    bot: bool,
    uploaded: &UploadResponse,
    size: i64,
    mime: &str,
) -> Result<(), ApiError> {
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO multipart_uploads (object_key, thumbnail_key, workspace_id, project_id,
         uploader_id, uploader_kind, size_bytes, content_type) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            [
                uploaded.object_key.as_str().into(),
                uploaded.thumbnail_object_key.clone().into(),
                scope.workspace_id.into(),
                scope.project_id.into(),
                uploader_id.into(),
                (if bot { "bot" } else { "user" }).into(),
                size.into(),
                mime.into(),
            ],
        ))
        .await?;
    Ok(())
}
