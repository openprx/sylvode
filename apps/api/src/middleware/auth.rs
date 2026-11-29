use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use platform::{
    app::AppState,
    auth::{JwtClaims, JwtManager},
};

use crate::{
    error::ApiError,
    routes::auth::{extract_bearer_token, extract_cookie_token, load_live_user_session},
};

pub async fn jwt_auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    // A request the plugin host dispatched: no token, the invoking user's live claims.
    if let Some(call) = req.extensions().get::<crate::extensions::InternalCall>().cloned() {
        return crate::extensions::handle_internal(&state, req, next, call).await;
    }
    let token = extract_bearer_token(req.headers())
        .or_else(|| extract_cookie_token(req.headers(), "access_token"))
        .ok_or_else(|| ApiError::Unauthorized("missing access token".to_string()))?;

    let jwt = JwtManager::new(
        state.cfg.jwt_secret.expose(),
        state.cfg.jwt_access_ttl_seconds,
        state.cfg.jwt_refresh_ttl_seconds,
    );
    let claims: JwtClaims = jwt
        .verify_access_token(&token)
        .map_err(|_| ApiError::Unauthorized("invalid access token".to_string()))?;
    load_live_user_session(&state, &claims).await?;

    let credential = crate::middleware::write_credential::WriteCredential::session(&claims)?;
    req.extensions_mut().insert(claims);
    Ok(credential.scope(next.run(req)).await)
}
