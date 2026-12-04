// Public and framework-facing signatures remain stable during this behavior-neutral cleanup.
#![allow(clippy::unused_async)]

use axum::{
    Extension, Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use bcrypt::{DEFAULT_COST, hash, verify};
use platform::{
    app::AppState,
    auth::{JwtClaims, JwtManager},
};
use sea_orm::{ConnectionTrait, DbBackend, QueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

use crate::{
    error::ApiError,
    middleware::{
        bot_auth::{BotAuthContext, BotPermission, bot_permissions_allow},
        scoped_bot::BotAccess,
    },
    oauth::rate::{self, RateBucket, RateError, RateKey},
    response::ApiResponse,
    services::notifications::NotificationPreferences,
};

/// The peer address axum recorded for the connection, when there is one (direct handler tests have none).
type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

/// Counts one hit of `bucket` for `key`. `Ok(Some(response))` is the `429` to return when the
/// limit is used up. A counter that cannot be reached refuses the request: these routes face
/// the internet and must not run unlimited.
async fn limit(state: &AppState, bucket: RateBucket, key: &RateKey) -> Result<Option<Response>, ApiError> {
    match rate::enforce(&state.db, bucket, key).await {
        Ok(()) => Ok(None),
        Err(RateError::Limited(limited)) => Ok(Some(rate::too_many_requests(limited))),
        Err(RateError::Store(error)) => {
            tracing::warn!(bucket = bucket.as_str(), error = %error, "auth rate counter unavailable");
            Err(ApiError::Internal)
        }
    }
}

/// The answer to a refused rate hit: the standard `429`, or an internal error when the counter
/// store is unavailable.
fn refusal(error: RateError) -> Result<Response, ApiError> {
    match error {
        RateError::Limited(limited) => Ok(rate::too_many_requests(limited)),
        RateError::Store(error) => {
            tracing::warn!(error = %error, "auth rate counter unavailable");
            Err(ApiError::Internal)
        }
    }
}

/// The key of the caller's address: the peer, or the forwarded client when the peer is a
/// configured trusted proxy (see [`rate::client_address`]).
fn address_key(headers: &HeaderMap, peer: &Peer) -> RateKey {
    RateKey::from_ip(rate::client_address(
        headers,
        peer.as_ref().map(|Extension(info)| info.0),
    ))
}

/// The key of a login account: the e-mail as the credential check normalizes it.
fn account_key(email: &str) -> RateKey {
    RateKey::from_text(&email.trim().to_lowercase())
}

/// The key of one account tried from one address.
fn account_address_key(email: &str, headers: &HeaderMap, peer: &Peer) -> RateKey {
    let ip = rate::client_address(headers, peer.as_ref().map(|Extension(info)| info.0));
    RateKey::from_text_at(&email.trim().to_lowercase(), ip)
}

#[derive(Debug, Serialize)]
pub(crate) struct UserResponse {
    pub(crate) id: String,
    pub(crate) email: String,
    pub(crate) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) updated_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    email: String,
    password: String,
    name: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    email: String,
    password: String,
}

#[derive(Debug, Deserialize)]
pub struct RefreshRequest {
    refresh_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateProfileRequest {
    name: String,
    email: String,
    avatar_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePasswordRequest {
    current_password: String,
    new_password: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePreferencesRequest {
    notification_prefs: NotificationPreferences,
}

#[derive(Debug, Serialize)]
pub struct AuthTokens {
    access_token: String,
    refresh_token: String,
    token_type: &'static str,
    access_expires_in: i64,
    refresh_expires_in: i64,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub(crate) user: UserResponse,
    pub(crate) tokens: AuthTokens,
}

#[derive(Debug, Serialize)]
pub struct MeResponse {
    user: UserResponse,
    /// Set for a bot token, `null` for a person: the workspace the token belongs to, the
    /// permissions it acts with and whether its reach is limited per project.
    bot: Option<MeBot>,
}

#[derive(Debug, Serialize)]
pub struct MeBot {
    bot_id: uuid::Uuid,
    workspace_id: uuid::Uuid,
    permissions: Vec<String>,
    /// `workspace` or `projects`.
    project_scope: String,
}

#[derive(Debug, Serialize)]
pub struct PreferencesResponse {
    notification_prefs: NotificationPreferences,
    /// Whether this server can send e-mail (`[email]` is enabled).
    email_available: bool,
}

fn email_available() -> bool {
    crate::config::runtime().email.is_some()
}

#[derive(Debug, Serialize)]
pub struct SetupStatusResponse {
    needs_setup: bool,
}

/// Serializes the empty-database bootstrap. Two concurrent first registrations must not both
/// observe `COUNT(*) = 0` and both become instance admins.
const USER_BOOTSTRAP_LOCK_KEY: i64 = 7_483_926_150_234;

/// `GET /api/v1/auth/setup-status` (no credentials): whether the server still waits for its first
/// person, so the first-run page can be offered. It reveals nothing else.
pub async fn setup_status(State(state): State<AppState>, headers: HeaderMap, peer: Peer) -> Result<Response, ApiError> {
    if let Some(refused) = limit(&state, RateBucket::AuthSetupStatusIp, &address_key(&headers, &peer)).await? {
        return Ok(refused);
    }
    let row = state
        .db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT NOT EXISTS (SELECT 1 FROM users WHERE entity_type = 'human') AS needs_setup".to_string(),
        ))
        .await?
        .ok_or(ApiError::Internal)?;
    let needs_setup = row.try_get::<bool>("", "needs_setup").map_err(|_| ApiError::Internal)?;
    Ok(ApiResponse::success(SetupStatusResponse { needs_setup }).into_response())
}

pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<RegisterRequest>,
) -> Result<Response, ApiError> {
    if let Some(refused) = limit(&state, RateBucket::AuthRegisterIp, &address_key(&headers, &peer)).await? {
        return Ok(refused);
    }
    if req.email.trim().is_empty() || req.password.trim().is_empty() || req.name.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "email, password and name are required".to_string(),
        ));
    }

    if req.password.len() < 8 {
        return Err(ApiError::BadRequest(
            "password must be at least 8 characters".to_string(),
        ));
    }
    validate_password_bytes(&req.password)?;

    let normalized_email = req.email.trim().to_lowercase();

    // Once the instance has people, only an admin may register: refuse everyone else before the
    // expensive password hash, so an anonymous request costs one cheap query.
    let admin_checked = if count_users(&state.db).await? > 0 {
        require_admin_caller(&state, &headers).await?;
        true
    } else {
        false
    };
    let password_hash = hash_password(req.password).await?;

    let tx = state.db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock($1)",
        vec![USER_BOOTSTRAP_LOCK_KEY.into()],
    ))
    .await?;
    let user_count = count_users(&tx).await?;

    // The first account is the admin. If another registration won the race for it meanwhile, the
    // caller must be an admin after all.
    let role = if user_count == 0 {
        "admin".to_string()
    } else {
        if !admin_checked {
            require_admin_caller(&state, &headers).await?;
        }
        "user".to_string()
    };

    let existing = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM users WHERE email = $1".to_string(),
            vec![normalized_email.clone().into()],
        ))
        .await?;
    if existing.is_some() {
        return Err(ApiError::Conflict("email already registered".to_string()));
    }

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (email, password_hash, name, role, is_active, created_at, updated_at) VALUES ($1, $2, $3, $4, true, now(), now())"
            .to_string(),
        vec![
            normalized_email.clone().into(),
            password_hash.into(),
            req.name.trim().to_string().into(),
            role.into(),
        ],
    ))
    .await?;

    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id::text as id, email, name, role, avatar_url, session_version, created_at, updated_at FROM users WHERE email = $1"
                .to_string(),
            vec![normalized_email.into()],
        ))
        .await?
        .ok_or(ApiError::Internal)?;
    let session_version = row
        .try_get::<i64>("", "session_version")
        .map_err(|_| ApiError::Internal)?;
    let user = user_response_from_row(&row)?;
    tx.commit().await?;

    let jwt = jwt_manager(&state);
    let (tokens, cookies) = build_auth_response(&jwt, &state, &user, session_version, &new_session_id()).await?;
    let mut resp = ApiResponse::success(AuthResponse { user, tokens }).into_response();
    resp.headers_mut().append(header::SET_COOKIE, cookies.0);
    resp.headers_mut().append(header::SET_COOKIE, cookies.1);
    Ok(resp)
}

