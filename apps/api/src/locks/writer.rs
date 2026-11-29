//! Recheck the middleware principal after waiting for the workspace guard.
use platform::auth::JwtClaims;
use sea_orm::ConnectionTrait;
use uuid::Uuid;

use super::{A, Locks, W, sql};
use crate::{
    error::ApiError,
    middleware::bot_auth::{
        BotAuthContext, BotPermission, bot_permissions_allow, bot_role_from_permissions, effective_bot_permissions,
        presented_bot_hash,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WriterScope {
    Project,
    Workspace,
    /// Changing a member or deleting a project also requires an administrator seat.
    WorkspaceAdminSeat,
}

impl Locks<W> {
    pub(crate) async fn writer(
        self,
        claims: &JwtClaims,
        bot: Option<&BotAuthContext>,
        scope: WriterScope,
    ) -> Result<(Locks<A>, String), ApiError> {
        let ws = self.workspace;
        if let Some(bot) = bot {
            let denied = || ApiError::Forbidden("bot credential no longer authorizes this write".into());
            let token_hash = presented_bot_hash().ok_or_else(denied)?;
            let row = self
                .tx
                .query_one(sql(
                    "SELECT b.permissions, b.project_scope, b.default_project_level, m.role,
                        EXISTS (SELECT 1 FROM bot_runners WHERE bot_id=b.id) AS runner
                 FROM workspace_bots b JOIN users u ON u.id=b.id
                 JOIN workspace_members m ON m.user_id=b.id AND m.workspace_id=b.workspace_id
                 WHERE b.id=$1 AND b.workspace_id=$2 AND b.token_hash=$3 AND b.transport_surface=$4
                   AND b.is_active AND u.is_active AND (b.expires_at IS NULL OR b.expires_at>clock_timestamp())
                 FOR SHARE OF u",
                    vec![
                        bot.bot_id.into(),
                        ws.into(),
                        token_hash.into(),
                        bot.surface.as_wire().into(),
                    ],
                ))
                .await?
                .ok_or_else(denied)?;
            let runner = row.try_get("", "runner")?;
            let project_scope: String = row.try_get("", "project_scope")?;
            if scope != WriterScope::Project && (runner || project_scope != "workspace") {
                return Err(denied());
            }
            if scope == WriterScope::WorkspaceAdminSeat
                && !matches!(row.try_get::<String>("", "role")?.as_str(), "owner" | "admin")
            {
                return Err(denied());
            }
            let permissions = effective_bot_permissions(
                &row.try_get("", "permissions")?,
                runner,
                &project_scope,
                &row.try_get::<String>("", "default_project_level")?,
            );
            if !bot_permissions_allow(&permissions, BotPermission::Write) {
                return Err(denied());
            }
            return Ok((self.next(), bot_role_from_permissions(&permissions)));
        }
        let actor = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
        let locks = self.actor(actor, claims.sv).await?;
        let role: String = locks
            .tx()
            .query_one(sql(
                "SELECT role FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
                vec![ws.into(), actor.into()],
            ))
            .await?
            .ok_or_else(|| ApiError::not_found("workspace not found or access denied"))?
            .try_get("", "role")?;
        if let Some(app) = crate::oauth::delegated::current() {
            if app.workspace_id != ws {
                return Err(ApiError::Forbidden("outside the connected workspace".into()));
            }
            // Consent can sweep grants in several workspaces. Take its client and
            // per-user/client locks in consent order before reading the token and grant.
            let invalid = || ApiError::Unauthorized("invalid access token".into());
            crate::oauth::token::load_active_client_shared(locks.tx(), &app.client_id)
                .await?
                .ok_or_else(invalid)?;
            locks
                .tx()
                .execute(sql(
                    "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 0))",
                    vec![crate::oauth::grants::consent_key(actor, &app.client_id).into()],
                ))
                .await?;
            locks
                .tx()
                .query_one(sql(
                    "SELECT 1 FROM oauth_tokens t JOIN oauth_grants g ON g.id=t.grant_id
                 LEFT JOIN workspace_delegation_settings s ON s.workspace_id=g.workspace_id
                 WHERE t.id=$1 AND g.workspace_id=$2 AND g.user_id=$3 AND g.user_session_version=$4
                   AND g.id=$5 AND g.client_id=$6 AND t.revoked_at IS NULL AND t.expires_at>clock_timestamp()
                   AND g.status='active' AND g.expires_at>clock_timestamp() AND coalesce(s.allow_connected_apps,true)",
                    vec![
                        app.token_id.into(),
                        ws.into(),
                        actor.into(),
                        claims.sv.into(),
                        app.grant_id.into(),
                        app.client_id.as_ref().into(),
                    ],
                ))
                .await?
                .ok_or_else(invalid)?;
            return Ok((locks, "member".into()));
        }
        if let Some(call) = crate::extensions::current() {
            let denied = || ApiError::Forbidden("installation permission changed".into());
            let cover = crate::extensions::current_cover().ok_or_else(denied)?;
            let live = crate::extensions::install::live::load(locks.tx(), call.installation_id)
                .await
                .map_err(|err| match err {
                    crate::extensions::install::live::LoadError::Unavailable => ApiError::Internal,
                    crate::extensions::install::live::LoadError::Refused(_) => denied(),
                })?;
            if let Some(approver) = call.approver
                && (live.approver != Some(approver)
                    || !crate::extensions::install::live::approver_is_admin(locks.tx(), ws, approver)
                        .await
                        .map_err(|_| ApiError::Internal)?)
            {
                return Err(denied());
            }
            if live.view.workspace_id != ws
                || live.view.generation != call.generation
                || !cover.still_granted(&live.view)
            {
                return Err(denied());
            }
        }
        Ok((locks, role))
    }
}

pub enum WriterTarget {
    Issue(Uuid),
    Milestone(Uuid),
}

impl WriterTarget {
    pub(crate) async fn begin(
        &self,
        state: &platform::app::AppState,
        claims: &JwtClaims,
        bot: Option<&BotAuthContext>,
    ) -> Result<(Locks<A>, String), ApiError> {
        let scoped = bot
            .map(|ctx| ctx.workspace_id)
            .or_else(|| crate::oauth::delegated::current().map(|ctx| ctx.workspace_id))
            .or_else(|| crate::extensions::current_cover().map(|cover| cover.workspace_id()));
        let workspace = if let Some(ws) = scoped {
            ws
        } else {
            // A human JWT carries no workspace. Authenticate before the routing lookup;
            // the guarded query later checks the target still belongs to this workspace.
            crate::routes::auth::load_live_user_session(state, claims).await?;
            let (query, id, missing) = match self {
                Self::Issue(id) => (
                    "SELECT p.workspace_id FROM work_items wi JOIN projects p ON p.id=wi.project_id WHERE wi.id=$1",
                    id,
                    "issue not found",
                ),
                Self::Milestone(id) => (
                    "SELECT workspace_id FROM milestones WHERE id=$1",
                    id,
                    "milestone not found",
                ),
            };
            state
                .db
                .query_one(sql(query, vec![(*id).into()]))
                .await?
                .ok_or_else(|| ApiError::not_found(missing))?
                .try_get("", "workspace_id")?
        };
        let locks = super::begin(&state.db, workspace, super::WsMode::Guard).await?;
        let scope = match self {
            Self::Issue(_) => WriterScope::Project,
            Self::Milestone(_) => WriterScope::Workspace,
        };
        locks.writer(claims, bot, scope).await
    }
}
