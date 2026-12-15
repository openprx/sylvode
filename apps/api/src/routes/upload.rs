// Domain-specific local names remain explicit for audit readability.
// Extension matching stays case-sensitive to preserve the established upload and media policy.
#![allow(clippy::case_sensitive_file_extension_comparisons, clippy::similar_names)]

mod media;
mod ownership;
mod publication;
pub(crate) use publication::cleanup_pending;
#[cfg(test)]
mod ownership_tests;
use crate::middleware::scoped_bot::{BotAccess, Level};
pub use ownership::UploadScope;
pub(crate) use ownership::resolve_upload_object_owner;

use axum::{
    body::Bytes,
    extract::{FromRequestParts, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use hmac::{Hmac, Mac};
use image::{ImageFormat, ImageReader};
use platform::timestamp::Timestamp;
use platform::{app::AppState, auth::JwtClaims};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{convert::Infallible, io::Cursor};
use time::Duration;
use uuid::Uuid;

use crate::{
    error::ApiError,
    middleware::bot_auth::{BotAuthContext, bot_or_user_auth_middleware},
    response::ApiResponse,
    services::object_storage::ObjectStorage,
};

pub mod slots;
pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;
pub const MIN_UPLOAD_BYTES: usize = 1024 * 1024;
pub const HARD_MAX_UPLOAD_BYTES: usize = 1024 * 1024 * 1024;
pub(crate) const THUMBNAIL_MAX_DIMENSION: u32 = 320;

/// Parse an optional `SV_MAX_UPLOAD_BYTES` value, defaulting to 50 MiB and clamping to 1 MiB..=1 GiB.
pub fn parse_max_upload_bytes(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map_or(MAX_UPLOAD_BYTES, |value| {
            value.clamp(MIN_UPLOAD_BYTES, HARD_MAX_UPLOAD_BYTES)
        })
}

/// Configured upload size limit in bytes (`SV_MAX_UPLOAD_BYTES`, default 50 MiB, clamped to 1 MiB..=1 GiB).
pub fn max_upload_bytes() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| parse_max_upload_bytes(std::env::var("SV_MAX_UPLOAD_BYTES").ok().as_deref()))
}
const SIGNATURE_SIGNED_DOWNLOAD_TTL_MINUTES: i64 = 10;
const SUPPORTED_FILE_TYPES_MESSAGE: &str =
    "only png/jpg/gif/webp/mp4/webm/mov/avi/zip/gz/tar.gz/log/txt/pdf/json/csv/xml are supported";
const UPLOAD_PATH_PREFIXES: [&str; 2] = ["/api/v1/uploads/", "/uploads/"];
const UPLOAD_DERIVATIVE_PREFIXES: [&str; 4] = ["thumbnails/", "previews/", "variants/", "signatures/"];
const UPLOAD_NOT_FOUND_MESSAGE: &str = "file not found";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageDerivativeFormat {
    Png,
    Jpeg,
    Webp,
}

#[derive(Serialize)]
pub struct UploadResponse {
    pub url: String,
    pub filename: String,
    pub storage_backend: String,
    pub object_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_object_key: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SignatureDownloadQuery {
    pub expires: i64,
    pub signature: String,
}

#[derive(Debug, Serialize)]
pub struct SignatureSignedDownloadResponse {
    pub url: String,
    pub expires_at: platform::timestamp::Timestamp,
}

/// Query parameters accepted by every uploaded-object download route.
#[derive(Debug, Default, Deserialize)]
pub struct UploadAccessQuery {
    pub expires: Option<i64>,
    pub signature: Option<String>,
}

#[derive(Debug)]
pub struct UploadAccess {
    claims: Option<JwtClaims>,
    bot: Option<BotAuthContext>,
    bot_access: Option<BotAccess>,
}

impl<S> FromRequestParts<S> for UploadAccess
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    fn from_request_parts(parts: &mut Parts, _state: &S) -> impl Future<Output = Result<Self, Self::Rejection>> {
        std::future::ready(Ok(Self {
            claims: parts.extensions.get::<JwtClaims>().cloned(),
            bot: parts.extensions.get::<BotAuthContext>().cloned(),
            bot_access: parts.extensions.get::<BotAccess>().copied(),
        }))
    }
}

impl UploadAccess {
    /// The one ownership check of every download. `project` pins the project-bound readback route.
    async fn authorize(
        &self,
        state: &AppState,
        object_key: &str,
        project: Option<Uuid>,
    ) -> Result<ownership::OwnedUpload, ApiError> {
        let owner = ownership::lookup(state, object_key)
            .await?
            .filter(|owner| project.is_none_or(|p| owner.project_id() == Some(p)))
            .ok_or_else(|| ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE))?;
        owner.authorize(state, self).await.map_err(|err| match err {
            ApiError::Database(_) | ApiError::Internal => err,
            _ => ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE),
        })?;
        Ok(owner)
    }
}

/// Validate supplied object signatures and authenticate the live reader on both URL prefixes.
pub async fn uploads_access_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let query = Query::<UploadAccessQuery>::try_from_uri(req.uri()).map_or_default(|Query(query)| query);
    let (Some(expires), Some(signature)) = (query.expires, query.signature.as_deref()) else {
        return bot_or_user_auth_middleware(State(state), req, next).await;
    };
    let object_key =
        upload_object_key_from_path(req.uri().path()).ok_or_else(|| ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE))?;
    verify_upload_download_signature(
        state.cfg.jwt_secret.expose(),
        &object_key,
        expires,
        signature,
        Timestamp::now().unix_timestamp(),
    )?;
    bot_or_user_auth_middleware(State(state), req, next).await
}

/// POST /api/v1/upload - Upload files for markdown content
pub async fn upload_file(
    State(state): State<AppState>,
    access: UploadAccess,
    Query(scope): Query<UploadScope>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    scope.authorize(&state, &access, Level::Write).await?;
    let claims = access
        .claims
        .as_ref()
        .ok_or_else(|| ApiError::Unauthorized("missing access token".into()))?;
    let credential = crate::locks::WriteCredential::from_auth(claims, access.bot.as_ref())?;
    let uploaded = upload_file_from_multipart(&state, scope, &credential, headers, body).await?;
    Ok(ApiResponse::success(uploaded))
}

