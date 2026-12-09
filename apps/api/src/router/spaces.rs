//! Routes of the `spaces` area: composable spaces tree, module mounts, presets, and typed links.

use api::{middleware, routes};
use axum::{
    Router, middleware as axum_middleware,
    routing::{delete, get, patch, post},
};
use platform::app::AppState;

pub(super) fn routes(auth_state: &AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/workspaces/{workspace_id}/spaces",
            get(routes::spaces::list_spaces)
                .post(routes::spaces::create_space)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/spaces/apply-preset",
            post(routes::spaces::apply_preset).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/spaces/{space_id}",
            patch(routes::spaces::update_space)
                .delete(routes::spaces::delete_space)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts",
            post(routes::spaces::create_mount).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts/{mount_id}",
            patch(routes::spaces::update_mount)
                .delete(routes::spaces::delete_mount)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/links",
            get(routes::spaces::list_links)
                .post(routes::spaces::create_link)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    middleware::bot_auth::bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/links/{link_id}",
            delete(routes::spaces::delete_link).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
}
