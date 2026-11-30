use super::UploadAccess;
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
    workspace_id: Option<Uuid>,
    project_id: Option<Uuid>,
    avatar_user_id: Option<Uuid>,
    content_type: Option<String>,
    measure_legacy: bool,
    original_name: Option<String>,
}

impl OwnedUpload {
    /// SQL cannot inspect the configured object store during migration. Measure on the first authorized read.
    pub(super) async fn verified_type(
        &self,
        state: &AppState,
        key: &str,
        bytes: &[u8],
    ) -> Result<Option<&str>, ApiError> {
        if !self.measure_legacy {
            return Ok(self.content_type.as_deref());
        }
        let mime = super::extension_from_filename(key)
            .filter(|ext| super::media::matches(ext, bytes))
            .map_or("application/octet-stream", super::media::content_type);
        let size = i64::try_from(bytes.len()).map_err(|_| ApiError::Internal)?;
        state
            .db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE multipart_uploads SET size_bytes=$2,content_type=$3
             WHERE object_key=$1 AND uploader_kind='unknown' AND content_type IS NULL",
                [key.into(), size.into(), mime.into()],
            ))
            .await?;
        Ok(Some(mime))
    }

    pub(super) const fn project_id(&self) -> Option<Uuid> {
        self.project_id
    }

    /// The uploader's file name, recorded for slot uploads only.
    pub(super) fn original_name(&self) -> Option<&str> {
        self.original_name.as_deref()
    }

    fn scope(&self) -> Option<UploadScope> {
        Some(UploadScope {
            workspace_id: self.workspace_id?,
            project_id: self.project_id,
        })
    }

    pub(super) async fn authorize(&self, state: &AppState, access: &UploadAccess) -> Result<(), ApiError> {
        if let Some(scope) = self.scope() {
            scope.authorize(state, access, Level::Read).await?;
            return Ok(());
        }
        let claims = access
            .claims
            .as_ref()
            .ok_or_else(|| ApiError::Unauthorized("missing access token".into()))?;
        let reader = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user".into()))?;
        let bound_workspace = access
            .bot
            .as_ref()
            .map(|bot| bot.workspace_id)
            .or_else(|| crate::oauth::delegated::current().map(|app| app.workspace_id))
            .or_else(|| crate::extensions::current_cover().map(|cover| cover.workspace_id()));
        state
            .db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM workspace_members a JOIN workspace_members r USING (workspace_id)
             WHERE a.user_id=$1 AND r.user_id=$2 AND ($3::uuid IS NULL OR r.workspace_id=$3) LIMIT 1",
                [self.avatar_user_id.into(), reader.into(), bound_workspace.into()],
            ))
            .await?
            .ok_or_else(|| ApiError::not_found(super::UPLOAD_NOT_FOUND_MESSAGE))?;
        Ok(())
    }
}

pub async fn resolve_upload_object_owner(state: &AppState, object_key: &str) -> Result<Option<UploadScope>, ApiError> {
    Ok(lookup(state, object_key).await?.and_then(|owner| owner.scope()))
}

pub(super) async fn lookup(state: &AppState, object_key: &str) -> Result<Option<OwnedUpload>, ApiError> {
    let db = &state.db;
    if object_key.starts_with("signatures/") {
        return Ok(OwnedUpload::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT o.workspace_id, o.project_id, false AS measure_legacy, NULL::uuid AS avatar_user_id, 'image/png'::text AS content_type, NULL::text AS original_name FROM form_signature_objects o JOIN form_records r ON r.id=o.record_id AND r.form_id=o.form_id
             WHERE o.object_key=$1 AND o.state='attached' AND o.store_id=$2",
            [object_key.into(), ObjectStorage::from_runtime_config()?.store_id().into()],
        )).one(db).await?);
    }
    // Multipart owners and completed slots answer through the same row shape. Their keys never
    // collide: slot ids are UUIDv8, multipart ids UUIDv4.
    let mut owners = OwnedUpload::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id, project_id, avatar_user_id, (uploader_kind='unknown' AND content_type IS NULL) AS measure_legacy,
             CASE WHEN object_key=$1 THEN content_type ELSE 'image/png' END AS content_type, NULL::text AS original_name
         FROM multipart_uploads WHERE object_key=$1 OR thumbnail_key=$1
         UNION ALL
         SELECT workspace_id, project_id, NULL::uuid, false, CASE WHEN object_key=$1 THEN content_type ELSE 'image/png' END,
             CASE WHEN object_key=$1 THEN original_name END
         FROM upload_slots WHERE state='complete' AND (object_key=$1 OR thumbnail_key=$1)
         LIMIT 2",
        [object_key.into()],
    ))
    .all(db)
    .await?;
    if owners.len() > 1 {
        return Ok(None);
    }
    let owner = owners.pop();
    // A slot object never inherits an owner: it is served only while its slot is complete.
    if owner.is_some() || !object_key.contains('/') || super::slots::is_slot_key(object_key) {
        return Ok(owner);
    }
    // Only server-generated form media can inherit a source's owner. Client-supplied
    // URLs and storage labels cannot grant a new derivative an independent scope.
    let owners = OwnedUpload::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT DISTINCT u.workspace_id, u.project_id, false AS measure_legacy, NULL::uuid AS avatar_user_id, NULL::text AS content_type, NULL::text AS original_name FROM form_attachments a
         JOIN multipart_uploads u ON a.workspace_id=u.workspace_id AND a.project_id=u.project_id AND
             split_part(trim(a.url),'?',1) IN ('/api/v1/uploads/' || u.object_key, '/uploads/' || u.object_key)
         WHERE NOT EXISTS (SELECT 1 FROM multipart_legacy_conflicts WHERE object_key=$4) AND (a.media_metadata @> $1::text::jsonb OR a.media_metadata @> $2::text::jsonb
            OR a.media_metadata @> $3::text::jsonb) LIMIT 2",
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
            object_key.into(),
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