/// Number of human accounts; zero means the instance still waits for its first person.
async fn count_users<C: ConnectionTrait>(conn: &C) -> Result<i64, ApiError> {
    let row = conn
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT COUNT(*)::bigint as total FROM users WHERE entity_type = 'human'".to_string(),
        ))
        .await?
        .ok_or(ApiError::Internal)?;
    row.try_get::<i64>("", "total").map_err(|_| ApiError::Internal)
}

/// Refuses unless the request carries the session of a live instance admin.
async fn require_admin_caller(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let denied = || ApiError::Forbidden("admin access required".to_string());
    let access_token = extract_bearer_token(headers)
        .or_else(|| extract_cookie_token(headers, "access_token"))
        .ok_or_else(denied)?;
    let claims = jwt_manager(state)
        .verify_access_token(&access_token)
        .map_err(|_| denied())?;
    load_live_user_session(state, &claims).await.map_err(|_| denied())?;
    ensure_admin_user(state, &claims.sub).await
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let keys = rate::LoginKeys {
        ip: address_key(&headers, &peer),
        pair: account_address_key(&req.email, &headers, &peer),
        account: account_key(&req.email),
    };
    let buckets = rate::LoginBuckets::CONSOLE;
    let known = match rate::login_admit(&state.db, buckets, &keys).await {
        Ok(known) => known,
        Err(error) => return refusal(error),
    };
    let row = match check_login_credentials(&state, &req.email, req.password).await {
        Ok(row) => row,
        Err(error) => {
            if matches!(error, ApiError::Unauthorized(_))
                && let Err(refused) = rate::login_failed(&state.db, buckets, &keys, known).await
            {
                return refusal(refused);
            }
            return Err(error);
        }
    };
    rate::login_succeeded(&state.db, buckets, &keys).await;
    let session_version = row
        .try_get::<i64>("", "session_version")
        .map_err(|_| ApiError::Internal)?;

    let user = user_response_from_row(&row)?;

    let jwt = jwt_manager(&state);
    let (tokens, response) = build_auth_response(&jwt, &state, &user, session_version, &new_session_id()).await?;

    let mut resp = ApiResponse::success(AuthResponse { user, tokens }).into_response();
    resp.headers_mut().append(header::SET_COOKIE, response.0);
    resp.headers_mut().append(header::SET_COOKIE, response.1);
    Ok(resp)
}

pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(req): Json<RefreshRequest>,
) -> Result<Response, ApiError> {
    if let Some(refused) = limit(&state, RateBucket::AuthRefreshIp, &address_key(&headers, &peer)).await? {
        return Ok(refused);
    }
    let refresh_token = req
        .refresh_token
        .or_else(|| extract_cookie_token(&headers, "refresh_token"))
        .or_else(|| extract_bearer_token(&headers))
        .ok_or_else(|| ApiError::Unauthorized("missing refresh token".to_string()))?;

    let jwt = jwt_manager(&state);
    let claims = jwt
        .verify_refresh_token(&refresh_token)
        .map_err(|_| ApiError::Unauthorized("invalid refresh token".to_string()))?;

    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id::text as id, email, name, role, is_active, session_version, avatar_url, created_at, updated_at,
                    EXISTS (SELECT 1 FROM console_sessions r WHERE r.session_id=$2::uuid AND r.revoked_at IS NOT NULL) AS revoked
             FROM users WHERE id = $1::uuid"
                .to_string(),
            vec![claims.sub.clone().into(), session_id(&claims)?.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".to_string()))?;

    let is_active = row.try_get::<bool>("", "is_active").map_err(|_| ApiError::Internal)?;
    let revoked = row.try_get::<bool>("", "revoked").map_err(|_| ApiError::Internal)?;
    let session_version = row
        .try_get::<i64>("", "session_version")
        .map_err(|_| ApiError::Internal)?;
    if !is_active || revoked || session_version != claims.sv {
        return Err(ApiError::Unauthorized("invalid refresh token".to_string()));
    }

    let user = user_response_from_row(&row)?;

    // A refresh continues the same sign-in (verification guarantees the id).
    let sid = claims
        .sid
        .clone()
        .ok_or_else(|| ApiError::Unauthorized("invalid refresh token".to_string()))?;
    let (tokens, cookies) = build_auth_response(&jwt, &state, &user, session_version, &sid).await?;
    let mut resp = ApiResponse::success(AuthResponse { user, tokens }).into_response();
    resp.headers_mut().append(header::SET_COOKIE, cookies.0);
    resp.headers_mut().append(header::SET_COOKIE, cookies.1);
    Ok(resp)
}

/// Verify a console request, preserving the access credential's precedence and refusal.
pub(crate) async fn authenticate_console_request(
    state: &AppState,
    access: Option<&str>,
    logout_headers: Option<&HeaderMap>,
) -> Result<JwtClaims, ApiError> {
    let jwt = jwt_manager(state);
    let access = access
        .ok_or_else(|| ApiError::Unauthorized("missing access token".into()))
        .and_then(|token| {
            jwt.verify_access_token(token)
                .map_err(|_| ApiError::Unauthorized("invalid access token".into()))
        });
    let result = match access {
        Ok(claims) => load_live_user_session(state, &claims).await.map(|_| claims),
        Err(error) => Err(error),
    };
    let error = match result {
        Err(error @ ApiError::Unauthorized(_)) => error,
        other => return other,
    };
    let Some(refresh) = logout_headers
        .and_then(|headers| extract_cookie_token(headers, "refresh_token"))
        .and_then(|token| jwt.verify_refresh_token(&token).ok())
    else {
        return Err(error);
    };
    match load_live_user_session(state, &refresh).await {
        Ok(_) => Ok(refresh),
        Err(ApiError::Unauthorized(_)) => Err(error),
        Err(db_error) => Err(db_error),
    }
}

/// Ends the presented console sign-in only.
///
/// Its access and refresh tokens and the streams opened with them stop working. Other console
/// sign-ins, delegated grants and site operator sessions of the account share
/// `users.session_version` and therefore must not see it change.
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    claims: Option<Extension<JwtClaims>>,
) -> Result<Response, ApiError> {
    use crate::middleware::write_credential::WriteCredential;
    if let (WriteCredential::Session { session, .. }, Some(Extension(claims))) = (WriteCredential::current()?, claims) {
        // The row lives until the latest `exp` signed for this sign-in: the one recorded at
        // login and refresh, the presented access token's, and the refresh cookie's when it
        // belongs to the same sign-in. Never derived from the current TTL settings.
        let refresh_exp = extract_cookie_token(&headers, "refresh_token")
            .and_then(|token| jwt_manager(&state).verify_refresh_token(&token).ok())
            .filter(|refresh| refresh.sid == claims.sid && refresh.sub == claims.sub)
            .map_or(0, |refresh| refresh.exp);
        let expires = i64::try_from(claims.exp.max(refresh_exp)).map_err(|_| ApiError::Internal)?;
        state
            .db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO console_sessions (session_id, user_id, expires_at, revoked_at)
                 VALUES ($1, $2::uuid, to_timestamp($3::bigint), now())
                 ON CONFLICT (session_id) DO UPDATE
                 SET revoked_at = coalesce(console_sessions.revoked_at, now()),
                     expires_at = greatest(console_sessions.expires_at, excluded.expires_at)",
                vec![session.into(), claims.sub.clone().into(), expires.into()],
            ))
            .await?;
    }
    let mut resp = ApiResponse::ok().into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        clear_cookie_header("access_token", state.cfg.allow_insecure_cookies),
    );
    resp.headers_mut().append(
        header::SET_COOKIE,
        clear_cookie_header("refresh_token", state.cfg.allow_insecure_cookies),
    );
    Ok(resp)
}

