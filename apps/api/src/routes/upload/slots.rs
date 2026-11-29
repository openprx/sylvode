//! Issue a bounded, one-time capability for one project and one media object.
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use rand::{RngCore, rngs::OsRng};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{MAX_UPLOAD_BYTES, is_image_extension, media, thumbnail_file_name};
use crate::{
    error::ApiError,
    locks::{self, WriterTarget, WsMode},
    middleware::{
        bot_auth::BotAuthContext,
        scoped_bot::{Level, Secondary, ensure_bot_level},
        write_credential::WriteCredential,
    },
    response::ApiResponse,
    services::object_storage::ObjectStorage,
};

mod receive;
pub use receive::put;
#[cfg(test)]
mod tests;

pub(super) fn refusal(status: StatusCode, code: &'static str) -> ApiError {
    ApiError::Coded {
        status: i32::from(status.as_u16()),
        code,
        message: code.replace('_', " "),
        details: None,
    }
}

// The raw PUT client (including curl --fail-with-body) consumes HTTP status as well as the envelope.
fn response(error: ApiError) -> Response {
    let mut out = error.into_response();
    let status = out
        .extensions()
        .get::<crate::response::OperationResponseMeta>()
        .and_then(|meta| u16::try_from(meta.business_code).ok())
        .and_then(|value| StatusCode::from_u16(value).ok())
        .filter(|status| status.is_client_error() || status.is_server_error())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    *out.status_mut() = status;
    if status == StatusCode::SERVICE_UNAVAILABLE {
        out.headers_mut().insert(
            axum::http::header::RETRY_AFTER,
            axum::http::HeaderValue::from_static("1"),
        );
    }
    out
}

fn sql(query: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, values)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUploadSlotRequest {
    pub filename: String,
    pub size_bytes: i64,
}

