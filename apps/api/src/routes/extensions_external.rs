//! HTTP handlers for Stage 2 plugin external connectivity (settings, encrypted secrets, egress
//! grants, background jobs & replay) and real payment gateway configurations + signed webhooks.

use std::fmt;

use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    extensions::{
        http_client, jobs,
        secrets::{self, PluginSecretValue},
    },
    locks::{self, ProjMode, WriterScope, WsMode},
    middleware::bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
    payments::{
        config::{self as payment_config, UpsertPaymentGatewayRequest},
        settlement,
    },
    response::ApiResponse,
};

/// Maximum JSON settings payload size per installation (64 KiB).
const MAX_SETTINGS_JSON_BYTES: usize = 64 * 1024;

/// Verifies the caller is a workspace owner/admin (or a workspace-wide bot with `Admin` permission)
/// for read endpoints.
async fn require_workspace_admin_read(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
) -> Result<Uuid, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }
    let (actor_id, role, is_bot) = require_workspace_access_from_auth(state, claims, bot, workspace_id).await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    if is_bot && bot.is_none() {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    Ok(actor_id)
}

async fn ensure_installation_exists(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
) -> Result<(), ApiError> {
    let exists = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM installations WHERE id = $1 AND workspace_id = $2",
            vec![installation_id.into(), workspace_id.into()],
        ))
        .await?
        .is_some();
    if !exists {
        return Err(ApiError::not_found("installation not found"));
    }
    Ok(())
}

async fn ensure_project_exists(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let exists = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM projects WHERE id = $1 AND workspace_id = $2",
            vec![project_id.into(), workspace_id.into()],
        ))
        .await?
        .is_some();
    if !exists {
        return Err(ApiError::not_found("project not found"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Installation settings
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, FromQueryResult)]
struct InstallationSettingsRow {
    installation_id: Uuid,
    workspace_id: Uuid,
    settings: Value,
    updated_by: Option<Uuid>,
    updated_at: Timestamp,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateInstallationSettingsRequest {
    pub settings: Value,
}

/// `GET /api/v1/workspaces/{workspace_id}/installations/{installation_id}/settings`
pub async fn get_installation_settings(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_admin_read(&state, &claims, bot.as_ref(), workspace_id).await?;
    ensure_installation_exists(&state.db, workspace_id, installation_id).await?;

    let row = InstallationSettingsRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT installation_id, workspace_id, settings, updated_by, updated_at
         FROM installation_settings
         WHERE workspace_id = $1 AND installation_id = $2",
        vec![workspace_id.into(), installation_id.into()],
    ))
    .one(&state.db)
    .await?;

    let payload = match row {
        Some(r) => json!({
            "installation_id": r.installation_id,
            "workspace_id": r.workspace_id,
            "settings": r.settings,
            "updated_by": r.updated_by,
            "updated_at": r.updated_at,
        }),
        None => json!({
            "installation_id": installation_id,
            "workspace_id": workspace_id,
            "settings": {},
            "updated_by": null,
            "updated_at": null,
        }),
    };
    Ok(ApiResponse::success(payload))
}

/// `PUT /api/v1/workspaces/{workspace_id}/installations/{installation_id}/settings`
pub async fn put_installation_settings(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateInstallationSettingsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }
    if !req.settings.is_object() {
        return Err(ApiError::BadRequest("settings must be a JSON object".to_string()));
    }
    let encoded_len = serde_json::to_vec(&req.settings)
        .map_err(|_| ApiError::BadRequest("settings could not be serialized".to_string()))?
        .len();
    if encoded_len > MAX_SETTINGS_JSON_BYTES {
        return Err(ApiError::BadRequest(format!(
            "settings payload exceeds maximum size of {MAX_SETTINGS_JSON_BYTES} bytes"
        )));
    }

    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    if !locks::lock_installation_in_workspace(locks.tx(), workspace_id, installation_id).await? {
        return Err(ApiError::not_found("installation not found"));
    }

    let row = InstallationSettingsRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO installation_settings (installation_id, workspace_id, settings, updated_by, updated_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (installation_id) DO UPDATE SET
           settings = EXCLUDED.settings,
           updated_by = EXCLUDED.updated_by,
           updated_at = now()
         RETURNING installation_id, workspace_id, settings, updated_by, updated_at",
        vec![
            installation_id.into(),
            workspace_id.into(),
            req.settings.into(),
            actor_id.into(),
        ],
    ))
    .one(locks.tx())
    .await?
    .ok_or(ApiError::Internal)?;

    locks.commit().await?;
    Ok(ApiResponse::success(row))
}