/// Only a bot of the whole workspace with write permission may submit a package draft.
pub async fn package_upload_capability(
    bot: Option<Extension<BotAuthContext>>,
    access: Option<Extension<BotAccess>>,
) -> StatusCode {
    if matches!(access, Some(Extension(BotAccess::Workspace)))
        && bot.is_some_and(|Extension(bot)| bot_permissions_allow(&bot.permissions, BotPermission::Write))
    {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::FORBIDDEN
    }
}

/// Preserve an authentication challenge. An inconclusive check (including an exhausted
/// delegated grant or an authentication database failure) denies the capability with 403.
pub async fn package_upload_status(response: Response) -> StatusCode {
    match response.extensions().get::<crate::response::OperationResponseMeta>() {
        Some(meta) if meta.business_code == 401 => StatusCode::UNAUTHORIZED,
        None if response.status() == StatusCode::UNAUTHORIZED => StatusCode::UNAUTHORIZED,
        None if response.status() == StatusCode::NO_CONTENT => StatusCode::NO_CONTENT,
        _ => StatusCode::FORBIDDEN,
    }
}

pub async fn me(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<crate::middleware::bot_auth::BotAuthContext>>,
) -> Result<impl IntoResponse, ApiError> {
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id::text as id, email, name, role, avatar_url, created_at, updated_at FROM users WHERE id = $1::uuid"
                .to_string(),
            vec![claims.sub.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".to_string()))?;

    let user = user_response_from_row(&row)?;

    let bot = match bot {
        Some(Extension(context)) => {
            let scope = state
                .db
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT project_scope FROM workspace_bots WHERE id = $1".to_string(),
                    vec![context.bot_id.into()],
                ))
                .await?
                .ok_or_else(|| ApiError::Unauthorized("invalid bot token".to_string()))?;
            Some(MeBot {
                bot_id: context.bot_id,
                workspace_id: context.workspace_id,
                permissions: context.permissions,
                project_scope: scope
                    .try_get::<String>("", "project_scope")
                    .map_err(|_| ApiError::Internal)?,
            })
        }
        None => None,
    };

    Ok(ApiResponse::success(MeResponse { user, bot }))
}

pub async fn update_profile(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Json(req): Json<UpdateProfileRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = claims.sub.clone();
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest("name cannot be empty".to_string()));
    }

    let email = req.email.trim().to_lowercase();
    if email.is_empty() {
        return Err(ApiError::BadRequest("email cannot be empty".to_string()));
    }

    let avatar_url = req.avatar_url.and_then(|value| {
        let trimmed = value.trim().to_string();
        if trimmed.is_empty() { None } else { Some(trimmed) }
    });

    let existing = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM users WHERE email = $1 AND id != $2::uuid".to_string(),
            vec![email.clone().into(), user_id.clone().into()],
        ))
        .await?;
    if existing.is_some() {
        return Err(ApiError::Conflict("email already exists".to_string()));
    }

    let result = state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE users SET name = $1, email = $2, avatar_url = $3, updated_at = now() WHERE id = $4::uuid"
                .to_string(),
            vec![name.to_string().into(), email.into(), avatar_url.into(), user_id.into()],
        ))
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::Unauthorized("user not found".to_string()));
    }

    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id::text as id, email, name, role, avatar_url, created_at, updated_at FROM users WHERE id = $1::uuid"
                .to_string(),
            vec![claims.sub.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".to_string()))?;

    Ok(ApiResponse::success(MeResponse {
        user: user_response_from_row(&row)?,
        bot: None,
    }))
}

pub async fn update_password(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Json(req): Json<UpdatePasswordRequest>,
) -> Result<impl IntoResponse, ApiError> {
    if req.current_password.trim().is_empty() || req.new_password.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "current_password and new_password are required".to_string(),
        ));
    }
    if req.new_password.trim().len() < 8 {
        return Err(ApiError::BadRequest(
            "password must be at least 8 characters".to_string(),
        ));
    }
    validate_password_bytes(&req.new_password)?;

    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT password_hash, entity_type FROM users WHERE id = $1::uuid".to_string(),
            vec![claims.sub.clone().into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".to_string()))?;

    let entity_type = row
        .try_get::<String>("", "entity_type")
        .map_err(|_| ApiError::Internal)?;
    if entity_type == "bot" {
        return Err(ApiError::Forbidden("bot user password cannot be changed".to_string()));
    }

    let password_hash = row
        .try_get::<String>("", "password_hash")
        .map_err(|_| ApiError::Internal)?;
    let current_ok = verify_password(req.current_password, password_hash, "invalid current password").await?;
    if !current_ok {
        return Err(ApiError::Unauthorized("invalid current password".to_string()));
    }

    let new_hash = hash_password(req.new_password).await?;
    let user_uuid =
        uuid::Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let tx = state.db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE users SET password_hash = $1, session_version = session_version + 1, updated_at = now() WHERE id = $2::uuid"
            .to_string(),
        vec![new_hash.into(), claims.sub.into()],
    ))
    .await?;
    // Connected applications end with the password, in the same transaction.
    crate::oauth::manage::revoke_user_grants(
        &tx,
        user_uuid,
        crate::oauth::grants::RevokeReason::PasswordChanged,
        crate::oauth::grants::Actor::User(user_uuid),
    )
    .await?;
    tx.commit().await?;

    Ok(ApiResponse::ok())
}