fn upload_origin(uri: &Uri, headers: &HeaderMap) -> Result<String, ApiError> {
    if let Some(public) = &crate::config::runtime().public_url {
        return Ok(public.trim_end_matches('/').to_owned());
    }
    let host = uri
        .authority()
        .map(axum::http::uri::Authority::as_str)
        .or_else(|| headers.get("host").and_then(|h| h.to_str().ok()))
        .ok_or_else(|| ApiError::invalid_update("missing request host"))?;
    let scheme = if crate::forms::secrets::transport::current().is_some_and(|origin| origin.tls) {
        "https"
    } else {
        uri.scheme_str().unwrap_or("http")
    };
    let origin = format!("{scheme}://{host}");
    let url = url::Url::parse(&origin).map_err(|_| ApiError::invalid_update("invalid request origin"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.has_host()
    {
        return Err(ApiError::invalid_update("invalid request origin"));
    }
    Ok(url.origin().ascii_serialization())
}

pub async fn create(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project): Path<Uuid>,
    uri: Uri,
    headers: HeaderMap,
    Json(input): Json<CreateUploadSlotRequest>,
) -> Response {
    match issue(&state, &claims, bot.as_deref(), project, &uri, &headers, &input).await {
        Ok(slot) => (StatusCode::CREATED, ApiResponse::success(slot)).into_response(),
        Err(error) => response(error),
    }
}

async fn issue(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    project: Uuid,
    uri: &Uri,
    headers: &HeaderMap,
    input: &CreateUploadSlotRequest,
) -> Result<Value, ApiError> {
    let credential = WriteCredential::presented_for_write()?;
    let kind = match (&credential, bot) {
        (WriteCredential::Bot { .. }, Some(_)) => "bot",
        (WriteCredential::Session { .. }, None) => "user",
        _ => return Err(ApiError::forbidden("upload requires a bot or user credential")),
    };
    let actor = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::unauthenticated("invalid subject"))?;
    let size = input.size_bytes;
    if !(1..=i64::try_from(MAX_UPLOAD_BYTES).map_err(|_| ApiError::Internal)?).contains(&size) {
        return Err(refusal(StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large"));
    }
    let name = input.filename.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if matches!(name, "" | "." | "..")
        || input.filename.chars().count() > 200
        || input.filename.chars().any(char::is_control)
    {
        return Err(refusal(StatusCode::BAD_REQUEST, "upload_invalid_name"));
    }
    let ext =
        media::extension(name).ok_or_else(|| refusal(StatusCode::UNSUPPORTED_MEDIA_TYPE, "upload_type_unsupported"))?;
    let ct = media::content_type(ext);
    let origin = upload_origin(uri, headers)?;
    let (locks, _) = WriterTarget::Project(project).begin(state, claims, bot).await?;
    let ws = locks.workspace();
    locks
        .tx()
        .query_one(sql(
            "SELECT 1 FROM projects WHERE workspace_id=$1 AND id=$2",
            vec![ws.into(), project.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::not_found("project unavailable"))?;
    ensure_bot_level(
        locks.tx(),
        bot.map(|b| b.bot_id),
        Secondary::Project(project),
        Level::Write,
    )
    .await?;
    let store = ObjectStorage::from_runtime_config()?;
    let expired = locks
        .tx()
        .query_all(sql(
            "DELETE FROM upload_slots WHERE id IN (
            SELECT id FROM upload_slots WHERE workspace_id=$1 AND state<>'complete'
                AND expires_at < now()-interval '1 hour' ORDER BY expires_at, id LIMIT 20
         ) AND state<>'complete' RETURNING object_key, thumbnail_key",
            vec![ws.into()],
        ))
        .await?;
    locks
        .tx()
        .execute(sql(
            "UPDATE upload_slots SET state='failed' WHERE actor_id=$1 AND (
            (state='issued' AND expires_at<=now()) OR
            (state='receiving' AND expires_at < now()-interval '1 hour')
         )",
            vec![actor.into()],
        ))
        .await?;
    let mut secret = [0u8; 32];
    OsRng.try_fill_bytes(&mut secret).map_err(|_| ApiError::Internal)?;
    let token = format!("svu_{}", URL_SAFE_NO_PAD.encode(secret));
    let digest = Sha256::digest(token.as_bytes()).to_vec();
    // Distinct from legacy multipart UUIDv4 keys even after a project cascade removes its row.
    let id = uuid::Builder::from_custom_bytes(*Uuid::new_v4().as_bytes()).into_uuid();
    let object = format!("{id}.{ext}");
    let thumb = is_image_extension(ext).then(|| format!("thumbnails/{}", thumbnail_file_name(&object)));
    let fingerprint = serde_json::to_value(&credential).map_err(|_| ApiError::Internal)?;
    let mut expires: Option<Timestamp> = None;
    for position in 1_i16..=8 {
        let row = locks
            .tx()
            .query_one(sql(
                "INSERT INTO upload_slots(id, token_hash, workspace_id, project_id, actor_kind, actor_id,
                credential_fingerprint, original_name, ext, content_type, size_bytes, quota_position,
                object_key, thumbnail_key)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)
             ON CONFLICT(actor_id,quota_position) WHERE state IN ('issued','receiving')
             DO NOTHING RETURNING expires_at",
                vec![
                    id.into(),
                    digest.clone().into(),
                    ws.into(),
                    project.into(),
                    kind.into(),
                    actor.into(),
                    fingerprint.clone().into(),
                    name.into(),
                    ext.into(),
                    ct.into(),
                    size.into(),
                    position.into(),
                    object.clone().into(),
                    thumb.clone().into(),
                ],
            ))
            .await?;
        if let Some(row) = row {
            expires = Some(row.try_get("", "expires_at")?);
            break;
        }
    }
    locks.commit().await?;
    let cleanup = async {
        for row in expired {
            let key: String = row.try_get("", "object_key")?;
            let thumbnail: Option<String> = row.try_get("", "thumbnail_key")?;
            remove_objects(&store, &key, thumbnail.as_deref()).await;
        }
        Ok::<(), ApiError>(())
    };
    if let Ok(result) = tokio::time::timeout(std::time::Duration::from_secs(2), cleanup).await {
        result?;
    } else {
        tracing::warn!("expired upload object cleanup timed out");
    }
    let expires = expires.ok_or_else(|| refusal(StatusCode::TOO_MANY_REQUESTS, "upload_slots_exhausted"))?;
    let url = format!("{origin}/api/v1/upload-slots/{id}");
    let quoted_url = url.replace('\'', "'\\''");
    let curl = format!(
        "curl --fail-with-body -X PUT -H 'X-Upload-Token: {token}' -H 'Content-Type: {ct}' --data-binary @<LOCAL_PATH> '{quoted_url}'"
    );
    Ok(
        json!({"file_id":id,"upload_url":url,"method":"PUT","header_name":"X-Upload-Token","upload_token":token,
        "content_type":ct,"expires_at":expires,"max_bytes":MAX_UPLOAD_BYTES,"curl":curl}),
    )
}

