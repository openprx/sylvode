//! Stage 4 global enterprise routes: multi-timezone, multi-currency FX snapshots,
//! enterprise SSO (OIDC PKCE/JWKS + SAML 2.0 + instant deprovision), and GDPR compliance.

use api::{middleware, routes};
use axum::{
    Router, middleware as axum_middleware,
    routing::{delete, get, patch, post},
};
use platform::app::AppState;

pub(super) fn routes(auth_state: &AppState) -> Router<AppState> {
    Router::new()
        // Personal IANA timezone (console user session)
        .route(
            "/api/v1/users/me/timezone",
            get(routes::enterprise::timezone::get_my_timezone)
                .patch(routes::enterprise::timezone::update_my_timezone)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::auth::jwt_auth_middleware,
                )),
        )
        // Workspace global timezone & multi-currency settings
        .route(
            "/api/v1/workspaces/{workspace_id}/settings/global",
            get(routes::enterprise::timezone::get_workspace_global_settings)
                .patch(routes::enterprise::timezone::update_workspace_global_settings)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        // Workspace FX rate snapshots
        .route(
            "/api/v1/workspaces/{workspace_id}/exchange-rates",
            get(routes::enterprise::currency::list_exchange_rates)
                .put(routes::enterprise::currency::upsert_exchange_rate)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/exchange-rates/{rate_id}",
            delete(routes::enterprise::currency::delete_exchange_rate).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        // Workspace Enterprise SSO provider CRUD & instant deprovision
        .route(
            "/api/v1/workspaces/{workspace_id}/sso/providers",
            get(routes::enterprise::sso::list_sso_providers)
                .post(routes::enterprise::sso::create_sso_provider)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/sso/providers/{provider_id}",
            patch(routes::enterprise::sso::update_sso_provider)
                .delete(routes::enterprise::sso::delete_sso_provider)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/sso/deprovision/{user_id}",
            post(routes::enterprise::sso::deprovision_sso_user).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        // Public Enterprise SSO discovery, start, and callback
        .route(
            "/api/v1/sso/workspaces/{ws_slug}/providers",
            get(routes::enterprise::sso::discover_workspace_sso_providers),
        )
        .route("/api/v1/sso/{provider_id}/start", post(routes::enterprise::sso::start_sso_login))
        .route("/api/v1/sso/{provider_id}/callback", post(routes::enterprise::sso::sso_callback))
        // Workspace GDPR data export & cryptographic erasure
        .route(
            "/api/v1/workspaces/{workspace_id}/gdpr/requests",
            get(routes::enterprise::gdpr::list_gdpr_requests).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/gdpr/export",
            post(routes::enterprise::gdpr::request_gdpr_export).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/gdpr/erasure",
            post(routes::enterprise::gdpr::request_gdpr_erasure).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
}
