use super::{
    ApiError, ApiResponse, AppState, BotAuthContext, ConnectionTrait, Deserialize, Extension, IntoResponse, Json,
    JwtClaims, Path, State, Timestamp, Uuid, load_sprint,
};
use crate::{
    locks::{A, C, Locks, WriterTarget},
    middleware::{
        bot_auth::EventSurface,
        scoped_bot::{Level, Secondary, ensure_bot_level},
    },
    services::sprint_moves::{self, MoveScope, sql},
};
use axum::http::HeaderMap;
use std::collections::HashSet;

pub fn unavailable() -> ApiError {
    ApiError::forbidden("sprint items unavailable")
}
pub fn uniform(error: ApiError) -> ApiError {
    match error.kind() {
        crate::error::ApiErrorKind::Forbidden | crate::error::ApiErrorKind::NotFound => unavailable(),
        _ => error,
    }
}
pub fn check_ids(add: &[Uuid], remove: &[Uuid]) -> Result<(), ApiError> {
    if add.len().saturating_add(remove.len()) > 200 {
        return Err(ApiError::invalid_update("at most 200 items per request"));
    }
    let mut seen = HashSet::new();
    if !add.iter().chain(remove).all(|id| seen.insert(*id)) {
        return Err(ApiError::invalid_update("duplicate membership selection"));
    }
    Ok(())
}

fn tool_request(headers: &HeaderMap, bot: Option<&BotAuthContext>) -> bool {
    headers.contains_key("x-sylvode-mcp-tool")
        || bot.is_some_and(|b| {
            matches!(
                b.surface,
                EventSurface::McpHttp | EventSurface::McpSse | EventSurface::McpStdio | EventSurface::CliToolsCall
            )
        })
}
pub fn item_tool(headers: &HeaderMap, bot: Option<&BotAuthContext>) -> Option<&'static [&'static str]> {
    tool_request(headers, bot).then_some(&["issues", "board"])
}

pub async fn authorize_project(locks: &Locks<A>, project: Uuid, bot: Option<&BotAuthContext>) -> Result<(), ApiError> {
    if crate::oauth::delegated::current().is_some_and(|app| !app.projects.contains(project)) {
        return Err(unavailable());
    }
    locks
        .tx()
        .query_one(sql(
            "SELECT 1 FROM projects WHERE id=$1 AND workspace_id=$2",
            vec![project.into(), locks.workspace().into()],
        ))
        .await?
        .ok_or_else(unavailable)?;
    ensure_bot_level(
        locks.tx(),
        bot.map(|b| b.bot_id),
        Secondary::Project(project),
        Level::Write,
    )
    .await
    .map_err(uniform)
}

pub(super) struct Writer {
    pub locks: Locks<C>,
    pub scope: MoveScope,
    pub role: String,
}
impl Writer {
    pub async fn begin(
        state: &AppState,
        claims: &JwtClaims,
        bot: Option<&BotAuthContext>,
        headers: &HeaderMap,
        target: WriterTarget,
        item_tool_group: bool,
    ) -> Result<Self, ApiError> {
        let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::unauthenticated("invalid user id"))?;
        let (locks, role) = target.begin(state, claims, bot).await.map_err(|error| {
            if error.kind() == crate::error::ApiErrorKind::NotFound {
                unavailable()
            } else {
                error
            }
        })?;
        let workspace_id = locks.workspace();
        let project_id = match target {
            WriterTarget::Project(id) => id,
            WriterTarget::Sprint(id) | WriterTarget::Issue(id) => {
                let query = match target {
                    WriterTarget::Sprint(_) => {
                        "SELECT s.project_id FROM sprints s JOIN projects p ON p.id=s.project_id WHERE s.id=$1 AND p.workspace_id=$2"
                    }
                    _ => {
                        "SELECT wi.project_id FROM work_items wi JOIN projects p ON p.id=wi.project_id WHERE wi.id=$1 AND p.workspace_id=$2"
                    }
                };
                locks
                    .tx()
                    .query_one(sql(query, vec![id.into(), workspace_id.into()]))
                    .await?
                    .ok_or_else(unavailable)?
                    .try_get("", "project_id")?
            }
            WriterTarget::Milestone(_) => return Err(ApiError::internal()),
        };
        authorize_project(&locks, project_id, bot).await?;
        let caps: &[&str] = if item_tool_group {
            &["issues", "board"]
        } else {
            &["sprints", "milestones"]
        };
        let locks = locks
            .cycle_policy(project_id, tool_request(headers, bot).then_some(caps))
            .await
            .map_err(uniform)?;
        Ok(Self {
            locks,
            scope: MoveScope {
                workspace: workspace_id,
                project: project_id,
                actor: actor_id,
            },
            role,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SprintMembershipRequest {
    pub sprint_id: Uuid,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SprintItemsRequest {
    #[serde(default)]
    pub add: Vec<Uuid>,
    #[serde(default)]
    pub remove: Vec<Uuid>,
}

async fn apply(
    state: &AppState,
    writer: Writer,
    sprint: Uuid,
    selection: SprintItemsRequest,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    let scope = writer.scope;
    let locks = writer.locks.sprint_rows(scope.project, &[sprint]).await?;
    let row = load_sprint(locks.tx(), sprint).await?.ok_or_else(unavailable)?;
    if !matches!(row.status.as_str(), "planned" | "active") {
        return Err(unavailable());
    }
    let ids: Vec<_> = selection.add.iter().chain(&selection.remove).copied().collect();
    let locks = locks.cycle_items(scope.project, &ids).await.map_err(uniform)?;
    let now = Timestamp::now();
    let mut changes = Vec::new();
    for id in selection.add {
        if sprint_moves::add(locks.tx(), sprint, id, scope.actor, "manual", None, now).await? {
            changes.push(sprint_moves::changed(locks.tx(), id, now).await?);
        }
    }
    for id in selection.remove {
        if sprint_moves::close(
            locks.tx(),
            sprint,
            id,
            scope.actor,
            sprint_moves::Removal {
                outcome: "removed",
                target: None,
                finished_at_close: None,
            },
            now,
        )
        .await?
        {
            changes.push(sprint_moves::changed(locks.tx(), id, now).await?);
        }
    }
    locks.commit().await?;
    sprint_moves::emit(state, scope, changes);
    Ok(ApiResponse::ok())
}

pub async fn update_sprint_items(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    headers: HeaderMap,
    Path(sprint): Path<Uuid>,
    Json(body): Json<SprintItemsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    check_ids(&body.add, &body.remove)?;
    let writer = Writer::begin(
        &state,
        &claims,
        bot.as_deref(),
        &headers,
        WriterTarget::Sprint(sprint),
        false,
    )
    .await?;
    apply(&state, writer, sprint, body).await
}
pub async fn add_item_sprint(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    headers: HeaderMap,
    Path(item): Path<Uuid>,
    Json(body): Json<SprintMembershipRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let writer = Writer::begin(
        &state,
        &claims,
        bot.as_deref(),
        &headers,
        WriterTarget::Issue(item),
        true,
    )
    .await?;
    apply(
        &state,
        writer,
        body.sprint_id,
        SprintItemsRequest {
            add: vec![item],
            remove: vec![],
        },
    )
    .await
}
pub async fn remove_item_sprint(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    headers: HeaderMap,
    Path((item, sprint)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let writer = Writer::begin(
        &state,
        &claims,
        bot.as_deref(),
        &headers,
        WriterTarget::Issue(item),
        true,
    )
    .await?;
    apply(
        &state,
        writer,
        sprint,
        SprintItemsRequest {
            add: vec![],
            remove: vec![item],
        },
    )
    .await
}
