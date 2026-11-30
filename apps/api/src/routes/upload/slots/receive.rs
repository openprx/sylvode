use super::{
    ApiError, AppState, ConnectionTrait, HeaderMap, IntoResponse, Json, Level, ObjectStorage, Path, Response,
    Secondary, Sha256, State, StatusCode, Uuid, Value, WriteCredential, WsMode, ensure_bot_level, json, locks, media,
    refusal, remove_objects, response, sql,
};
use crate::{
    locks::{WriteCredential as GuardCredential, WriterScope},
    middleware::bot_auth::{BotAuthContext, EventSurface},
};
use axum::body::{Body, to_bytes};
use sea_orm::{FromQueryResult, QueryResult};
use sha2::Digest;
use std::time::Duration;
use subtle::ConstantTimeEq as _;
use tokio::sync::Semaphore;

static BODIES: Semaphore = Semaphore::const_new(4);

#[derive(FromQueryResult)]
struct Slot {
    workspace_id: Uuid,
    project_id: Uuid,
    actor_id: Uuid,
    actor_kind: String,
    credential_fingerprint: Value,
    original_name: String,
    ext: String,
    size_bytes: i64,
    content_type: String,
    object_key: String,
    thumbnail_key: Option<String>,
    token_hash: Vec<u8>,
}

fn unavailable() -> ApiError {
    refusal(StatusCode::NOT_FOUND, "upload_slot_unavailable")
}
fn revoked() -> ApiError {
    refusal(StatusCode::FORBIDDEN, "upload_actor_revoked")
}
fn mismatch() -> ApiError {
    refusal(StatusCode::BAD_REQUEST, "upload_size_mismatch")
}
fn wrong_type() -> ApiError {
    refusal(StatusCode::UNSUPPORTED_MEDIA_TYPE, "upload_type_mismatch")
}

pub async fn put(State(state): State<AppState>, Path(id): Path<Uuid>, headers: HeaderMap, body: Body) -> Response {
    match receive(&state, id, &headers, body).await {
        Ok(data) => (StatusCode::CREATED, Json(data)).into_response(),
        Err(error) => response(error),
    }
}