pub async fn get_preferences(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
) -> Result<impl IntoResponse, ApiError> {
    let prefs = load_notification_preferences(&state, &claims.sub).await?;
    Ok(ApiResponse::success(PreferencesResponse {
        notification_prefs: prefs,
        email_available: email_available(),
    }))
}

pub async fn update_preferences(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Json(req): Json<UpdatePreferencesRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let prefs_value = serde_json::to_value(&req.notification_prefs).map_err(|_| ApiError::internal())?;
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE users SET notification_prefs = notification_prefs || ($1::jsonb - 'plugin_sound'), updated_at=now()
         WHERE id=$2::uuid RETURNING notification_prefs",
            vec![prefs_value.into(), claims.sub.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::unauthenticated("user not found"))?;
    Ok(ApiResponse::success(PreferencesResponse {
        notification_prefs: NotificationPreferences::from_stored(row.try_get("", "notification_prefs")?),
        email_available: email_available(),
    }))
}

/// A bcrypt hash of a random password, verified against when an e-mail is unknown or has no
/// password, so a failed login takes as long whether or not the account exists.
static DUMMY_PASSWORD_HASH: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
    use rand::RngCore;
    let mut secret = [0_u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut secret);
    hash(hex::encode(secret), DEFAULT_COST).ok()
});

/// Spends one bcrypt verification on the dummy hash.
pub(crate) async fn burn_password_check(password: String) {
    let _ = tokio::task::spawn_blocking(move || {
        DUMMY_PASSWORD_HASH
            .as_deref()
            .map(|dummy| verify(password, dummy).unwrap_or(false))
    })
    .await;
}

/// The console credential check (e-mail and password), shared with the site operator login
/// (contract C3 section 6.3): no bot logs in with a password, an account without a password or an
/// inactive account is refused, and an unknown e-mail costs the same bcrypt work as a known one.
/// Returns the `users` row (`id`, `email`, `name`, `role`, `is_active`, `session_version`, ...).
pub(crate) async fn check_login_credentials(
    state: &AppState,
    email: &str,
    password: String,
) -> Result<QueryResult, ApiError> {
    let normalized_email = email.trim().to_lowercase();

    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id::text as id, email, password_hash, name, role, entity_type, is_active, session_version, avatar_url, created_at, updated_at FROM users WHERE email = $1"
                .to_string(),
            vec![normalized_email.into()],
        ))
        .await?;
    let Some(row) = row else {
        burn_password_check(password).await;
        return Err(ApiError::Unauthorized("invalid email or password".to_string()));
    };

    let entity_type = row
        .try_get::<String>("", "entity_type")
        .map_err(|_| ApiError::Internal)?;
    if entity_type == "bot" {
        burn_password_check(password).await;
        return Err(ApiError::Unauthorized("invalid email or password".to_string()));
    }

    let password_hash = row.try_get::<String>("", "password_hash").unwrap_or_default();
    if password_hash.is_empty() {
        burn_password_check(password).await;
        return Err(ApiError::Unauthorized("invalid email or password".to_string()));
    }
    let verified = verify_password(password, password_hash, "invalid email or password").await?;
    if !verified {
        return Err(ApiError::Unauthorized("invalid email or password".to_string()));
    }
    let is_active = row.try_get::<bool>("", "is_active").map_err(|_| ApiError::Internal)?;
    if !is_active {
        return Err(ApiError::Unauthorized("invalid email or password".to_string()));
    }
    let user_id_str = row.try_get::<String>("", "id").map_err(|_| ApiError::Internal)?;
    let user_id = uuid::Uuid::parse_str(&user_id_str).map_err(|_| ApiError::Internal)?;
    let user_email = row.try_get::<String>("", "email").map_err(|_| ApiError::Internal)?;
    let user_role = row.try_get::<String>("", "role").map_err(|_| ApiError::Internal)?;
    crate::enterprise::sso::check_password_login_allowed(&state.db, user_id, &user_email, &user_role).await?;
    Ok(row)
}

/// bcrypt silently truncates passwords longer than 72 bytes and rejects embedded NUL bytes
/// (`BcryptError::InvalidPassword`). Validate before hashing so every caller answers 400 cleanly.
pub(crate) fn validate_password_bytes(password: &str) -> Result<(), ApiError> {
    if password.as_bytes().contains(&0) {
        return Err(ApiError::BadRequest("password must not contain NUL bytes".to_string()));
    }
    if password.len() > 72 {
        return Err(ApiError::BadRequest("password must be at most 72 bytes".to_string()));
    }
    Ok(())
}

/// bcrypt is CPU-bound. Running it on the async worker would stall other requests for the
/// duration of `DEFAULT_COST`.
pub(crate) async fn hash_password(password: String) -> Result<String, ApiError> {
    validate_password_bytes(&password)?;
    tokio::task::spawn_blocking(move || hash(password, DEFAULT_COST))
        .await
        .map_err(|_| ApiError::Internal)?
        .map_err(|err| match err {
            bcrypt::BcryptError::Truncation(_) => ApiError::BadRequest("invalid password".to_string()),
            _ => ApiError::Internal,
        })
}

