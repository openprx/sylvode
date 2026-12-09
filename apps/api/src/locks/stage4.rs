//! Ordered database lock helpers for Stage 4 global enterprise features (SSO provider updates,
//! single-use SSO auth state consumption, instant deprovision, and GDPR erasure).

use std::cmp::Ordering;

use platform::{auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement};
use serde_json::Value;
use uuid::Uuid;

use super::{A, Locks, W, WriteCredential, WriterScope, sql, workspace_not_found};
use crate::{
    error::ApiError,
    middleware::bot_auth::{
        BotAuthContext, BotPermission, BotRow, bot_permissions_allow, bot_role_from_permissions,
        presented_bot_entry_error,
    },
};

/// A locked `workspace_sso_providers` row for admin updates inside a workspace fence.
#[derive(Debug, Clone, FromQueryResult)]
pub struct LockedSsoProviderRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub protocol: String,
    pub slug: String,
    pub display_name: String,
    pub enabled: bool,
    pub enforce_sso: bool,
    pub issuer_url: String,
    pub client_id: Option<String>,
    pub jwks_uri: Option<String>,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub saml_idp_entity_id: Option<String>,
    pub saml_sso_url: Option<String>,
    pub saml_idp_cert_pem: Option<String>,
    pub allowed_domains: Vec<String>,
    pub attribute_map: Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A locked and consumed `sso_auth_states` row.
#[derive(Debug, Clone, FromQueryResult)]
pub struct ConsumedSsoAuthState {
    pub state: String,
    pub workspace_id: Uuid,
    pub provider_id: Uuid,
    pub pkce_verifier: String,
    pub pkce_verifier_hash: String,
    pub nonce: String,
    pub authn_request_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub redirect_to: Option<String>,
    pub expires_at: Timestamp,
}

/// A locked `users` row for deprovision or GDPR erasure.
#[derive(Debug, Clone, FromQueryResult)]
pub struct LockedUserRow {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub role: String,
    pub is_active: bool,
    pub session_version: i64,
    pub entity_type: String,
}

/// Result of acquiring level-`A` locks on both the operator and the revocation/erasure target in
/// deterministic ascending `Uuid` order (before any level-`S` epoch lock).
#[derive(Debug, Clone)]
pub struct RevocationActors {
    pub operator_role: String,
    pub actor_global_role: String,
    pub target_user: Option<LockedUserRow>,
}

/// Locks a `workspace_sso_providers` row `FOR UPDATE` inside a workspace-fenced transaction.
pub async fn lock_sso_provider_in_workspace(
    tx: &DatabaseTransaction,
    workspace_id: Uuid,
    provider_id: Uuid,
) -> Result<Option<LockedSsoProviderRow>, ApiError> {
    let row = LockedSsoProviderRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, protocol, slug, display_name, enabled, enforce_sso, \
                issuer_url, client_id, jwks_uri, authorization_endpoint, token_endpoint, \
                saml_idp_entity_id, saml_sso_url, saml_idp_cert_pem, allowed_domains, \
                attribute_map, created_at, updated_at \
         FROM workspace_sso_providers \
         WHERE workspace_id = $1 AND id = $2 \
         FOR UPDATE",
        vec![workspace_id.into(), provider_id.into()],
    ))
    .one(tx)
    .await?;
    Ok(row)
}

/// Atomically locks and marks a single-use `sso_auth_states` row consumed.
/// Returns `Ok(None)` if the state does not exist, belongs to another provider, has already been
/// consumed, or is expired.
pub async fn consume_sso_auth_state(
    tx: &DatabaseTransaction,
    state: &str,
    provider_id: Uuid,
) -> Result<Option<ConsumedSsoAuthState>, ApiError> {
    let row = ConsumedSsoAuthState::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT state, workspace_id, provider_id, pkce_verifier, pkce_verifier_hash, nonce, \
                authn_request_id, redirect_uri, redirect_to, expires_at \
         FROM sso_auth_states \
         WHERE state = $1 AND provider_id = $2 AND consumed_at IS NULL AND expires_at > now() \
         FOR UPDATE",
        vec![state.into(), provider_id.into()],
    ))
    .one(tx)
    .await?;

    let Some(auth_state) = row else {
        return Ok(None);
    };

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE sso_auth_states SET consumed_at = now() WHERE state = $1 AND consumed_at IS NULL",
        vec![auth_state.state.clone().into()],
    ))
    .await?;

    Ok(Some(auth_state))
}