async fn upload_file_from_multipart(
    state: &AppState,
    scope: UploadScope,
    credential: &crate::locks::WriteCredential,
    headers: HeaderMap,
    body: Bytes,
) -> Result<UploadResponse, ApiError> {
    let object_storage = ObjectStorage::from_runtime_config()?;
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::BadRequest("missing content-type header".to_string()))?;

    let boundary = parse_boundary(content_type)?;
    let part = extract_file_part(&body, &boundary)?;

    if part.data.is_empty() {
        return Err(ApiError::BadRequest("file is empty".to_string()));
    }
    let max_bytes = max_upload_bytes();
    if part.data.len() > max_bytes {
        return Err(ApiError::BadRequest(format!(
            "file size must be less than or equal to {max_bytes} bytes"
        )));
    }

    let ext = resolve_file_extension(part.filename.as_deref(), part.content_type.as_deref())
        .ok_or_else(|| ApiError::BadRequest(SUPPORTED_FILE_TYPES_MESSAGE.to_string()))?;

    if !media::matches(ext, &part.data) {
        return Err(ApiError::bad_request_coded(
            "upload_type_mismatch",
            "file content does not match its type",
        ));
    }
    let file_name = format!("{}.{}", Uuid::new_v4(), ext);

    let thumbnail = if is_image_extension(ext) {
        let thumbnail_name = thumbnail_file_name(&file_name);
        let thumbnail_key = format!("thumbnails/{thumbnail_name}");
        let thumbnail = build_upload_thumbnail(part.data.clone()).await?;

        Some((
            format!("/api/v1/uploads/thumbnails/{thumbnail_name}"),
            thumbnail_key,
            thumbnail,
        ))
    } else {
        None
    };

    let reference = object_storage.reference(&file_name);
    let uploaded = UploadResponse {
        url: format!("/api/v1/uploads/{file_name}"),
        filename: file_name,
        storage_backend: reference.backend,
        object_key: reference.key,
        thumbnail_url: thumbnail.as_ref().map(|(url, _, _)| url.clone()),
        thumbnail_object_key: thumbnail.as_ref().map(|(_, key, _)| key.clone()),
    };
    let publication = publication::Publication {
        scope,
        credential,
        upload: &uploaded,
    };
    publication
        .stage(
            state,
            &object_storage,
            &part.data,
            thumbnail.as_ref().map(|(_, _, image)| image.bytes.as_slice()),
            media::content_type(ext),
        )
        .await?;
    #[cfg(test)]
    ownership_tests::before_publish(&uploaded.object_key).await;
    publication
        .publish(state, thumbnail.as_ref().map(|(_, _, image)| image.dimensions))
        .await?;
    Ok(uploaded)
}

