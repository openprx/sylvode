//! HTTP handlers for the composable spaces substrate (`/api/v1/workspaces/{workspace_id}/spaces*`
//! and `/api/v1/workspaces/{workspace_id}/links*`).

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims};
use uuid::Uuid;

use crate::{
    error::ApiError,
    middleware::bot_auth::BotAuthContext,
    response::ApiResponse,
    spaces::{
        store,
        types::{
            ApplyPresetRequest, CreateMountRequest, CreateSpaceLinkRequest, CreateSpaceRequest, ListSpaceLinksQuery,
            ListSpacesQuery, UpdateMountRequest, UpdateSpaceRequest,
        },
    },
};

/// `GET /api/v1/workspaces/{workspace_id}/spaces`
pub async fn list_spaces(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Query(query): Query<ListSpacesQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::list_spaces(&state, &claims, bot.as_ref(), workspace_id, query).await?;
    Ok(ApiResponse::success(data))
}

/// `POST /api/v1/workspaces/{workspace_id}/spaces`
pub async fn create_space(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<CreateSpaceRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::create_space(&state, &claims, bot.as_ref(), workspace_id, req).await?;
    Ok(ApiResponse::success(data))
}

/// `PATCH /api/v1/workspaces/{workspace_id}/spaces/{space_id}`
pub async fn update_space(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, space_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateSpaceRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::update_space(&state, &claims, bot.as_ref(), workspace_id, space_id, req).await?;
    Ok(ApiResponse::success(data))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/spaces/{space_id}`
pub async fn delete_space(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, space_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::delete_space(&state, &claims, bot.as_ref(), workspace_id, space_id).await?;
    Ok(ApiResponse::success(data))
}

/// `POST /api/v1/workspaces/{workspace_id}/spaces/apply-preset`
pub async fn apply_preset(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<ApplyPresetRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::apply_preset(&state, &claims, bot.as_ref(), workspace_id, req).await?;
    Ok(ApiResponse::success(data))
}

/// `POST /api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts`
pub async fn create_mount(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, space_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<CreateMountRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::create_mount(&state, &claims, bot.as_ref(), workspace_id, space_id, req).await?;
    Ok(ApiResponse::success(data))
}

/// `PATCH /api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts/{mount_id}`
pub async fn update_mount(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, space_id, mount_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(req): Json<UpdateMountRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::update_mount(&state, &claims, bot.as_ref(), workspace_id, space_id, mount_id, req).await?;
    Ok(ApiResponse::success(data))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts/{mount_id}`
pub async fn delete_mount(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, space_id, mount_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::delete_mount(&state, &claims, bot.as_ref(), workspace_id, space_id, mount_id).await?;
    Ok(ApiResponse::success(data))
}

/// `GET /api/v1/workspaces/{workspace_id}/links`
pub async fn list_links(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Query(query): Query<ListSpaceLinksQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::list_links(&state, &claims, bot.as_ref(), workspace_id, query).await?;
    Ok(ApiResponse::success(data))
}

/// `POST /api/v1/workspaces/{workspace_id}/links`
pub async fn create_link(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<CreateSpaceLinkRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::create_link(&state, &claims, bot.as_ref(), workspace_id, req).await?;
    Ok(ApiResponse::success(data))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/links/{link_id}`
pub async fn delete_link(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, link_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let data = store::delete_link(&state, &claims, bot.as_ref(), workspace_id, link_id).await?;
    Ok(ApiResponse::success(data))
}