/// Locks a target `users` row `FOR UPDATE`.
///
/// Callers that also pin an actor MUST acquire both `users` rows at level `A` in ascending `Uuid`
/// order via [`Locks::writer_and_target_for_revocation`] before entering level `S`
/// (`advance_epoch`).
pub async fn lock_user_for_revocation(
    tx: &DatabaseTransaction,
    user_id: Uuid,
) -> Result<Option<LockedUserRow>, ApiError> {
    let row = LockedUserRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, email, name, role, is_active, session_version, entity_type \
         FROM users \
         WHERE id = $1 \
         FOR UPDATE",
        vec![user_id.into()],
    ))
    .one(tx)
    .await?;
    Ok(row)
}

async fn lock_human_actor_shared(
    tx: &DatabaseTransaction,
    actor: Uuid,
    session_version: i64,
    human_required: bool,
    refused: impl Fn() -> ApiError,
) -> Result<String, ApiError> {
    let row = tx
        .query_one(sql(
            "SELECT role FROM users \
             WHERE id = $1 AND is_active AND session_version = $2 AND (NOT $3 OR entity_type = 'human') \
             FOR SHARE",
            vec![actor.into(), session_version.into(), human_required.into()],
        ))
        .await?
        .ok_or_else(refused)?;
    row.try_get::<String>("", "role").map_err(|_| ApiError::Internal)
}