/// GET /`uploads/:file_name` - Serve uploaded file
pub async fn get_uploaded_file(
    State(state): State<AppState>,
    access: UploadAccess,
    Path(file_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    owned_download(&state, &access, &file_name, None, None, &headers).await
}

/// GET /`uploads/thumbnails/:file_name` - Serve uploaded thumbnail derivative
pub async fn get_uploaded_thumbnail(
    State(state): State<AppState>,
    access: UploadAccess,
    Path(file_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    owned_download(&state, &access, &file_name, Some("thumbnails/"), None, &headers).await
}

/// GET /`uploads/previews/:file_name` - Serve uploaded preview derivative
pub async fn get_uploaded_preview(
    State(state): State<AppState>,
    access: UploadAccess,
    Path(file_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    owned_download(&state, &access, &file_name, Some("previews/"), None, &headers).await
}

/// GET /`uploads/variants/:file_name` - Serve uploaded configured variant derivative
pub async fn get_uploaded_variant(
    State(state): State<AppState>,
    access: UploadAccess,
    Path(file_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    owned_download(&state, &access, &file_name, Some("variants/"), None, &headers).await
}

/// GET /`projects/:project_id/uploads/:file_name` - Project-bound readback of an upload
/// (thumbnails are named `thumb-*`); an object of another project is not found.
pub async fn get_project_upload(
    State(state): State<AppState>,
    access: UploadAccess,
    Path((project, file_name)): Path<(Uuid, String)>,
    headers: HeaderMap,
) -> Response {
    let directory = file_name.starts_with("thumb-").then_some("thumbnails/");
    owned_download(&state, &access, &file_name, directory, Some(project), &headers).await
}

/// The single download path of every multipart and slot object and their derivatives: one
/// ownership lookup, one refusal (HTTP 404 with the coded `not_found` body) and one header set.
async fn owned_download(
    state: &AppState,
    access: &UploadAccess,
    file_name: &str,
    directory: Option<&str>,
    project: Option<Uuid>,
    headers: &HeaderMap,
) -> Response {
    let result: Result<Response, ApiError> = async {
        ensure_upload_file_name(file_name)?;
        let key = format!("{}{file_name}", directory.unwrap_or_default());
        let owner = access.authorize(state, &key, project).await?;
        let data = ObjectStorage::from_runtime_config()?.get(&key).await.map_err(|error| {
            if error.kind() == crate::error::ApiErrorKind::NotFound {
                ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE)
            } else {
                error
            }
        })?;
        let mime = owner.verified_type(state, &key, &data).await?;
        download_response(&key, mime, owner.original_name(), data, headers.get(header::RANGE))
    }
    .await;
    result.unwrap_or_else(slots::response)
}

pub(crate) struct SiteImage {
    key: String,
    ext: &'static str,
    owner: ownership::OwnedUpload,
}

impl SiteImage {
    /// Read using the same ownership snapshot as the binding, form policy, row and attachment.
    pub(crate) async fn authorize(
        db: &impl sea_orm::ConnectionTrait,
        workspace: Uuid,
        project: Uuid,
        key: String,
    ) -> Result<Self, ApiError> {
        let missing = || ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE);
        ensure_upload_file_name(&key).map_err(|_| missing())?;
        let ext = media::extension(&key)
            .filter(|ext| matches!(*ext, "png" | "jpg" | "jpeg" | "gif" | "webp"))
            .ok_or_else(missing)?;
        let owner = ownership::lookup_with_conn(db, &key)
            .await?
            .filter(|o| {
                o.scope()
                    .is_some_and(|s| s.workspace_id == workspace && s.project_id == Some(project))
            })
            .ok_or_else(missing)?;
        Ok(Self { key, ext, owner })
    }

    pub(crate) async fn response(self, state: &AppState) -> Result<Response, ApiError> {
        let data = ObjectStorage::from_runtime_config()?.get(&self.key).await?;
        let mime = self.owner.verified_type(state, &self.key, &data).await?;
        if mime != Some(media::content_type(self.ext)) || !media::matches(self.ext, &data) {
            return Err(ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE));
        }
        download_response(&self.key, mime, None, data, None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteRangeResult {
    Single { start: usize, end: usize },
    FallbackFull,
    Unsatisfiable,
}

fn parse_unsigned_digits(raw: &str) -> Option<usize> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<usize>().ok()
}

/// Parse an RFC 9110 `Range` header for a single byte range.
/// Multi-range requests fall back to serving the full `200 OK` representation.
fn parse_byte_range(raw: &str, total: usize) -> ByteRangeResult {
    let Some((unit, rest)) = raw.trim().split_once('=') else {
        return ByteRangeResult::Unsatisfiable;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return ByteRangeResult::Unsatisfiable;
    }
    let spec = rest.trim();
    if spec.is_empty() {
        return ByteRangeResult::Unsatisfiable;
    }
    if spec.contains(',') {
        return ByteRangeResult::FallbackFull;
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return ByteRangeResult::Unsatisfiable;
    };
    let start_str = start_str.trim();
    let end_str = end_str.trim();
    if total == 0 {
        return ByteRangeResult::Unsatisfiable;
    }
    match (start_str.is_empty(), end_str.is_empty()) {
        // Suffix range: bytes=-suffix
        (true, false) => {
            let Some(suffix) = parse_unsigned_digits(end_str) else {
                return ByteRangeResult::Unsatisfiable;
            };
            if suffix == 0 {
                return ByteRangeResult::Unsatisfiable;
            }
            ByteRangeResult::Single {
                start: total.saturating_sub(suffix),
                end: total - 1,
            }
        }
        // Open-ended range: bytes=start-
        (false, true) => {
            let Some(start) = parse_unsigned_digits(start_str) else {
                return ByteRangeResult::Unsatisfiable;
            };
            if start >= total {
                return ByteRangeResult::Unsatisfiable;
            }
            ByteRangeResult::Single { start, end: total - 1 }
        }
        // Bounded range: bytes=start-end
        (false, false) => {
            let (Some(start), Some(end)) = (parse_unsigned_digits(start_str), parse_unsigned_digits(end_str)) else {
                return ByteRangeResult::Unsatisfiable;
            };
            if start >= total || start > end {
                return ByteRangeResult::Unsatisfiable;
            }
            ByteRangeResult::Single {
                start,
                end: end.min(total - 1),
            }
        }
        (true, true) => ByteRangeResult::Unsatisfiable,
    }
}

/// Response headers of every served upload. Only verified PNG, JPEG, GIF, `WebP`, MP4 and `WebM`
/// display inline; everything else downloads as an attachment, named when the owner records it.
fn download_response(
    name: &str,
    stored_type: Option<&str>,
    original_name: Option<&str>,
    data: Vec<u8>,
    range_header: Option<&HeaderValue>,
) -> Result<Response, ApiError> {
    // Sources carry their verified MIME from publication. Derivatives are encoded by the server.
    let ext = media::extension(name).filter(|ext| {
        stored_type.is_none_or(|mime| mime == media::content_type(ext))
            && (!media::inline(ext) || media::matches(ext, &data))
    });
    let inline = ext.is_some_and(media::inline);
    let mime = ext.map_or("application/octet-stream", media::content_type);
    let disposition = match (inline, original_name) {
        (true, _) => HeaderValue::from_static("inline"),
        (false, None) => HeaderValue::from_static("attachment"),
        (false, Some(original)) => {
            let encoded: String = url::form_urlencoded::byte_serialize(original.as_bytes()).collect();
            let value = format!(
                "attachment; filename*=UTF-8''{}",
                encoded.replace('+', "%20").replace('*', "%2A")
            );
            HeaderValue::from_str(&value).map_err(|_| ApiError::Internal)?
        }
    };
    let total = data.len();
    if let Some(raw_range) = range_header {
        let parsed = raw_range
            .to_str()
            .map_or(ByteRangeResult::Unsatisfiable, |value| parse_byte_range(value, total));
        match parsed {
            ByteRangeResult::Single { start, end } => {
                let slice = data.get(start..=end).ok_or(ApiError::Internal)?.to_vec();
                let content_range =
                    HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")).map_err(|_| ApiError::Internal)?;
                let content_length = HeaderValue::from_str(&slice.len().to_string()).map_err(|_| ApiError::Internal)?;
                return Ok((
                    StatusCode::PARTIAL_CONTENT,
                    [
                        (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
                        (header::CONTENT_DISPOSITION, disposition),
                        (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
                        (header::CONTENT_RANGE, content_range),
                        (header::CONTENT_LENGTH, content_length),
                        (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
                        (
                            header::CONTENT_SECURITY_POLICY,
                            HeaderValue::from_static("sandbox; default-src 'none'"),
                        ),
                        (header::CACHE_CONTROL, HeaderValue::from_static("private, no-store")),
                    ],
                    slice,
                )
                    .into_response());
            }
            ByteRangeResult::Unsatisfiable => {
                let content_range =
                    HeaderValue::from_str(&format!("bytes */{total}")).map_err(|_| ApiError::Internal)?;
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [
                        (header::CONTENT_RANGE, content_range),
                        (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
                        (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
                    ],
                    Vec::<u8>::new(),
                )
                    .into_response());
            }
            ByteRangeResult::FallbackFull => {}
        }
    }
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
            (header::CONTENT_DISPOSITION, disposition),
            (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("sandbox; default-src 'none'"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("private, no-store")),
        ],
        data,
    )
        .into_response())
}

/// GET /`uploads/signatures/:file_name` - Serve stored signature image
pub async fn get_uploaded_signature(
    State(state): State<AppState>,
    access: UploadAccess,
    Path(file_name): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    ensure_signature_file_name(&file_name)?;
    access
        .authorize(&state, &format!("signatures/{file_name}"), None)
        .await?;
    let data = read_signature_object(&file_name).await?;

    download_response(&file_name, None, None, data, None)
}

/// POST /api/v1/uploads/signatures/:file_name/signed-url - Create signed signature download URL
pub async fn create_uploaded_signature_signed_url(
    State(state): State<AppState>,
    access: UploadAccess,
    Path(file_name): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    ensure_signature_file_name(&file_name)?;
    access
        .authorize(&state, &format!("signatures/{file_name}"), None)
        .await?;
    let _ = read_signature_object(&file_name).await?;
    let expires_at = Timestamp::now() + Duration::minutes(SIGNATURE_SIGNED_DOWNLOAD_TTL_MINUTES);
    Ok(ApiResponse::success(signature_signed_download_response(
        state.cfg.jwt_secret.expose(),
        &file_name,
        expires_at,
    )?))
}

/// GET /`api/v1/uploads/signatures/:file_name/download` - Serve stored signature image after signed URL validation
pub async fn download_signed_uploaded_signature(
    State(state): State<AppState>,
    Path(file_name): Path<String>,
    Query(query): Query<SignatureDownloadQuery>,
) -> Result<impl IntoResponse, ApiError> {
    ensure_signature_file_name(&file_name)?;
    if query.expires < Timestamp::now().unix_timestamp() {
        return Err(ApiError::Unauthorized("signature download link expired".to_string()));
    }
    let expected = sign_signature_download(state.cfg.jwt_secret.expose(), &file_name, query.expires)?;
    if !constant_time_eq(expected.as_bytes(), query.signature.as_bytes()) {
        return Err(ApiError::Unauthorized(
            "invalid signature download signature".to_string(),
        ));
    }
    resolve_upload_object_owner(&state, &format!("signatures/{file_name}"))
        .await?
        .ok_or_else(|| ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE))?;
    let data = read_signature_object(&file_name).await?;

    download_response(&file_name, None, None, data, None)
}

pub(crate) fn is_image_extension(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "webp")
}

pub(crate) fn thumbnail_file_name(file_name: &str) -> String {
    let base_name = file_name.rsplit_once('.').map_or(file_name, |(base, _ext)| base);
    format!("thumb-{base_name}.png")
}

pub(crate) fn thumbnail_file_name_with_dimension_and_format(
    file_name: &str,
    max_dimension: u32,
    format: ImageDerivativeFormat,
) -> String {
    let base_name = file_name.rsplit_once('.').map_or(file_name, |(base, _ext)| base);
    format!("thumb-{base_name}-{max_dimension}.{}", format.extension())
}

pub(crate) fn preview_file_name_with_dimension_and_format(
    file_name: &str,
    max_dimension: u32,
    format: ImageDerivativeFormat,
) -> String {
    let base_name = file_name.rsplit_once('.').map_or(file_name, |(base, _ext)| base);
    format!("preview-{base_name}-{max_dimension}.{}", format.extension())
}

pub(crate) fn variant_file_name_with_dimension_and_format(
    kind: &str,
    file_name: &str,
    max_dimension: u32,
    format: ImageDerivativeFormat,
) -> String {
    let base_name = file_name.rsplit_once('.').map_or(file_name, |(base, _ext)| base);
    format!("variant-{kind}-{base_name}-{max_dimension}.{}", format.extension())
}

struct ImageDerivative {
    bytes: Vec<u8>,
    dimensions: (u32, u32),
}

async fn build_upload_thumbnail(data: Vec<u8>) -> Result<ImageDerivative, ApiError> {
    tokio::task::spawn_blocking(move || image_derivative(&data, THUMBNAIL_MAX_DIMENSION, ImageDerivativeFormat::Png))
        .await
        .map_err(|_| ApiError::Internal)?
}

pub(crate) async fn build_image_derivative_with_max_dimension_and_format(
    data: Vec<u8>,
    max_dimension: u32,
    format: ImageDerivativeFormat,
) -> Result<Vec<u8>, ApiError> {
    tokio::task::spawn_blocking(move || build_image_derivative_sync(&data, max_dimension, format))
        .await
        .map_err(|_| ApiError::Internal)?
}

pub(crate) async fn image_dimensions(data: Vec<u8>) -> Result<(u32, u32), ApiError> {
    tokio::task::spawn_blocking(move || image_dimensions_sync(&data))
        .await
        .map_err(|_| ApiError::Internal)?
}

fn build_image_derivative_sync(
    data: &[u8],
    max_dimension: u32,
    format: ImageDerivativeFormat,
) -> Result<Vec<u8>, ApiError> {
    Ok(image_derivative(data, max_dimension, format)?.bytes)
}

fn image_derivative(
    data: &[u8],
    max_dimension: u32,
    format: ImageDerivativeFormat,
) -> Result<ImageDerivative, ApiError> {
    let image = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| ApiError::BadRequest("unable to read image upload".to_string()))?
        .decode()
        .map_err(|_| ApiError::BadRequest("unable to decode image upload".to_string()))?;
    let thumbnail = image.thumbnail(max_dimension, max_dimension);
    let mut output = Cursor::new(Vec::new());
    thumbnail
        .write_to(&mut output, format.image_format())
        .map_err(|_| ApiError::Internal)?;
    Ok(ImageDerivative {
        bytes: output.into_inner(),
        dimensions: (image.width(), image.height()),
    })
}

fn image_dimensions_sync(data: &[u8]) -> Result<(u32, u32), ApiError> {
    let image = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| ApiError::BadRequest("unable to read image upload".to_string()))?
        .decode()
        .map_err(|_| ApiError::BadRequest("unable to decode image upload".to_string()))?;
    Ok((image.width(), image.height()))
}