// ---------------------------------------------------------------------------
// Encrypted installation secrets (GET returns metadata ONLY — never plaintext!)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertSecretRequest {
    pub secret_key: String,
    pub value: String,
}

impl fmt::Debug for UpsertSecretRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpsertSecretRequest")
            .field("secret_key", &self.secret_key)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

impl Drop for UpsertSecretRequest {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.value.zeroize();
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteSecretQuery {
    #[serde(alias = "key")]
    pub secret_key: String,
}

/// `GET /api/v1/workspaces/{workspace_id}/installations/{installation_id}/secrets`
pub async fn list_installation_secrets(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_admin_read(&state, &claims, bot.as_ref(), workspace_id).await?;
    ensure_installation_exists(&state.db, workspace_id, installation_id).await?;

    let items = secrets::list_secret_metadata(&state.db, workspace_id, installation_id).await?;
    Ok(ApiResponse::success(json!({ "secrets": items })))
}

/// `PUT /api/v1/workspaces/{workspace_id}/installations/{installation_id}/secrets`
pub async fn put_installation_secret(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
    Json(mut req): Json<UpsertSecretRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }
    let ring = secrets::require_runtime_ring()?;
    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    let secret_value = PluginSecretValue::new(std::mem::take(&mut req.value));

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    if !locks::lock_installation_in_workspace(locks.tx(), workspace_id, installation_id).await? {
        return Err(ApiError::not_found("installation not found"));
    }

    let meta = secrets::upsert_secret(
        locks.tx(),
        ring,
        workspace_id,
        installation_id,
        &req.secret_key,
        &secret_value,
        Some(actor_id),
    )
    .await?;

    locks.commit().await?;
    Ok(ApiResponse::success(meta))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/installations/{installation_id}/secrets?secret_key=...`
pub async fn delete_installation_secret(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<DeleteSecretQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }
    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    if !locks::lock_installation_in_workspace(locks.tx(), workspace_id, installation_id).await? {
        return Err(ApiError::not_found("installation not found"));
    }

    let deleted = secrets::delete_secret(
        locks.tx(),
        workspace_id,
        installation_id,
        &query.secret_key,
        Some(actor_id),
    )
    .await?;
    locks.commit().await?;

    if !deleted {
        return Err(ApiError::not_found("installation secret not found"));
    }
    Ok(ApiResponse::success(
        json!({ "deleted": true, "secret_key": query.secret_key }),
    ))
}

// ---------------------------------------------------------------------------
// Installation egress grants
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListEgressQuery {
    #[serde(default)]
    pub include_revoked: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertEgressGrantRequest {
    pub host: String,
    #[serde(default)]
    pub allowed_methods: Vec<String>,
    #[serde(default)]
    pub path_prefixes: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteEgressQuery {
    pub host: String,
}

/// `GET /api/v1/workspaces/{workspace_id}/installations/{installation_id}/egress`
pub async fn list_installation_egress(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ListEgressQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_admin_read(&state, &claims, bot.as_ref(), workspace_id).await?;
    ensure_installation_exists(&state.db, workspace_id, installation_id).await?;

    let grants =
        http_client::list_egress_grants(&state.db, workspace_id, installation_id, query.include_revoked).await?;
    Ok(ApiResponse::success(json!({ "grants": grants })))
}

/// `POST /api/v1/workspaces/{workspace_id}/installations/{installation_id}/egress`
pub async fn create_installation_egress(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpsertEgressGrantRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }
    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    if !locks::lock_installation_in_workspace(locks.tx(), workspace_id, installation_id).await? {
        return Err(ApiError::not_found("installation not found"));
    }

    let grant = http_client::upsert_egress_grant(
        locks.tx(),
        workspace_id,
        installation_id,
        &req.host,
        &req.allowed_methods,
        &req.path_prefixes,
        Some(actor_id),
    )
    .await?;
    locks.commit().await?;
    Ok(ApiResponse::success(grant))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/installations/{installation_id}/egress?host=...`
pub async fn delete_installation_egress(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<DeleteEgressQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    if !locks::lock_installation_in_workspace(locks.tx(), workspace_id, installation_id).await? {
        return Err(ApiError::not_found("installation not found"));
    }

    let revoked = http_client::revoke_egress_grant(locks.tx(), workspace_id, installation_id, &query.host).await?;
    locks.commit().await?;

    if !revoked {
        return Err(ApiError::not_found("active egress grant not found"));
    }
    Ok(ApiResponse::success(json!({ "revoked": true, "host": query.host })))
}

// ---------------------------------------------------------------------------
// Installation background jobs & dead-letter replay
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListJobsQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default = "default_job_limit")]
    pub limit: i64,
}

