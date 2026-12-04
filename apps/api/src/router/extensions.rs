//! Routes of the `extensions` area: installations of packages and their actions.
//!
//! Request, upgrade and preview accept a bot of the whole workspace as well as a person; every other
//! route sits behind the JWT middleware, which no bot or delegated token passes.

use api::{
    extensions::install::{handlers, invoke},
    middleware, routes,
};
use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware as axum_middleware,
    routing::{get, post},
};
use platform::app::AppState;

/// Bodies of the installation routes are small JSON documents.
const BODY_LIMIT: usize = 256 * 1024;
/// Payment webhook bodies are bounded to 512 KiB.
const PAYMENT_WEBHOOK_BODY_LIMIT: usize = 512 * 1024;

pub(super) fn routes(auth_state: &AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/workspaces/{workspace_id}/installations",
            post(handlers::request_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/installations",
            get(handlers::list_installations).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/installations/preview",
            post(handlers::preview_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}",
            get(handlers::get_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/generations",
            post(handlers::upgrade_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/review",
            get(handlers::review_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/approve",
            post(handlers::approve_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/reject",
            post(handlers::reject_generation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/disable",
            post(handlers::disable_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/enable",
            post(handlers::enable_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/revoke",
            post(handlers::revoke_installation).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/invocations",
            get(handlers::list_invocations).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/calls",
            get(handlers::list_calls).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::auth::jwt_auth_middleware,
            )),
        )
        .route(
            "/api/v1/installations/{installation_id}/actions/{action}",
            post(invoke::invoke_action)
                .route_layer(axum::Extension(invoke::ReceiptKey::default()))
                .layer(DefaultBodyLimit::max(invoke::BODY_LIMIT))
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::auth::jwt_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/installations/{installation_id}/settings",
            get(routes::extensions_external::get_installation_settings)
                .put(routes::extensions_external::put_installation_settings)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/installations/{installation_id}/secrets",
            get(routes::extensions_external::list_installation_secrets)
                .put(routes::extensions_external::put_installation_secret)
                .delete(routes::extensions_external::delete_installation_secret)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/installations/{installation_id}/egress",
            get(routes::extensions_external::list_installation_egress)
                .post(routes::extensions_external::create_installation_egress)
                .delete(routes::extensions_external::delete_installation_egress)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/installations/{installation_id}/jobs",
            get(routes::extensions_external::list_installation_jobs).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/installations/{installation_id}/jobs/{job_id}/replay",
            post(routes::extensions_external::replay_installation_job).route_layer(
                axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                ),
            ),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/projects/{project_id}/payment-gateways",
            get(routes::extensions_external::list_payment_gateways)
                .put(routes::extensions_external::put_payment_gateway)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/payments/webhooks/{workspace_id}/{provider_key}",
            post(routes::extensions_external::receive_payment_webhook)
                .layer(DefaultBodyLimit::max(PAYMENT_WEBHOOK_BODY_LIMIT)),
        )
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}