async fn lock_human_self_for_update(
    tx: &DatabaseTransaction,
    actor: Uuid,
    session_version: i64,
    refused: impl Fn() -> ApiError,
) -> Result<LockedUserRow, ApiError> {
    LockedUserRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, email, name, role, is_active, session_version, entity_type \
         FROM users \
         WHERE id = $1 AND is_active AND session_version = $2 AND entity_type = 'human' \
         FOR UPDATE",
        vec![actor.into(), session_version.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(refused)
}

impl Locks<W> {
    /// Acquires level-`A` locks on both the operator (`claims` / `bot`) and `target_user_id`
    /// strictly inside level `A` (before any level-`S` `advance_epoch` call), avoiding both `S->A`
    /// lock-order inversion and `A`-level AB-BA deadlocks:
    /// - When `actor == target_user_id` (self-erasure), locks `users(actor)` directly `FOR UPDATE`
    ///   (no `FOR SHARE` -> `FOR UPDATE` upgrade).
    /// - When `actor != target_user_id`, locks `users(min(actor, target))` before
    ///   `users(max(actor, target))`.
    pub async fn writer_and_target_for_revocation(
        self,
        claims: &JwtClaims,
        bot: Option<&BotAuthContext>,
        scope: WriterScope,
        target_user_id: Uuid,
    ) -> Result<(Locks<A>, RevocationActors), ApiError> {
        let credential = WriteCredential::from_auth(claims, bot)?;
        let ws = self.workspace;

        if let WriteCredential::Bot {
            context: bot_ctx,
            token_hash,
        } = credential
        {
            let denied = || ApiError::forbidden("bot credential no longer authorizes this write");
            let lock_bot_seat = || async {
                self.tx
                    .query_one(sql(
                        "SELECT m.role FROM users u \
                         LEFT JOIN workspace_members m ON m.user_id = u.id AND m.workspace_id = $2 \
                         WHERE u.id = $1 AND u.entity_type = 'bot' \
                         FOR SHARE OF u",
                        vec![bot_ctx.bot_id.into(), ws.into()],
                    ))
                    .await
            };

            let (seat, target_user) = match bot_ctx.bot_id.cmp(&target_user_id) {
                Ordering::Equal => {
                    let target = lock_user_for_revocation(&self.tx, target_user_id).await?;
                    let seat = self
                        .tx
                        .query_one(sql(
                            "SELECT role FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
                            vec![ws.into(), bot_ctx.bot_id.into()],
                        ))
                        .await?;
                    (seat, target)
                }
                Ordering::Less => {
                    let seat = lock_bot_seat().await?;
                    let target = lock_user_for_revocation(&self.tx, target_user_id).await?;
                    (seat, target)
                }
                Ordering::Greater => {
                    let target = lock_user_for_revocation(&self.tx, target_user_id).await?;
                    let seat = lock_bot_seat().await?;
                    (seat, target)
                }
            };

            let row = BotRow::lookup(&self.tx, &token_hash).await?;
            let live = BotRow::authenticate(row).map_err(presented_bot_entry_error)?;
            if ws != bot_ctx.workspace_id || !live.matches_context(&bot_ctx) {
                return Err(denied());
            }
            let role = seat
                .ok_or_else(denied)?
                .try_get::<Option<String>>("", "role")?
                .ok_or_else(denied)?;
            if !live.workspace_wide() {
                return Err(denied());
            }
            if scope == WriterScope::WorkspaceAdminSeat && !matches!(role.as_str(), "owner" | "admin") {
                return Err(denied());
            }
            let permissions = live.effective_permissions();
            if !bot_permissions_allow(&permissions, BotPermission::Write) {
                return Err(denied());
            }
            return Ok((
                self.next(),
                RevocationActors {
                    operator_role: bot_role_from_permissions(&permissions),
                    actor_global_role: "bot".to_string(),
                    target_user,
                },
            ));
        }

        let WriteCredential::Session {
            user: actor,
            version,
            expires_at,
            session,
        } = credential
        else {
            return Err(ApiError::Internal);
        };

        let plugin = crate::extensions::current().is_some();
        let human_required = plugin || crate::oauth::delegated::current().is_some();
        let refused = || {
            if plugin {
                ApiError::Forbidden("forbidden".into())
            } else {
                ApiError::Unauthorized("invalid access token".into())
            }
        };

        let (actor_global_role, target_user) = match actor.cmp(&target_user_id) {
            Ordering::Equal => {
                let target = lock_human_self_for_update(&self.tx, actor, version, refused).await?;
                let role = target.role.clone();
                (role, Some(target))
            }
            Ordering::Less => {
                let role = lock_human_actor_shared(&self.tx, actor, version, human_required, refused).await?;
                let target = lock_user_for_revocation(&self.tx, target_user_id).await?;
                (role, target)
            }
            Ordering::Greater => {
                let target = lock_user_for_revocation(&self.tx, target_user_id).await?;
                let role = lock_human_actor_shared(&self.tx, actor, version, human_required, refused).await?;
                (role, target)
            }
        };

        if !crate::routes::auth::hold_console_sign_in(&self.tx, session).await? {
            return Err(refused());
        }
        if !plugin || expires_at != 0 {
            self.tx
                .query_one(sql(
                    "SELECT 1 WHERE $1::bigint > extract(epoch FROM clock_timestamp())",
                    vec![expires_at.into()],
                ))
                .await?
                .ok_or_else(refused)?;
        }

        let member = self
            .tx
            .query_one(sql(
                "SELECT role FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
                vec![ws.into(), actor.into()],
            ))
            .await?;
        let operator_role = match member {
            Some(row) => row.try_get::<String>("", "role")?,
            None => return Err(workspace_not_found()),
        };

        if let Some(app) = crate::oauth::delegated::current() {
            if app.workspace_id != ws || app.user_id != actor {
                return Err(ApiError::Forbidden("outside the connected workspace".into()));
            }
            let invalid = || ApiError::Unauthorized("invalid access token".into());
            crate::oauth::token::load_active_client_shared(&self.tx, &app.client_id)
                .await?
                .ok_or_else(invalid)?;
            self.tx
                .execute(sql(
                    "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 0))",
                    vec![crate::oauth::grants::consent_key(actor, &app.client_id).into()],
                ))
                .await?;
            let projects = match &app.projects {
                crate::oauth::scopes::ProjectScope::All => None,
                crate::oauth::scopes::ProjectScope::Selected(ids) => Some(ids.to_vec()),
            };
            self.tx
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
            return Ok((
                self.next(),
                RevocationActors {
                    operator_role: "member".into(),
                    actor_global_role,
                    target_user,
                },
            ));
        }

        crate::extensions::recheck_call(&self.tx, ws).await?;
        Ok((
            self.next(),
            RevocationActors {
                operator_role,
                actor_global_role,
                target_user,
            },
        ))
    }
}