const fn default_job_limit() -> i64 {
    50
}

/// `GET /api/v1/workspaces/{workspace_id}/installations/{installation_id}/jobs`
pub async fn list_installation_jobs(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ListJobsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_admin_read(&state, &claims, bot.as_ref(), workspace_id).await?;
    ensure_installation_exists(&state.db, workspace_id, installation_id).await?;

    let items = jobs::list_jobs(
        &state.db,
        workspace_id,
        installation_id,
        query.status.as_deref(),
        query.limit,
    )
    .await?;
    Ok(ApiResponse::success(json!({ "jobs": items })))
}

/// `POST /api/v1/workspaces/{workspace_id}/installations/{installation_id}/jobs/{job_id}/replay`
pub async fn replay_installation_job(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, installation_id, job_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    if !locks::lock_installation_in_workspace(locks.tx(), workspace_id, installation_id).await? {
        return Err(ApiError::not_found("installation not found"));
    }

    let replayed = jobs::replay_job(locks.tx(), workspace_id, installation_id, job_id).await?;
    locks.commit().await?;
    Ok(ApiResponse::success(replayed))
}

// ---------------------------------------------------------------------------
// Project payment gateway configs & public signed payment webhooks
// ---------------------------------------------------------------------------

/// `GET /api/v1/workspaces/{workspace_id}/projects/{project_id}/payment-gateways`
pub async fn list_payment_gateways(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, project_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_admin_read(&state, &claims, bot.as_ref(), workspace_id).await?;
    ensure_project_exists(&state.db, workspace_id, project_id).await?;

    let gateways = payment_config::list_gateway_configs(&state.db, workspace_id, project_id).await?;
    Ok(ApiResponse::success(json!({ "gateways": gateways })))
}

/// `PUT /api/v1/workspaces/{workspace_id}/projects/{project_id}/payment-gateways`
pub async fn put_payment_gateway(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, project_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpsertPaymentGatewayRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    let locks = locks.projects(&[project_id], ProjMode::Share).await?;

    let saved = payment_config::upsert_gateway_config(locks.tx(), workspace_id, project_id, req).await?;
    locks.commit().await?;
    Ok(ApiResponse::success(saved))
}

/// `POST /api/v1/payments/webhooks/{workspace_id}/{provider_key}`
///
/// Public signed webhook endpoint guarded by strict cryptographic signature verification
/// (HMAC-SHA256 / Ed25519) and core-enforced atomic settlement under `locks::begin`.
pub async fn receive_payment_webhook(
    State(state): State<AppState>,
    Path((workspace_id, provider_key)): Path<(Uuid, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let ring = secrets::require_runtime_ring()?;
    let now_unix = time::OffsetDateTime::now_utc().unix_timestamp();
    let result =
        settlement::process_inbound_webhook(&state.db, ring, workspace_id, &provider_key, &headers, &body, now_unix)
            .await?;
    Ok(ApiResponse::success(result))
}