pub(crate) async fn verify_password(
    password: String,
    password_hash: String,
    failure: &'static str,
) -> Result<bool, ApiError> {
    match tokio::task::spawn_blocking(move || verify(password, &password_hash)).await {
        Ok(Ok(matched)) => Ok(matched),
        Ok(Err(_)) => Err(ApiError::Unauthorized(failure.to_string())),
        Err(_) => Err(ApiError::Internal),
    }
}

fn jwt_manager(state: &AppState) -> JwtManager {
    JwtManager::new(
        state.cfg.jwt_secret.expose(),
        state.cfg.jwt_access_ttl_seconds,
        state.cfg.jwt_refresh_ttl_seconds,
    )
}

fn user_response_from_row(row: &QueryResult) -> Result<UserResponse, ApiError> {
    let created_at = row
        .try_get::<platform::timestamp::Timestamp>("", "created_at")
        .ok()
        .map(platform::timestamp::Timestamp::to_rfc3339);
    let updated_at = row
        .try_get::<platform::timestamp::Timestamp>("", "updated_at")
        .ok()
        .map(platform::timestamp::Timestamp::to_rfc3339);

    Ok(UserResponse {
        id: row.try_get::<String>("", "id").map_err(|_| ApiError::Internal)?,
        email: row.try_get::<String>("", "email").map_err(|_| ApiError::Internal)?,
        name: row.try_get::<String>("", "name").map_err(|_| ApiError::Internal)?,
        role: row.try_get::<String>("", "role").ok(),
        avatar_url: row.try_get::<Option<String>>("", "avatar_url").ok().flatten(),
        created_at,
        updated_at,
    })
}

async fn load_notification_preferences(state: &AppState, user_id: &str) -> Result<NotificationPreferences, ApiError> {
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT notification_prefs FROM users WHERE id = $1::uuid".to_string(),
            vec![user_id.to_string().into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".to_string()))?;

    let value = row
        .try_get::<serde_json::Value>("", "notification_prefs")
        .unwrap_or(serde_json::Value::Null);

    Ok(NotificationPreferences::from_stored(value))
}

/// Issues the tokens of console sign-in `session_id` and records the latest expiry they carry,
/// so a later sign-out keeps its row for as long as any of them can be presented.
async fn build_auth_response(
    jwt: &JwtManager,
    state: &AppState,
    user: &UserResponse,
    session_version: i64,
    session_id: &str,
) -> Result<(AuthTokens, (HeaderValue, HeaderValue)), ApiError> {
    let issued = jwt
        .issue_console_session(&user.id, &user.email, session_version, session_id)
        .map_err(|_| ApiError::Internal)?;
    let sid = uuid::Uuid::parse_str(session_id).map_err(|_| ApiError::Internal)?;
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO console_sessions (session_id, user_id, expires_at)
             VALUES ($1, $2::uuid, to_timestamp($3::bigint))
             ON CONFLICT (session_id) DO UPDATE
             SET expires_at = greatest(console_sessions.expires_at, excluded.expires_at)",
            vec![sid.into(), user.id.clone().into(), issued.expires_at.into()],
        ))
        .await?;
    let (access_token, refresh_token) = (issued.access, issued.refresh);

    let tokens = AuthTokens {
        access_token: access_token.clone(),
        refresh_token: refresh_token.clone(),
        token_type: "Bearer",
        access_expires_in: state.cfg.jwt_access_ttl_seconds,
        refresh_expires_in: state.cfg.jwt_refresh_ttl_seconds,
    };

    let access_cookie = auth_cookie_header(
        "access_token",
        &access_token,
        state.cfg.jwt_access_ttl_seconds,
        state.cfg.allow_insecure_cookies,
    )?;
    let refresh_cookie = auth_cookie_header(
        "refresh_token",
        &refresh_token,
        state.cfg.jwt_refresh_ttl_seconds,
        state.cfg.allow_insecure_cookies,
    )?;

    Ok((tokens, (access_cookie, refresh_cookie)))
}

/// Issues a fresh console session (`console_sessions` row + access/refresh JWT pair + cookies)
/// for an already-authenticated active user (e.g. after Enterprise SSO OIDC/SAML verification).
pub(crate) async fn issue_sso_console_session(
    state: &AppState,
    user_id: uuid::Uuid,
) -> Result<(AuthResponse, (HeaderValue, HeaderValue)), ApiError> {
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id::text AS id, email, name, role, avatar_url, is_active, session_version, \
                    created_at, updated_at \
             FROM users WHERE id = $1",
            vec![user_id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".to_string()))?;

    let is_active = row.try_get::<bool>("", "is_active").map_err(|_| ApiError::Internal)?;
    if !is_active {
        return Err(ApiError::Unauthorized("user account is inactive".to_string()));
    }
    let session_version = row
        .try_get::<i64>("", "session_version")
        .map_err(|_| ApiError::Internal)?;
    let user = user_response_from_row(&row)?;
    let jwt = jwt_manager(state);
    let (tokens, cookies) = build_auth_response(&jwt, state, &user, session_version, &new_session_id()).await?;
    Ok((AuthResponse { user, tokens }, cookies))
}

/// `Secure` is dropped only when `allow_insecure_cookies` is true, which
/// [`platform::config::AppConfig::from_config`] only ever sets when `server.bind_addr` also
/// resolves to a loopback host — see `auth.allow_insecure_cookies` in `config/sylvode.example.toml`.
/// Every other deployment gets `Secure` unconditionally (fail closed).
const fn secure_attribute(allow_insecure_cookies: bool) -> &'static str {
    if allow_insecure_cookies { "" } else { "; Secure" }
}

