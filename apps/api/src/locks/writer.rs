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
    /// An explicit object grant may admit a human without a workspace seat.
    Flow,
    /// Workspace-backed HTTP creation requires a live seat as well as object ACL access.
    FlowMember,
    Workspace,
    /// Changing a member or deleting a project also requires an administrator seat.
    WorkspaceAdminSeat,
}

/// The presented identity used by a guarded write. The middleware supplies delegated and
/// extension context for the lifetime of the same request.
pub enum WriteCredential {
    Session {
        user: Uuid,
        version: i64,
        expires_at: i64,
    },
    Bot {
        context: BotAuthContext,
        token_hash: String,
    },
}

impl WriteCredential {
    pub fn from_auth(claims: &JwtClaims, bot: Option<&BotAuthContext>) -> Result<Self, ApiError> {
        let invalid = || ApiError::Unauthorized("invalid access token".into());
        if claims.token_type != platform::auth::TokenType::Access {
            return Err(invalid());
        }
        let user = Uuid::parse_str(&claims.sub).map_err(|_| invalid())?;
        if let Some(context) = bot {
            if context.bot_id != user {
                return Err(invalid());
            }
            return Ok(Self::Bot {
                context: context.clone(),
                token_hash: presented_bot_hash().ok_or_else(invalid)?,
            });
        }
        Ok(Self::Session {
            user,
            version: claims.sv,
            expires_at: i64::try_from(claims.exp).map_err(|_| invalid())?,
        })
    }

    pub const fn actor(&self) -> Uuid {
        match self {
            Self::Session { user, .. } => *user,
            Self::Bot { context, .. } => context.bot_id,
        }
    }
    pub const fn bot_id(&self) -> Option<Uuid> {
        match self {
            Self::Session { .. } => None,
            Self::Bot { context, .. } => Some(context.bot_id),
        }
    }
}

impl Locks<W> {
    pub(crate) async fn writer(
        self,
        claims: &JwtClaims,
        bot: Option<&BotAuthContext>,
        scope: WriterScope,
    ) -> Result<(Locks<A>, String), ApiError> {
        self.credential(&WriteCredential::from_auth(claims, bot)?, scope).await
    }

    pub(crate) async fn credential(
        self,
        credential: &WriteCredential,
        scope: WriterScope,
    ) -> Result<(Locks<A>, String), ApiError> {
        let ws = self.workspace;
        if let WriteCredential::Bot {
            context: bot,
            token_hash,
        } = credential
        {
            let denied = || ApiError::Forbidden("bot credential no longer authorizes this write".into());
            self.tx
                .query_one(sql(
                    "SELECT id FROM users WHERE id=$1 AND entity_type='bot' AND is_active FOR SHARE",
                    vec![bot.bot_id.into()],
                ))
                .await?
                .ok_or_else(denied)?;
            let row = self
                .tx
                .query_one(sql(
                    "SELECT b.permissions, b.project_scope, b.default_project_level, m.role,
                        EXISTS (SELECT 1 FROM bot_runners WHERE bot_id=b.id) AS runner
                 FROM workspace_bots b
                 JOIN workspace_members m ON m.user_id=b.id AND m.workspace_id=b.workspace_id
                 WHERE b.id=$1 AND b.workspace_id=$2 AND b.token_hash=$3 AND b.transport_surface=$4
                   AND b.is_active AND (b.expires_at IS NULL OR b.expires_at>clock_timestamp())",
                    vec![
                        bot.bot_id.into(),
                        ws.into(),
                        token_hash.as_str().into(),
                        bot.surface.as_wire().into(),
                    ],
                ))
                .await?
                .ok_or_else(denied)?;
            let runner = row.try_get("", "runner")?;
            let project_scope: String = row.try_get("", "project_scope")?;
            if !matches!(
                scope,
                WriterScope::Project | WriterScope::Flow | WriterScope::FlowMember
            ) && (runner || project_scope != "workspace")
            {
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
        let WriteCredential::Session {
            user: actor,
            version,
            expires_at,
        } = *credential
        else {
            return Err(ApiError::Internal);
        };
        let locks = self
            .session_actor(
                actor,
                version,
                expires_at,
                matches!(scope, WriterScope::Flow | WriterScope::FlowMember),
            )
            .await?;
        let member = locks
            .tx()
            .query_one(sql(
                "SELECT role FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
                vec![ws.into(), actor.into()],
            ))
            .await?;
        let role = match member {
            Some(row) => row.try_get("", "role")?,
            None if scope == WriterScope::Flow
                && crate::oauth::delegated::current().is_none()
                && crate::extensions::current().is_none() =>
            {
                "__flow_guest".to_owned()
            }
            None => return Err(ApiError::not_found("workspace not found or access denied")),
        };
        if let Some(app) = crate::oauth::delegated::current() {
            if app.workspace_id != ws || app.user_id != actor {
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
            let projects = match &app.projects {
                crate::oauth::scopes::ProjectScope::All => None,
                crate::oauth::scopes::ProjectScope::Selected(ids) => Some(ids.to_vec()),
            };
            locks
                .tx()
                .query_one(sql(
                    "SELECT 1 FROM oauth_tokens t JOIN oauth_grants g ON g.id=t.grant_id
                 LEFT JOIN workspace_delegation_settings s ON s.workspace_id=g.workspace_id
                 WHERE t.id=$1 AND g.workspace_id=$2 AND g.user_id=$3 AND g.user_session_version=$4
                   AND t.kind='access' AND t.client_id=g.client_id AND t.resource=$7
                   AND t.scopes @> $8 AND t.scopes <@ $8 AND g.scopes @> $8
                   AND ((g.project_mode='all' AND $9::uuid[] IS NULL) OR (g.project_mode='selected' AND $9 IS NOT NULL
                     AND ARRAY(SELECT project_id FROM oauth_grant_projects WHERE grant_id=g.id ORDER BY project_id)=$9))
                   AND g.id=$5 AND g.client_id=$6 AND t.revoked_at IS NULL AND t.expires_at>clock_timestamp()
                   AND g.status='active' AND g.expires_at>clock_timestamp() AND coalesce(s.allow_connected_apps,true)",
                    vec![
                        app.token_id.into(),
                        ws.into(),
                        actor.into(),
                        version.into(),
                        app.grant_id.into(),
                        app.client_id.as_ref().into(),
                        app.resource.as_str().into(),
                        app.scopes.to_names().into(),
                        projects.into(),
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

#[derive(Clone, Copy)]
pub enum WriterTarget {
    Project(Uuid),
    Sprint(Uuid),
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
                Self::Project(id) => ("SELECT workspace_id FROM projects WHERE id=$1", id, "project not found"),
                Self::Sprint(id) => (
                    "SELECT p.workspace_id FROM sprints s JOIN projects p ON p.id=s.project_id WHERE s.id=$1",
                    id,
                    "sprint not found",
                ),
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
            Self::Issue(_) | Self::Sprint(_) | Self::Project(_) => WriterScope::Project,
            Self::Milestone(_) => WriterScope::Workspace,
        };
        locks.writer(claims, bot, scope).await
    }
}