async fn receive(state: &AppState, id: Uuid, headers: &HeaderMap, body: Body) -> Result<Value, ApiError> {
    let token = headers
        .get("x-upload-token")
        .filter(|token| token.as_bytes().len() == 47 && token.as_bytes().starts_with(b"svu_"))
        .ok_or_else(unavailable)?;
    let hash = Sha256::digest(token.as_bytes());
    let slot = Slot::find_by_statement(sql(
        "SELECT * FROM upload_slots WHERE id=$1 AND state='issued' AND expires_at>now()",
        vec![id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(unavailable)?;
    if !bool::from(hash.as_slice().ct_eq(&slot.token_hash)) {
        return Err(unavailable());
    }
    let size = headers
        .get("content-length")
        .ok_or_else(|| refusal(StatusCode::LENGTH_REQUIRED, "upload_length_required"))?
        .to_str()
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(mismatch)?;
    let expected = u64::try_from(slot.size_bytes).map_err(|_| ApiError::Internal)?;
    if size > expected {
        return Err(refusal(StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large"));
    }
    if size != expected {
        return Err(mismatch());
    }
    let _permit = BODIES
        .try_acquire()
        .map_err(|_| refusal(StatusCode::SERVICE_UNAVAILABLE, "upload_busy"))?;
    let credential: WriteCredential =
        serde_json::from_value(slot.credential_fingerprint.clone()).map_err(|_| ApiError::Internal)?;
    let store = ObjectStorage::from_runtime_config()?;
    credential
        .scope(claim_and_write(state, id, &hash, &slot, headers, body, &store))
        .await
}

async fn claim_and_write(
    state: &AppState,
    id: Uuid,
    hash: &[u8],
    slot: &Slot,
    headers: &HeaderMap,
    body: Body,
    store: &ObjectStorage,
) -> Result<Value, ApiError> {
    let locks = locks::begin(&state.db, slot.workspace_id, WsMode::Guard).await?;
    let locks = locks.upload_quota(slot.actor_id).await?;
    let claimed = locks
        .tx()
        .execute(sql(
            "UPDATE upload_slots SET state='receiving'
         WHERE id=$1 AND token_hash=$2 AND state='issued' AND expires_at>clock_timestamp()",
            vec![id.into(), hash.to_vec().into()],
        ))
        .await?;
    if claimed.rows_affected() != 1 {
        return Err(unavailable());
    }
    locks.commit().await?;
    let dimensions = match write(state, id, slot, headers, body, store).await {
        Ok(dimensions) => dimensions,
        Err(error) => {
            discard(state, id, slot, store).await?;
            return Err(error);
        }
    };
    let download_url = |key: &str| {
        if slot.actor_kind == "bot" {
            let name = key.strip_prefix("thumbnails/").unwrap_or(key);
            format!("/api/v1/projects/{}/uploads/{name}", slot.project_id)
        } else {
            format!("/api/v1/uploads/{key}")
        }
    };
    let mut result = json!({
        "file_id": id, "url": download_url(&slot.object_key), "filename": slot.original_name,
        "size": slot.size_bytes, "content_type": slot.content_type, "inline": media::inline(&slot.ext)
    });
    if let (Some(key), Some(object)) = (&slot.thumbnail_key, result.as_object_mut()) {
        object.insert("thumbnail_url".into(), json!(download_url(key)));
    }
    if let (Some((width, height)), Some(object)) = (dimensions, result.as_object_mut()) {
        object.insert("width".into(), json!(width));
        object.insert("height".into(), json!(height));
    }
    Ok(result)
}

// A failed COMMIT can have an unknown outcome. Never discard a completed upload.
// If teardown removed the workspace or the project, the UUID cannot be reissued.
async fn discard(state: &AppState, id: Uuid, slot: &Slot, store: &ObjectStorage) -> Result<(), ApiError> {
    let guard = locks::begin(&state.db, slot.workspace_id, WsMode::Guard).await;
    if let Ok(locks) = guard {
        let updated = locks
            .tx()
            .execute(sql(
                "UPDATE upload_slots SET state='failed' WHERE id=$1 AND state='receiving'",
                vec![id.into()],
            ))
            .await?;
        if updated.rows_affected() == 0
            && locks
                .tx()
                .query_one(sql(
                    "SELECT 1 FROM upload_objects WHERE object_key=$1",
                    vec![slot.object_key.as_str().into()],
                ))
                .await?
                .is_some()
        {
            return Ok(());
        }
        locks.commit().await?;
    } else if let Err(error) = guard
        && error.kind() != crate::error::ApiErrorKind::NotFound
    {
        return Err(error);
    }
    remove_objects(store, &slot.object_key, slot.thumbnail_key.as_deref()).await;
    Ok(())
}

async fn write(
    state: &AppState,
    id: Uuid,
    slot: &Slot,
    headers: &HeaderMap,
    body: Body,
    store: &ObjectStorage,
) -> Result<Option<(u32, u32)>, ApiError> {
    if headers.get("content-type").and_then(|v| v.to_str().ok()) != Some(&slot.content_type) {
        return Err(wrong_type());
    }
    let expected = usize::try_from(slot.size_bytes).map_err(|_| ApiError::Internal)?;
    let bytes = tokio::time::timeout(Duration::from_mins(5), to_bytes(body, expected))
        .await
        .map_err(|_| mismatch())?
        .map_err(|e| {
            use std::error::Error;
            if e.source()
                .is_some_and(<dyn Error>::is::<http_body_util::LengthLimitError>)
            {
                refusal(StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large")
            } else {
                mismatch()
            }
        })?;
    if bytes.len() != expected {
        return Err(mismatch());
    }
    let ext = slot.ext.clone();
    let bytes =
        tokio::task::spawn_blocking(move || media::matches(&ext, &bytes).then_some(bytes).ok_or_else(wrong_type))
            .await
            .map_err(|_| ApiError::Internal)??;
    let dimensions = if let Some(key) = &slot.thumbnail_key {
        let thumb = super::super::build_upload_thumbnail(bytes.to_vec())
            .await
            .map_err(|_| wrong_type())?;
        store.put(key, &thumb.bytes).await?;
        Some(thumb.dimensions)
    } else {
        None
    };
    store.put(&slot.object_key, &bytes).await?;
    finalize(state, id, slot, Sha256::digest(bytes).to_vec(), dimensions).await?;
    Ok(dimensions)
}

async fn finalize(
    state: &AppState,
    id: Uuid,
    slot: &Slot,
    sha: Vec<u8>,
    dimensions: Option<(u32, u32)>,
) -> Result<(), ApiError> {
    let locks = locks::begin(&state.db, slot.workspace_id, WsMode::Guard).await?;
    let credential = match WriteCredential::current()? {
        WriteCredential::Session {
            subject,
            version,
            expires: Some(expires_at),
            session,
        } if subject == slot.actor_id.to_string() => GuardCredential::Session {
            user: slot.actor_id,
            version,
            expires_at,
            session: Some(session),
        },
        WriteCredential::Bot { fingerprint, transport } => {
            let row: QueryResult = locks
                .tx()
                .query_one(sql(
                    "SELECT token_hash FROM workspace_bots WHERE id=$1 AND workspace_id=$2
                 AND encode(sha256(convert_to(token_hash,'UTF8')),'hex')=$3",
                    vec![slot.actor_id.into(), slot.workspace_id.into(), fingerprint.into()],
                ))
                .await?
                .ok_or_else(revoked)?;
            let context = BotAuthContext {
                bot_id: slot.actor_id,
                workspace_id: slot.workspace_id,
                permissions: Vec::new(),
                surface: EventSurface::from_bot_credential_label(&transport).ok_or_else(revoked)?,
                tool_name: None,
                request_id: id,
            };
            GuardCredential::Bot {
                context,
                token_hash: row.try_get("", "token_hash")?,
            }
        }
        _ => return Err(revoked()),
    };
    let bot = credential.bot_id();
    let (locks, _) = locks
        .credential(&credential, WriterScope::Project)
        .await
        .map_err(actor_error)?;
    ensure_bot_level(locks.tx(), bot, Secondary::Project(slot.project_id), Level::Write)
        .await
        .map_err(actor_error)?;
    let done = locks
        .tx()
        .execute(sql(
            "WITH published AS (
                 INSERT INTO upload_objects (object_key,thumbnail_key,workspace_id,project_id,
                     uploader_id,uploader_kind,size_bytes,content_type,original_name,image_width,image_height)
                 SELECT object_key,thumbnail_key,workspace_id,project_id,
                     actor_id,actor_kind,size_bytes,content_type,original_name,$3,$4
                 FROM upload_slots WHERE id=$1 AND state='receiving'
                 RETURNING object_key
             )
             UPDATE upload_slots SET state='complete',sha256=$2,completed_at=now(),
                 published_key=published.object_key,object_key=NULL,thumbnail_key=NULL,original_name=NULL
             FROM published WHERE id=$1 AND state='receiving'",
            vec![
                id.into(),
                sha.into(),
                dimensions.map(|d| i64::from(d.0)).into(),
                dimensions.map(|d| i64::from(d.1)).into(),
            ],
        ))
        .await?;
    if done.rows_affected() != 1 {
        return Err(unavailable());
    }
    locks.commit().await
}

fn actor_error(error: ApiError) -> ApiError {
    use crate::error::ApiErrorKind::{Forbidden, NotFound, Unauthenticated};
    if matches!(error.kind(), Forbidden | Unauthenticated | NotFound) {
        revoked()
    } else {
        error
    }
}