async fn remove_objects(store: &ObjectStorage, key: &str, thumbnail: Option<&str>) {
    for key in std::iter::once(key).chain(thumbnail) {
        if let Err(error) = store.delete(key).await {
            tracing::warn!(%error, %key, "upload object cleanup failed");
        }
    }
}

#[derive(sea_orm::FromQueryResult)]
pub(super) struct Download {
    pub(super) original_name: String,
    ext: String,
}
impl Download {
    pub(super) fn headers(&self, thumbnail: bool) -> Result<HeaderMap, ApiError> {
        use axum::http::{HeaderValue, header};
        let ext = if thumbnail { "png" } else { &self.ext };
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(media::content_type(ext)));
        headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox; default-src 'none'"),
        );
        if !media::inline(ext) {
            let name: String = url::form_urlencoded::byte_serialize(self.original_name.as_bytes()).collect();
            let value = format!(
                "attachment; filename*=UTF-8''{}",
                name.replace('+', "%20").replace('*', "%2A")
            );
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&value).map_err(|_| ApiError::Internal)?,
            );
        }
        Ok(headers)
    }
}

// Legacy multipart uses UUIDv4. Slot objects must never fall back to unowned access, even if
// the writer is still receiving bytes, or teardown has deleted the ownership row.
pub(super) fn is_slot_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let stem = lower.strip_prefix("thumbnails/thumb-").unwrap_or(&lower);
    stem.split_once('.')
        .and_then(|(id, _)| Uuid::parse_str(id).ok())
        .is_some_and(|id| id.get_version_num() == 8)
}

pub(super) async fn download(db: &impl ConnectionTrait, key: &str) -> Result<Download, ApiError> {
    use sea_orm::FromQueryResult;
    Download::find_by_statement(sql(
        "SELECT original_name,ext FROM upload_slots WHERE state='complete' AND (object_key=$1 OR thumbnail_key=$1)",
        vec![key.into()],
    ))
    .one(db)
    .await?
    .ok_or_else(|| ApiError::not_found(super::UPLOAD_NOT_FOUND_MESSAGE))
}

pub(crate) async fn append_attachments(
    db: &impl ConnectionTrait,
    workspace: Uuid,
    project: Uuid,
    ids: &[Uuid],
    content: &mut String,
) -> Result<(), ApiError> {
    if ids.is_empty() {
        return Ok(());
    }
    let missing = || refusal(StatusCode::UNPROCESSABLE_ENTITY, "attachment_unavailable");
    if ids.len() > 10 {
        return Err(missing());
    }
    let rows = db
        .query_all(sql(
            "SELECT original_name, ext, object_key FROM upload_slots
         WHERE id=ANY($1) AND workspace_id=$2 AND project_id=$3 AND state='complete'
         ORDER BY array_position($1,id)",
            vec![ids.to_vec().into(), workspace.into(), project.into()],
        ))
        .await?;
    if rows.len() != ids.len() {
        return Err(missing());
    }
    for row in rows {
        let name: String = row.try_get("", "original_name")?;
        let ext: String = row.try_get("", "ext")?;
        let key: String = row.try_get("", "object_key")?;
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        if is_image_extension(&ext) {
            content.push('!');
        }
        content.push('[');
        // The comment renderer reads literal brackets as link syntax and has no backslash escapes.
        // Keep the original name in the download header and use a plain label in the comment.
        content.extend(name.chars().map(|ch| match ch {
            '[' => '(',
            ']' => ')',
            '*' => '∗',
            '`' => '\'',
            other => other,
        }));
        content.push_str("](/api/v1/uploads/");
        content.push_str(&key);
        content.push(')');
    }
    Ok(())
}