impl ImageDerivativeFormat {
    pub(crate) fn from_schema(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "png" | "image/png" => Some(Self::Png),
            "jpg" | "jpeg" | "image/jpg" | "image/jpeg" => Some(Self::Jpeg),
            "webp" | "image/webp" => Some(Self::Webp),
            _ => None,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }

    const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    const fn image_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
            Self::Webp => ImageFormat::WebP,
        }
    }
}

struct ParsedFilePart {
    filename: Option<String>,
    content_type: Option<String>,
    data: Vec<u8>,
}

fn parse_boundary(content_type: &str) -> Result<String, ApiError> {
    if !content_type.starts_with("multipart/form-data") {
        return Err(ApiError::BadRequest(
            "content-type must be multipart/form-data".to_string(),
        ));
    }

    for segment in content_type.split(';') {
        let trimmed = segment.trim();
        if let Some(boundary) = trimmed.strip_prefix("boundary=") {
            if boundary.is_empty() {
                return Err(ApiError::BadRequest("invalid multipart boundary".to_string()));
            }
            return Ok(boundary.trim_matches('"').to_string());
        }
    }

    Err(ApiError::BadRequest("missing multipart boundary".to_string()))
}

#[allow(clippy::indexing_slicing)]
fn extract_file_part(body: &[u8], boundary: &str) -> Result<ParsedFilePart, ApiError> {
    let boundary_marker = format!("--{boundary}");
    let boundary_bytes = boundary_marker.as_bytes();

    let first_boundary = find_subslice(body, boundary_bytes)
        .ok_or_else(|| ApiError::BadRequest("invalid multipart payload".to_string()))?;
    let first_line_end = find_subslice(&body[first_boundary..], b"\r\n")
        .ok_or_else(|| ApiError::BadRequest("invalid multipart payload".to_string()))?
        + first_boundary;

    let headers_end = find_subslice(&body[first_line_end + 2..], b"\r\n\r\n")
        .ok_or_else(|| ApiError::BadRequest("invalid multipart payload".to_string()))?
        + first_line_end
        + 2;
    let header_bytes = &body[first_line_end + 2..headers_end];
    let header_text = String::from_utf8_lossy(header_bytes).to_string();

    if !header_text.contains("name=\"file\"") {
        return Err(ApiError::BadRequest(
            "missing file field in multipart form data".to_string(),
        ));
    }

    let content_type = header_text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-type") {
            Some(value.trim().to_ascii_lowercase())
        } else {
            None
        }
    });

    let filename = header_text
        .lines()
        .find_map(parse_filename_from_content_disposition)
        .filter(|name| !name.trim().is_empty());

    let data_start = headers_end + 4;
    let next_boundary_marker = format!("\r\n--{boundary}");
    let data_end_rel = find_subslice(&body[data_start..], next_boundary_marker.as_bytes())
        .ok_or_else(|| ApiError::BadRequest("invalid multipart payload".to_string()))?;
    let data_end = data_start + data_end_rel;

    Ok(ParsedFilePart {
        filename,
        content_type,
        data: body[data_start..data_end].to_vec(),
    })
}