fn auth_cookie_header(
    name: &str,
    value: &str,
    max_age_seconds: i64,
    allow_insecure_cookies: bool,
) -> Result<HeaderValue, ApiError> {
    let secure = secure_attribute(allow_insecure_cookies);
    let cookie = format!("{name}={value}; HttpOnly; Path=/; Max-Age={max_age_seconds}; SameSite=Lax{secure}");
    HeaderValue::from_str(&cookie).map_err(|_| ApiError::Internal)
}

fn clear_cookie_header(name: &str, allow_insecure_cookies: bool) -> HeaderValue {
    let secure = secure_attribute(allow_insecure_cookies);
    HeaderValue::from_str(&format!("{name}=; HttpOnly; Path=/; Max-Age=0; SameSite=Lax{secure}"))
        .unwrap_or_else(|_| HeaderValue::from_static(""))
}

pub fn extract_bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ")?;
    Some(normalize_non_bot_token(token, token.trim()).to_owned())
}

pub fn extract_cookie_token(headers: &HeaderMap, key: &str) -> Option<String> {
    let cookie_header = headers.get(header::COOKIE)?.to_str().ok()?;
    cookie_header.split(';').find_map(|cookie| {
        let (k, v) = cookie.trim_start().split_once('=')?;
        (k == key).then(|| normalize_non_bot_token(v, v.trim_end()).to_owned())
    })
}

/// Preserve bot claims for strict wire parsing. Other credentials keep the separator handling
/// of their transport (both ends for a bearer, trailing whitespace for a cookie).
fn normalize_non_bot_token<'a>(raw: &'a str, normalized: &'a str) -> &'a str {
    if normalized.len() != raw.len() && matches!(sv_credential::BotToken::classify(raw), Ok(None)) {
        normalized
    } else {
        raw
    }
}

/// Deletes console sign-in rows whose every token has expired (verifier leeway included).
///
/// # Errors
///
/// The database error of the delete.
pub async fn prune_console_sessions(db: &impl ConnectionTrait) -> Result<u64, sea_orm::DbErr> {
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        "DELETE FROM console_sessions WHERE expires_at < now() - interval '120 seconds'",
    ))
    .await
    .map(|done| done.rows_affected())
}

/// Whether console sign-in `session` is still live, share-locking its row until the caller's
/// transaction ends so a concurrent sign-out waits for it. `None` (in-process synthetic claims) and
/// a sign-in without a row (never recorded) are live.
///
/// # Errors
///
/// The database error of the lookup.
pub(crate) async fn hold_console_sign_in(
    conn: &impl ConnectionTrait,
    session: Option<uuid::Uuid>,
) -> Result<bool, sea_orm::DbErr> {
    let Some(session) = session else { return Ok(true) };
    let row = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT revoked_at IS NULL AS live FROM console_sessions WHERE session_id=$1 FOR SHARE",
            vec![session.into()],
        ))
        .await?;
    row.map_or(Ok(true), |row| row.try_get::<bool>("", "live"))
}

/// A fresh console sign-in id.
fn new_session_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The console sign-in of `claims`, if the token carries one. A malformed id is refused.
pub(crate) fn session_id(claims: &JwtClaims) -> Result<Option<uuid::Uuid>, ApiError> {
    claims
        .sid
        .as_deref()
        .map(uuid::Uuid::parse_str)
        .transpose()
        .map_err(|_| ApiError::Unauthorized("invalid access token".to_string()))
}

pub(crate) struct LiveUserSession {
    pub role: String,
}

/// Rejects a user access token whose session was revoked or whose account is inactive.
///
/// `sv` is the `users.session_version` baked into the token. Deactivation and password changes
/// increment that column, so a still-unexpired refresh token cannot mint a new access token and
/// an access token cannot keep calling the API. A signed-out console session (`sid` recorded in
/// `console_sessions` with `revoked_at`) is refused the same way.
pub(crate) async fn load_live_user_session(state: &AppState, claims: &JwtClaims) -> Result<LiveUserSession, ApiError> {
    live_user_session_on(&state.db, claims).await
}

pub(crate) async fn live_user_session_on(
    db: &impl ConnectionTrait,
    claims: &JwtClaims,
) -> Result<LiveUserSession, ApiError> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role, is_active, session_version,
                    EXISTS (SELECT 1 FROM console_sessions r WHERE r.session_id=$2::uuid AND r.revoked_at IS NOT NULL) AS revoked
             FROM users WHERE id = $1::uuid"
                .to_string(),
            vec![claims.sub.clone().into(), session_id(claims)?.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("invalid access token".to_string()))?;

    let role = row.try_get::<String>("", "role").map_err(|_| ApiError::Internal)?;
    let is_active = row.try_get::<bool>("", "is_active").map_err(|_| ApiError::Internal)?;
    let revoked = row.try_get::<bool>("", "revoked").map_err(|_| ApiError::Internal)?;
    let session_version = row
        .try_get::<i64>("", "session_version")
        .map_err(|_| ApiError::Internal)?;
    if !is_active || revoked || session_version != claims.sv {
        return Err(ApiError::Unauthorized("invalid access token".to_string()));
    }
    Ok(LiveUserSession { role })
}

