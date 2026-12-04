//! Ordered database lock helpers for Stage 4 global enterprise features (SSO provider updates,
//! single-use SSO auth state consumption, instant deprovision, and GDPR erasure).

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement};
use serde_json::Value;
use uuid::Uuid;

use crate::error::ApiError;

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
    pub pkce_verifier_hash: String,
    pub nonce: String,
    pub redirect_to: Option<String>,
    pub expires_at: Timestamp,
}

/// A locked `users` row for deprovision or GDPR erasure.
#[derive(Debug, Clone, FromQueryResult)]
pub struct LockedUserRow {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub is_active: bool,
    pub session_version: i64,
    pub entity_type: String,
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
        "SELECT state, workspace_id, provider_id, pkce_verifier_hash, nonce, redirect_to, expires_at \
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

/// Locks a target `users` row `FOR UPDATE` inside a workspace-fenced transaction before revoking
/// sessions, bumping `session_version`, or anonymizing PII.
pub async fn lock_user_for_revocation(
    tx: &DatabaseTransaction,
    user_id: Uuid,
) -> Result<Option<LockedUserRow>, ApiError> {
    let row = LockedUserRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, email, name, is_active, session_version, entity_type \
         FROM users \
         WHERE id = $1 \
         FOR UPDATE",
        vec![user_id.into()],
    ))
    .one(tx)
    .await?;
    Ok(row)
}