fn parse_filename_from_content_disposition(line: &str) -> Option<String> {
    let (name, value) = line.split_once(':')?;
    if !name.trim().eq_ignore_ascii_case("content-disposition") {
        return None;
    }

    value.split(';').map(str::trim).find_map(|segment| {
        segment
            .strip_prefix("filename=")
            .map(|raw| raw.trim_matches('"').to_string())
    })
}

fn resolve_file_extension(filename: Option<&str>, content_type: Option<&str>) -> Option<&'static str> {
    filename
        .and_then(extension_from_filename)
        .or_else(|| content_type.and_then(extension_from_content_type))
}

fn extension_from_filename(filename: &str) -> Option<&'static str> {
    let lower = filename.trim().to_ascii_lowercase();

    if lower.ends_with(".tar.gz") {
        Some("tar.gz")
    } else if lower.ends_with(".png") {
        Some("png")
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        Some("jpg")
    } else if lower.ends_with(".gif") {
        Some("gif")
    } else if lower.ends_with(".webp") {
        Some("webp")
    } else if lower.ends_with(".mp4") {
        Some("mp4")
    } else if lower.ends_with(".webm") {
        Some("webm")
    } else if lower.ends_with(".mov") {
        Some("mov")
    } else if lower.ends_with(".avi") {
        Some("avi")
    } else if lower.ends_with(".zip") {
        Some("zip")
    } else if lower.ends_with(".gz") {
        Some("gz")
    } else if lower.ends_with(".log") {
        Some("log")
    } else if lower.ends_with(".txt") {
        Some("txt")
    } else if lower.ends_with(".pdf") {
        Some("pdf")
    } else if lower.ends_with(".json") {
        Some("json")
    } else if lower.ends_with(".csv") {
        Some("csv")
    } else if lower.ends_with(".xml") {
        Some("xml")
    } else {
        None
    }
}

fn extension_from_content_type(content_type: &str) -> Option<&'static str> {
    let normalized = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();

    match normalized.as_str() {
        "image/png" => Some("png"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "video/mp4" => Some("mp4"),
        "video/webm" => Some("webm"),
        "video/quicktime" => Some("mov"),
        "video/x-msvideo" | "video/avi" => Some("avi"),
        "application/zip" | "application/x-zip-compressed" => Some("zip"),
        "application/gzip" | "application/x-gzip" => Some("gz"),
        "text/plain" => Some("txt"),
        "text/log" | "text/x-log" => Some("log"),
        "application/pdf" => Some("pdf"),
        "application/json" | "text/json" => Some("json"),
        "text/csv" | "application/csv" => Some("csv"),
        "application/xml" | "text/xml" => Some("xml"),
        _ => None,
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }

    haystack.windows(needle.len()).position(|window| window == needle)
}

async fn read_signature_object(file_name: &str) -> Result<Vec<u8>, ApiError> {
    ensure_signature_file_name(file_name)?;
    ObjectStorage::from_runtime_config()?
        .get(&format!("signatures/{file_name}"))
        .await
        .map_err(|_| ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE))
}

fn ensure_upload_file_name(file_name: &str) -> Result<(), ApiError> {
    if is_safe_upload_file_name(file_name) {
        Ok(())
    } else {
        Err(ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE))
    }
}

fn ensure_signature_file_name(file_name: &str) -> Result<(), ApiError> {
    if !is_safe_upload_file_name(file_name) || !file_name.ends_with(".png") {
        return Err(ApiError::not_found(UPLOAD_NOT_FOUND_MESSAGE));
    }
    Ok(())
}

fn is_safe_upload_file_name(file_name: &str) -> bool {
    !file_name.is_empty() && !file_name.contains('/') && !file_name.contains('\\') && !file_name.contains("..")
}

/// Map a request path to the object storage key it serves, or `None` when the path is not a
/// download route or the file name is unsafe.
pub(crate) fn upload_object_key_from_path(path: &str) -> Option<String> {
    let remainder = UPLOAD_PATH_PREFIXES
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix))?;
    let (directory, file_name) = match remainder.split_once('/') {
        Some((directory, file_name)) => {
            let directory = format!("{directory}/");
            if !UPLOAD_DERIVATIVE_PREFIXES.contains(&directory.as_str()) {
                return None;
            }
            (Some(directory), file_name)
        }
        None => (None, remainder),
    };
    if !is_safe_upload_file_name(file_name) {
        return None;
    }
    Some(directory.map_or_else(|| file_name.to_string(), |directory| format!("{directory}{file_name}")))
}

type HmacSha256 = Hmac<Sha256>;

