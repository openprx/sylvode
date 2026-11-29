//! Console-only background plugin events.
pub mod rules;
pub mod stream;
mod viewer;
use super::statement;
use crate::{
    error::ApiError,
    response::ApiResponse,
    routes::auth::{extract_bearer_token, extract_cookie_token, load_live_user_session},
};
use axum::{
    Extension, Json,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use platform::{
    app::AppState,
    auth::{JwtClaims, JwtManager},
};
use sea_orm::ConnectionTrait;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
pub(super) use viewer::{background_entry, background_read};
pub use viewer::{check, discovery};

fn refusal(status: StatusCode, code: &'static str) -> Response {
    let mut response = (status, Json(json!({"code":code}))).into_response();
    if status == StatusCode::TOO_MANY_REQUESTS {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
    }
    response
}
fn expired(claims: &JwtClaims) -> bool {
    usize::try_from(time::OffsetDateTime::now_utc().unix_timestamp()).map_or(true, |now| now >= claims.exp)
}
pub async fn console(State(state): State<AppState>, mut req: Request, next: Next) -> Result<Response, ApiError> {
    let headers = req.headers();
    let console_only = || refusal(StatusCode::FORBIDDEN, "console_session_required");
    let unauthenticated = || refusal(StatusCode::UNAUTHORIZED, "unauthenticated");
    let Some(token) = extract_bearer_token(headers).or_else(|| extract_cookie_token(headers, "access_token")) else {
        return Ok(if extract_cookie_token(headers, "sv_site_v").is_some() {
            console_only()
        } else {
            unauthenticated()
        });
    };
    if token.starts_with(platform::BOT_TOKEN_PREFIX)
        || token.starts_with("sva_")
        || req.extensions().get::<crate::extensions::InternalCall>().is_some()
    {
        return Ok(console_only());
    }
    let jwt = JwtManager::new(
        state.cfg.jwt_secret.expose(),
        state.cfg.jwt_access_ttl_seconds,
        state.cfg.jwt_refresh_ttl_seconds,
    );
    let Ok(claims) = jwt.verify_access_token(&token) else {
        return Ok(unauthenticated());
    };
    if expired(&claims) || load_live_user_session(&state, &claims).await.is_err() {
        return Ok(unauthenticated());
    }
    let human = state
        .db
        .query_one(statement(
            "SELECT 1 FROM users WHERE id=$1::uuid AND entity_type='human'",
            vec![claims.sub.clone().into()],
        ))
        .await?;
    if human.is_none() {
        return Ok(console_only());
    }
    let credential = crate::middleware::write_credential::WriteCredential::session(&claims)?;
    req.extensions_mut().insert(claims);
    Ok(credential.scope(next.run(req)).await)
}

async fn member(state: &AppState, ws: Uuid, user: Uuid) -> Result<bool, ApiError> {
    super::enabled()?;
    super::require_extensions()?;
    Ok(state
        .db
        .query_one(statement(
            "SELECT 1 FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
            vec![ws.into(), user.into()],
        ))
        .await?
        .is_some())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundPatch {
    muted: Option<bool>,
    volume: Option<u8>,
}
pub async fn patch_sound(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Json(patch): Json<SoundPatch>,
) -> Result<Response, ApiError> {
    if patch.volume.is_some_and(|v| v > 100) || (patch.muted.is_none() && patch.volume.is_none()) {
        return Err(ApiError::invalid_update("expected muted or a volume between 0 and 100"));
    }
    let row = state
        .db
        .query_one(statement(
            "UPDATE users SET notification_prefs=jsonb_set(notification_prefs,'{plugin_sound}',
         '{\"muted\":false,\"volume\":70}'::jsonb || coalesce(notification_prefs->'plugin_sound','{}'::jsonb)
         || jsonb_strip_nulls(jsonb_build_object('muted',$2::boolean,'volume',$3::integer))),updated_at=now()
         WHERE id=$1::uuid RETURNING notification_prefs->'plugin_sound' AS sound",
            vec![
                claims.sub.into(),
                patch.muted.into(),
                patch.volume.map(i32::from).into(),
            ],
        ))
        .await?
        .ok_or_else(|| ApiError::unauthenticated("user not found"))?;
    Ok(ApiResponse::success(row.try_get::<Value>("", "sound")?).into_response())
}

/// Resolve level-F keys before taking any form lock. Validation reads only those locked rows.
pub(super) async fn subscription_forms(
    tx: &sea_orm::DatabaseTransaction,
    project: Uuid,
    manifest: &crate::plugins::package_v3::ManifestV3,
) -> Result<Vec<Uuid>, ApiError> {
    let keys: Vec<_> = manifest
        .events
        .iter()
        .filter_map(|s| manifest.read(&s.read))
        .map(|r| r.form_key.clone())
        .collect();
    let rows = tx
        .query_all(statement(
            "SELECT id FROM project_forms WHERE project_id=$1 AND key=ANY($2) AND archived_at IS NULL ORDER BY id",
            vec![project.into(), keys.into()],
        ))
        .await?;
    rows.iter().map(|row| Ok(row.try_get("", "id")?)).collect()
}

/// The upload is project-independent. Bind under the project's lock, against its live form definitions.
pub(super) async fn validate_subscription_fields(
    tx: &sea_orm::DatabaseTransaction,
    ids: &[Uuid],
    manifest: &crate::plugins::package_v3::ManifestV3,
) -> Result<(), ApiError> {
    let invalid = || {
        ApiError::invalid_update(
            "subscription fields require a live single_select or boolean field of the declared read",
        )
    };
    for sub in &manifest.events {
        let read = manifest.read(&sub.read).ok_or_else(invalid)?;
        let row = tx
            .query_one(statement(
                "SELECT schema FROM project_forms WHERE id=ANY($1) AND key=$2 AND archived_at IS NULL",
                vec![ids.to_vec().into(), read.form_key.clone().into()],
            ))
            .await?
            .ok_or_else(invalid)?;
        let schema = row.try_get::<Value>("", "schema")?;
        let fields = crate::forms::schema::parse_fields(&schema).map_err(|_| invalid())?;
        if !sub.fields.iter().all(|key| {
            fields
                .iter()
                .any(|f| &f.key == key && matches!(f.field_type.as_str(), "single_select" | "boolean"))
        }) {
            return Err(invalid());
        }
    }
    Ok(())
}