async fn ensure_admin_user(state: &AppState, user_id: &str) -> Result<(), ApiError> {
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role, is_active FROM users WHERE id = $1::uuid".to_string(),
            vec![user_id.to_string().into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Forbidden("admin access required".to_string()))?;

    let role = row.try_get::<String>("", "role").map_err(|_| ApiError::Internal)?;
    let is_active = row.try_get::<bool>("", "is_active").map_err(|_| ApiError::Internal)?;

    if !is_active || role != "admin" {
        return Err(ApiError::Forbidden("admin access required".to_string()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use axum::http::{HeaderMap, HeaderValue, header};

    #[tokio::test]
    async fn package_upload_verdict_denies_unexpected_auth_statuses() {
        use StatusCode as S;

        for (transport, business_code, expected) in [
            (S::NO_CONTENT, None, S::NO_CONTENT),
            (S::UNAUTHORIZED, None, S::UNAUTHORIZED),
            (S::OK, Some(401), S::UNAUTHORIZED),
            (S::OK, Some(403), S::FORBIDDEN),
            (S::TOO_MANY_REQUESTS, None, S::FORBIDDEN),
            (S::SERVICE_UNAVAILABLE, None, S::FORBIDDEN),
            (S::OK, Some(500), S::FORBIDDEN),
            (S::OK, None, S::FORBIDDEN),
        ] {
            let mut response = transport.into_response();
            if let Some(code) = business_code {
                response
                    .extensions_mut()
                    .insert(crate::response::OperationResponseMeta {
                        business_code: code,
                        error_summary: None,
                    });
            }
            assert_eq!(package_upload_status(response).await, expected);
        }
    }

    fn make_headers(key: axum::http::HeaderName, value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(key, HeaderValue::from_str(value).unwrap());
        headers
    }

    // ── extract_bearer_token ──────────────────────────────────────────────────

    #[test]
    fn bearer_token_standard() {
        let headers = make_headers(header::AUTHORIZATION, "Bearer abc123");
        assert_eq!(extract_bearer_token(&headers), Some("abc123".to_string()));
    }

    #[test]
    fn bearer_token_trims_only_non_bot_credentials() {
        let headers = make_headers(header::AUTHORIZATION, "Bearer   mytoken  ");
        assert_eq!(extract_bearer_token(&headers).as_deref(), Some("mytoken"));
        let padded_bot = format!(" {} ", sv_credential::test_support::shaped(1));
        let headers = make_headers(header::AUTHORIZATION, &format!("Bearer {padded_bot}"));
        assert_eq!(extract_bearer_token(&headers).as_deref(), Some(padded_bot.as_str()));
    }

    #[test]
    fn bearer_token_lowercase_bearer_returns_none() {
        // "bearer " is not "Bearer " — case-sensitive prefix match
        let headers = make_headers(header::AUTHORIZATION, "bearer abc123");
        assert_eq!(extract_bearer_token(&headers), None);
    }

    #[test]
    fn bearer_token_no_authorization_header_returns_none() {
        let headers = HeaderMap::new();
        assert_eq!(extract_bearer_token(&headers), None);
    }

    #[test]
    fn bearer_token_basic_scheme_returns_none() {
        let headers = make_headers(header::AUTHORIZATION, "Basic dXNlcjpwYXNz");
        assert_eq!(extract_bearer_token(&headers), None);
    }

    // ── extract_cookie_token ──────────────────────────────────────────────────

    #[test]
    fn cookie_single_match() {
        let headers = make_headers(header::COOKIE, "access_token=tok123");
        assert_eq!(
            extract_cookie_token(&headers, "access_token"),
            Some("tok123".to_string())
        );
    }

    #[test]
    fn cookie_multi_find_correct_key() {
        let headers = make_headers(header::COOKIE, "session=xyz; access_token=tok456; lang=en");
        assert_eq!(
            extract_cookie_token(&headers, "access_token"),
            Some("tok456".to_string())
        );
    }

    #[test]
    fn cookie_key_not_present_returns_none() {
        let headers = make_headers(header::COOKIE, "session=xyz; lang=en");
        assert_eq!(extract_cookie_token(&headers, "access_token"), None);
    }

    #[test]
    fn cookie_no_cookie_header_returns_none() {
        let headers = HeaderMap::new();
        assert_eq!(extract_cookie_token(&headers, "access_token"), None);
    }

    #[test]
    fn cookie_exact_match_no_prefix_overlap() {
        // "access_token_ext" must NOT match key "access_token"
        let headers = make_headers(header::COOKIE, "access_token_ext=val");
        assert_eq!(extract_cookie_token(&headers, "access_token"), None);
    }

    #[test]
    fn cookie_refresh_token_extracted() {
        let headers = make_headers(header::COOKIE, "access_token=aaa; refresh_token=bbb");
        assert_eq!(extract_cookie_token(&headers, "refresh_token"), Some("bbb".to_string()));
    }

    #[test]
    fn password_validation_rejects_nul_bytes_and_over_72_bytes() {
        assert!(matches!(
            validate_password_bytes("pass\0word"),
            Err(ApiError::BadRequest(_))
        ));
        assert!(matches!(
            validate_password_bytes(&"a".repeat(73)),
            Err(ApiError::BadRequest(_))
        ));
        assert!(validate_password_bytes(&"a".repeat(72)).is_ok());
    }
}