fn sign_signature_download(secret: &str, file_name: &str, expires: i64) -> Result<String, ApiError> {
    ensure_signature_file_name(file_name)?;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| ApiError::Internal)?;
    mac.update(format!("signature:{file_name}:{expires}").as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

fn sign_upload_download(secret: &str, object_key: &str, expires: i64) -> Result<String, ApiError> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| ApiError::Internal)?;
    mac.update(format!("upload:{object_key}:{expires}").as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

/// Validate a signed download URL bound to a single object key and expiry timestamp.
pub(crate) fn verify_upload_download_signature(
    secret: &str,
    object_key: &str,
    expires: i64,
    signature: &str,
    now: i64,
) -> Result<(), ApiError> {
    if expires < now {
        return Err(ApiError::Unauthorized("upload download link expired".to_string()));
    }
    let expected = sign_upload_download(secret, object_key, expires)?;
    if !constant_time_eq(expected.as_bytes(), signature.as_bytes()) {
        return Err(ApiError::Unauthorized("invalid upload download signature".to_string()));
    }
    Ok(())
}

fn signature_signed_download_response(
    secret: &str,
    file_name: &str,
    expires_at: platform::timestamp::Timestamp,
) -> Result<SignatureSignedDownloadResponse, ApiError> {
    let expires = expires_at.unix_timestamp();
    let signature = sign_signature_download(secret, file_name, expires)?;
    Ok(SignatureSignedDownloadResponse {
        url: format!("/api/v1/uploads/signatures/{file_name}/download?expires={expires}&signature={signature}"),
        expires_at,
    })
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right.iter())
        .fold(0_u8, |acc, (left, right)| acc | (left ^ right))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::object_storage::{test_object_storage, test_should_create_bucket};
    use axum::body::to_bytes;
    use image::{ImageBuffer, Rgba};
    use platform::timestamp::Timestamp;
    const TEST_SECRET: &str = "upload-access-test-secret";

    #[test]
    fn upload_object_key_maps_download_routes_to_storage_keys() {
        assert_eq!(
            upload_object_key_from_path("/api/v1/uploads/9f1a.png").as_deref(),
            Some("9f1a.png")
        );
        assert_eq!(
            upload_object_key_from_path("/uploads/9f1a.png").as_deref(),
            Some("9f1a.png")
        );
        assert_eq!(
            upload_object_key_from_path("/api/v1/uploads/thumbnails/thumb-9f1a-320.png").as_deref(),
            Some("thumbnails/thumb-9f1a-320.png")
        );
        assert_eq!(
            upload_object_key_from_path("/uploads/signatures/signature-consent-9f1a.png").as_deref(),
            Some("signatures/signature-consent-9f1a.png")
        );
        assert_eq!(upload_object_key_from_path("/api/v1/uploads/"), None);
        assert_eq!(upload_object_key_from_path("/api/v1/uploads/../secrets.env"), None);
        assert_eq!(upload_object_key_from_path("/api/v1/uploads/other/9f1a.png"), None);
        assert_eq!(
            upload_object_key_from_path("/api/v1/uploads/signatures/9f1a.png/download"),
            None
        );
        assert_eq!(upload_object_key_from_path("/api/v1/form-attachments/9f1a"), None);
    }

    #[test]
    fn upload_download_signature_is_bound_to_object_key_and_expiry() {
        let expires = 1_800_000_000;
        let signature =
            sign_upload_download(TEST_SECRET, "thumbnails/thumb-9f1a-320.png", expires).expect("signature should sign");

        verify_upload_download_signature(
            TEST_SECRET,
            "thumbnails/thumb-9f1a-320.png",
            expires,
            &signature,
            expires - 1,
        )
        .expect("fresh signed URL should be accepted");

        let expired = verify_upload_download_signature(
            TEST_SECRET,
            "thumbnails/thumb-9f1a-320.png",
            expires,
            &signature,
            expires + 1,
        )
        .expect_err("expired signed URL must be rejected");
        assert!(matches!(expired, ApiError::Unauthorized(_)));

        let other_object = verify_upload_download_signature(
            TEST_SECRET,
            "thumbnails/thumb-other-320.png",
            expires,
            &signature,
            expires - 1,
        )
        .expect_err("signed URL must not transfer to another object");
        assert!(matches!(other_object, ApiError::Unauthorized(_)));

        let other_secret = verify_upload_download_signature(
            "another-secret",
            "thumbnails/thumb-9f1a-320.png",
            expires,
            &signature,
            expires - 1,
        )
        .expect_err("signed URL must not validate under another secret");
        assert!(matches!(other_secret, ApiError::Unauthorized(_)));

        let tampered = verify_upload_download_signature(
            TEST_SECRET,
            "thumbnails/thumb-9f1a-320.png",
            expires,
            "deadbeef",
            expires - 1,
        )
        .expect_err("truncated signature must be rejected");
        assert!(matches!(tampered, ApiError::Unauthorized(_)));
    }

    #[test]
    fn upload_file_name_guard_rejects_traversal() {
        assert!(ensure_upload_file_name("9f1a.png").is_ok());
        assert!(ensure_upload_file_name("").is_err());
        assert!(ensure_upload_file_name("../9f1a.png").is_err());
        assert!(ensure_upload_file_name("nested/9f1a.png").is_err());
        assert!(ensure_upload_file_name("nested\\9f1a.png").is_err());
    }

    #[test]
    fn thumbnail_file_name_uses_png_derivative_extension() {
        assert_eq!(thumbnail_file_name("original-image.jpeg"), "thumb-original-image.png");
    }

    #[test]
    fn build_thumbnail_derivative_resizes_to_bounded_png() {
        let source = ImageBuffer::from_pixel(1024, 512, Rgba([32_u8, 96, 160, 255]));
        let mut input = Cursor::new(Vec::new());
        source
            .write_to(&mut input, ImageFormat::Png)
            .expect("test image should encode");

        let thumbnail =
            build_image_derivative_sync(&input.into_inner(), THUMBNAIL_MAX_DIMENSION, ImageDerivativeFormat::Png)
                .expect("thumbnail should be generated");
        let decoded =
            image::load_from_memory_with_format(&thumbnail, ImageFormat::Png).expect("thumbnail should be png");

        assert!(decoded.width() <= THUMBNAIL_MAX_DIMENSION);
        assert!(decoded.height() <= THUMBNAIL_MAX_DIMENSION);
        assert_eq!(decoded.width(), THUMBNAIL_MAX_DIMENSION);
        assert!(thumbnail.len() < 50_000);
    }

    #[test]
    fn thumbnail_file_name_with_dimension_includes_policy_size() {
        assert_eq!(
            thumbnail_file_name_with_dimension_and_format("original-image.jpeg", 640, ImageDerivativeFormat::Png),
            "thumb-original-image-640.png"
        );
    }

    #[test]
    fn preview_file_name_with_dimension_includes_policy_size() {
        assert_eq!(
            preview_file_name_with_dimension_and_format("original-image.jpeg", 1600, ImageDerivativeFormat::Png),
            "preview-original-image-1600.png"
        );
        assert_eq!(
            preview_file_name_with_dimension_and_format("original-image.jpeg", 1600, ImageDerivativeFormat::Webp),
            "preview-original-image-1600.webp"
        );
    }

    #[test]
    fn variant_file_name_with_dimension_includes_kind_and_policy_size() {
        assert_eq!(
            variant_file_name_with_dimension_and_format(
                "gallery",
                "original-image.jpeg",
                1200,
                ImageDerivativeFormat::Png
            ),
            "variant-gallery-original-image-1200.png"
        );
        assert_eq!(
            variant_file_name_with_dimension_and_format(
                "gallery",
                "original-image.jpeg",
                1200,
                ImageDerivativeFormat::Jpeg
            ),
            "variant-gallery-original-image-1200.jpg"
        );
    }

    #[test]
    fn image_derivative_format_parses_schema_values_and_content_type() {
        assert_eq!(
            ImageDerivativeFormat::from_schema("image/jpeg"),
            Some(ImageDerivativeFormat::Jpeg)
        );
        assert_eq!(
            ImageDerivativeFormat::from_schema("WEBP"),
            Some(ImageDerivativeFormat::Webp)
        );
        assert_eq!(ImageDerivativeFormat::from_schema("tiff"), None);
    }

    #[test]
    fn build_image_derivative_resizes_to_requested_format() {
        let source = ImageBuffer::from_pixel(1024, 512, Rgba([32_u8, 96, 160, 255]));
        let mut input = Cursor::new(Vec::new());
        source
            .write_to(&mut input, ImageFormat::Png)
            .expect("test image should encode");
        let input = input.into_inner();

        let jpeg = build_image_derivative_sync(&input, 256, ImageDerivativeFormat::Jpeg)
            .expect("jpeg derivative should be generated");
        let decoded_jpeg =
            image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).expect("jpeg derivative should decode");
        assert_eq!(decoded_jpeg.width(), 256);
        assert_eq!(decoded_jpeg.height(), 128);

        let webp = build_image_derivative_sync(&input, 128, ImageDerivativeFormat::Webp)
            .expect("webp derivative should be generated");
        let decoded_webp =
            image::load_from_memory_with_format(&webp, ImageFormat::WebP).expect("webp derivative should decode");
        assert_eq!(decoded_webp.width(), 128);
        assert_eq!(decoded_webp.height(), 64);
    }

    #[test]
    fn signature_signed_download_response_uses_hmac_and_expiry() {
        let expires_at =
            platform::timestamp::Timestamp::from_unix_timestamp(1_800_000_000, 0).expect("timestamp should be valid");
        let response = signature_signed_download_response("secret", "signature-guest-123.png", expires_at)
            .expect("signed signature URL should be generated");

        assert_eq!(response.expires_at, expires_at);
        assert!(
            response.url.starts_with(
                "/api/v1/uploads/signatures/signature-guest-123.png/download?expires=1800000000&signature="
            )
        );
        let signature = response
            .url
            .split("signature=")
            .nth(1)
            .expect("signature query should be present");
        assert_eq!(
            signature,
            sign_signature_download("secret", "signature-guest-123.png", 1_800_000_000)
                .expect("signature should be reproducible")
        );
        assert!(!constant_time_eq(
            signature.as_bytes(),
            sign_signature_download("other-secret", "signature-guest-123.png", 1_800_000_000)
                .expect("different secret should sign")
                .as_bytes()
        ));
    }

    #[test]
    fn signature_signed_download_rejects_unsafe_file_names() {
        assert!(ensure_signature_file_name("signature-safe.png").is_ok());
        assert!(ensure_signature_file_name("../signature-safe.png").is_err());
        assert!(ensure_signature_file_name("nested/signature-safe.png").is_err());
        assert!(ensure_signature_file_name("signature-safe.jpg").is_err());
        assert!(sign_signature_download("secret", "../signature-safe.png", 1_800_000_000).is_err());
    }

    #[test]
    fn image_dimensions_sync_reads_source_size() {
        let source = ImageBuffer::from_pixel(241, 137, Rgba([64_u8, 128, 192, 255]));
        let mut input = Cursor::new(Vec::new());
        source
            .write_to(&mut input, ImageFormat::Png)
            .expect("test image should encode");

        let dimensions = image_dimensions_sync(&input.into_inner()).expect("dimensions should decode");

        assert_eq!(dimensions, (241, 137));
    }

    #[tokio::test]
    #[ignore = "requires SYLVODE_TEST_DATABASE_URL and SYLVODE_TEST_CONFIG pointing at a reachable S3-compatible store"]
    async fn upload_route_round_trips_source_and_thumbnail_against_minio_when_configured() {
        let storage = test_object_storage().expect("SYLVODE_TEST_CONFIG should describe the s3 backend");
        assert_eq!(storage.reference("acceptance/probe.png").backend, "s3");
        if test_should_create_bucket() {
            storage
                .create_bucket_for_test()
                .await
                .expect("bucket create should succeed");
        }

        let source_bytes = test_png(512, 256);
        let boundary = format!("sylvode-minio-upload-{}", Timestamp::now().unix_timestamp_nanos());
        let body = multipart_body(&boundary, "source.png", "image/png", &source_bytes);
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            format!("multipart/form-data; boundary={boundary}")
                .parse()
                .expect("content-type should parse"),
        );

        let scratch = crate::scratch_or_skip!("minio_multipart");
        let state = crate::routes::context::tenant_fixture::state_for(scratch.db.clone());
        let tenant = crate::routes::context::tenant_fixture::seed_tenant(&state.db, "minio").await;
        let scope = UploadScope {
            workspace_id: tenant.workspace_id,
            project_id: Some(tenant.project_id),
        };
        let claims = crate::routes::context::tenant_fixture::claims_for(tenant.member_id);
        let credential = crate::locks::WriteCredential::from_auth(&claims, None).expect("credential");
        let uploaded = upload_file_from_multipart(&state, scope, &credential, headers, Bytes::from(body))
            .await
            .expect("upload should succeed");
        assert_eq!(uploaded.storage_backend, "s3");
        assert_eq!(uploaded.object_key, uploaded.filename);
        assert_eq!(uploaded.url, format!("/api/v1/uploads/{}", uploaded.filename));
        let thumbnail_key = uploaded
            .thumbnail_object_key
            .as_deref()
            .expect("image upload should create a thumbnail");
        assert!(thumbnail_key.starts_with("thumbnails/"));
        assert_eq!(
            uploaded.thumbnail_url.as_deref(),
            thumbnail_key
                .strip_prefix("thumbnails/")
                .map(|file_name| format!("/api/v1/uploads/thumbnails/{file_name}"))
                .as_deref()
        );

        let stored_source = storage
            .get(&uploaded.object_key)
            .await
            .expect("source object should be in MinIO");
        assert_eq!(stored_source, source_bytes);

        let reader = || UploadAccess {
            claims: Some(claims.clone()),
            bot: None,
            bot_access: None,
        };
        let source_response = get_uploaded_file(
            State(state.clone()),
            reader(),
            Path(uploaded.filename.clone()),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(source_response.status(), axum::http::StatusCode::OK);
        let source_response_bytes = to_bytes(source_response.into_body(), usize::MAX)
            .await
            .expect("source response body should read");
        assert_eq!(source_response_bytes.as_ref(), source_bytes.as_slice());

        let thumbnail_file_name = thumbnail_key
            .strip_prefix("thumbnails/")
            .expect("thumbnail key should include prefix");
        let thumbnail_response = get_uploaded_thumbnail(
            State(state.clone()),
            reader(),
            Path(thumbnail_file_name.to_string()),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(thumbnail_response.status(), axum::http::StatusCode::OK);
        let thumbnail_response_bytes = to_bytes(thumbnail_response.into_body(), usize::MAX)
            .await
            .expect("thumbnail response body should read")
            .to_vec();
        assert_eq!(
            image_dimensions(thumbnail_response_bytes)
                .await
                .expect("thumbnail should decode"),
            (THUMBNAIL_MAX_DIMENSION, THUMBNAIL_MAX_DIMENSION / 2)
        );

        storage
            .delete(&uploaded.object_key)
            .await
            .expect("source cleanup should succeed");
        storage
            .delete(thumbnail_key)
            .await
            .expect("thumbnail cleanup should succeed");
        scratch.drop_self().await;
    }

    #[test]
    fn parse_max_upload_bytes_defaults_and_clamps() {
        assert_eq!(parse_max_upload_bytes(None), MAX_UPLOAD_BYTES);
        assert_eq!(parse_max_upload_bytes(Some("")), MAX_UPLOAD_BYTES);
        assert_eq!(parse_max_upload_bytes(Some("not-a-number")), MAX_UPLOAD_BYTES);
        assert_eq!(parse_max_upload_bytes(Some("-100")), MAX_UPLOAD_BYTES);
        assert_eq!(parse_max_upload_bytes(Some("0")), MIN_UPLOAD_BYTES);
        assert_eq!(parse_max_upload_bytes(Some("512")), MIN_UPLOAD_BYTES);
        assert_eq!(parse_max_upload_bytes(Some(" 104857600 ")), 104_857_600);
        assert_eq!(parse_max_upload_bytes(Some("1073741824")), HARD_MAX_UPLOAD_BYTES);
        assert_eq!(parse_max_upload_bytes(Some("999999999999")), HARD_MAX_UPLOAD_BYTES);
    }

    #[tokio::test]
    async fn download_response_supports_http_byte_ranges() {
        let payload: Vec<u8> = (0_u8..20).collect();

        // Full 200 OK includes Accept-Ranges: bytes
        let full = download_response(
            "clip.txt",
            Some("text/plain; charset=utf-8"),
            Some("clip.txt"),
            payload.clone(),
            None,
        )
        .expect("full response");
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
        assert_eq!(full.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
        assert_eq!(full.headers().get(header::CACHE_CONTROL).unwrap(), "private, no-store");
        assert_eq!(
            to_bytes(full.into_body(), usize::MAX).await.unwrap().as_ref(),
            payload.as_slice()
        );

        // Single bounded range: bytes=0-9
        let range = HeaderValue::from_static("bytes=0-9");
        let resp = download_response(
            "clip.txt",
            Some("text/plain; charset=utf-8"),
            Some("clip.txt"),
            payload.clone(),
            Some(&range),
        )
        .expect("bounded range");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 0-9/20");
        assert_eq!(resp.headers().get(header::CONTENT_LENGTH).unwrap(), "10");
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
        assert_eq!(resp.headers().get(header::CACHE_CONTROL).unwrap(), "private, no-store");
        assert_eq!(
            to_bytes(resp.into_body(), usize::MAX).await.unwrap().as_ref(),
            &payload[0..=9]
        );

        // Open-ended range: bytes=5-
        let range = HeaderValue::from_static("bytes=5-");
        let resp = download_response("clip.txt", Some("text/plain"), None, payload.clone(), Some(&range))
            .expect("open-ended range");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 5-19/20");
        assert_eq!(resp.headers().get(header::CONTENT_LENGTH).unwrap(), "15");
        assert_eq!(
            to_bytes(resp.into_body(), usize::MAX).await.unwrap().as_ref(),
            &payload[5..20]
        );

        // Suffix range: bytes=-4
        let range = HeaderValue::from_static("bytes=-4");
        let resp = download_response("clip.txt", Some("text/plain"), None, payload.clone(), Some(&range))
            .expect("suffix range");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 16-19/20");
        assert_eq!(resp.headers().get(header::CONTENT_LENGTH).unwrap(), "4");
        assert_eq!(
            to_bytes(resp.into_body(), usize::MAX).await.unwrap().as_ref(),
            &payload[16..20]
        );

        // End past EOF clamps to total - 1: bytes=0-99999
        let range = HeaderValue::from_static("bytes=0-99999");
        let resp = download_response("clip.txt", Some("text/plain"), None, payload.clone(), Some(&range))
            .expect("clamped range");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 0-19/20");
        assert_eq!(resp.headers().get(header::CONTENT_LENGTH).unwrap(), "20");
        assert_eq!(
            to_bytes(resp.into_body(), usize::MAX).await.unwrap().as_ref(),
            payload.as_slice()
        );

        // Out-of-bounds range: bytes=100-200 -> 416
        let range = HeaderValue::from_static("bytes=100-200");
        let resp = download_response("clip.txt", Some("text/plain"), None, payload.clone(), Some(&range))
            .expect("out-of-bounds range");
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes */20");
        assert!(to_bytes(resp.into_body(), usize::MAX).await.unwrap().is_empty());

        // Inverted range: bytes=10-5 -> 416
        let range = HeaderValue::from_static("bytes=10-5");
        let resp = download_response("clip.txt", Some("text/plain"), None, payload.clone(), Some(&range))
            .expect("inverted range");
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes */20");

        // Empty file with range -> 416
        let range = HeaderValue::from_static("bytes=0-0");
        let resp =
            download_response("clip.txt", Some("text/plain"), None, Vec::new(), Some(&range)).expect("empty range");
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(resp.headers().get(header::CONTENT_RANGE).unwrap(), "bytes */0");

        // Multi-range safely falls back to full 200 OK
        let range = HeaderValue::from_static("bytes=0-3, 6-9");
        let resp = download_response("clip.txt", Some("text/plain"), None, payload.clone(), Some(&range))
            .expect("multi-range fallback");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
        assert!(resp.headers().get(header::CONTENT_RANGE).is_none());
        assert_eq!(
            to_bytes(resp.into_body(), usize::MAX).await.unwrap().as_ref(),
            payload.as_slice()
        );
    }

    pub(super) fn test_png(width: u32, height: u32) -> Vec<u8> {
        let source = ImageBuffer::from_pixel(width, height, Rgba([64_u8, 128, 192, 255]));
        let mut input = Cursor::new(Vec::new());
        source
            .write_to(&mut input, ImageFormat::Png)
            .expect("test image should encode");
        input.into_inner()
    }

    pub(super) fn multipart_body(boundary: &str, file_name: &str, content_type: &str, data: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\n").as_bytes(),
        );
        body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        body
    }
}
