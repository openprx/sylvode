//! GDPR Compliance: structured personal data export (with explicit secret-field stripping) and
//! atomic cryptographic erasure / PII anonymization with immutable receipt and secret-clear audit.
#![allow(clippy::items_after_statements)]

use std::collections::HashSet;

use axum::{
    Extension, Json,
    extract::{Path, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    forms::secrets::{
        audit::{self as secret_audit, AuditActor, AuditEvent, AuditRecord, DetailValue},
        store::ActorKind,
    },
    locks::{self, WriterScope, WsMode},
    middleware::bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
    oauth::grants::{Actor, RevokeReason, revoke_all_user_grants, revoke_user_workspace_grants},
    response::ApiResponse,
};

/// Redaction sentinel written in place of any `secret` form field in GDPR export bundles.
pub const REDACTED_SECRET_SENTINEL: &str = "[REDACTED_SECRET]";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GdprSubjectRequest {
    pub subject_user_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct GdprRequestResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub subject_user_id: Uuid,
    pub requested_by: Uuid,
    pub request_kind: String,
    pub status: String,
    pub export_payload: Option<Value>,
    pub summary: Value,
    pub created_at: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, FromQueryResult)]
struct GdprRequestRow {
    id: Uuid,
    workspace_id: Uuid,
    subject_user_id: Uuid,
    requested_by: Uuid,
    request_kind: String,
    status: String,
    export_payload: Option<Value>,
    summary: Value,
    created_at: Timestamp,
    completed_at: Option<Timestamp>,
}

impl GdprRequestRow {
    fn into_response(self) -> GdprRequestResponse {
        GdprRequestResponse {
            id: self.id,
            workspace_id: self.workspace_id,
            subject_user_id: self.subject_user_id,
            requested_by: self.requested_by,
            request_kind: self.request_kind,
            status: self.status,
            export_payload: self.export_payload,
            summary: self.summary,
            created_at: self.created_at.to_rfc3339(),
            completed_at: self.completed_at.map(Timestamp::to_rfc3339),
        }
    }
}

/// Extracts all field keys/IDs declared as `type == "secret"` in a `project_forms.schema` JSON.
#[must_use]
pub fn extract_secret_field_keys(schema: &Value) -> HashSet<String> {
    let mut keys = HashSet::new();
    let Some(fields) = schema.get("fields").and_then(Value::as_array) else {
        return keys;
    };
    for field in fields {
        if field.get("type").and_then(Value::as_str) == Some("secret") {
            if let Some(key) = field.get("key").and_then(Value::as_str) {
                keys.insert(key.to_string());
            }
            if let Some(id) = field.get("id").and_then(Value::as_str) {
                keys.insert(id.to_string());
            }
        }
    }
    keys
}

/// Strips/masks all secret fields from a form record's `values` JSON object so secret ciphertexts
/// or plaintext markers can never leak into a GDPR export bundle.
#[must_use]
pub fn strip_secret_fields_from_values<S: std::hash::BuildHasher>(
    values: &Value,
    secret_keys: &HashSet<String, S>,
) -> (Value, Vec<String>) {
    let Some(obj) = values.as_object() else {
        return (values.clone(), Vec::new());
    };
    let mut sanitized = Map::with_capacity(obj.len());
    let mut redacted = Vec::new();
    for (k, v) in obj {
        if secret_keys.contains(k) {
            sanitized.insert(k.clone(), Value::String(REDACTED_SECRET_SENTINEL.to_string()));
            redacted.push(k.clone());
        } else {
            sanitized.insert(k.clone(), v.clone());
        }
    }
    redacted.sort();
    (Value::Object(sanitized), redacted)
}

/// Resolves a `field_key` from a form schema for a given `field_id` (falling back to `field_id`).
fn resolve_field_key_from_schema(schema: &Value, field_id: &str) -> String {
    schema
        .get("fields")
        .and_then(Value::as_array)
        .and_then(|fields| {
            fields.iter().find_map(|field| {
                let id_match = field.get("id").and_then(Value::as_str) == Some(field_id);
                let key_match = field.get("key").and_then(Value::as_str) == Some(field_id);
                if id_match || key_match {
                    field.get("key").and_then(Value::as_str).map(ToOwned::to_owned)
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| field_id.to_string())
}

async fn subject_belongs_to_workspace(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    subject_user_id: Uuid,
) -> Result<bool, ApiError> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_members WHERE workspace_id = $1 AND user_id = $2 \
             UNION ALL \
             SELECT 1 FROM sso_identities WHERE workspace_id = $1 AND user_id = $2 \
             LIMIT 1",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?;
    Ok(row.is_some())
}

// ---------------------------------------------------------------------------
// HTTP Handlers
// ---------------------------------------------------------------------------

/// `GET /api/v1/workspaces/{workspace_id}/gdpr/requests`
pub async fn list_gdpr_requests(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let (actor_id, role, _) = require_workspace_access_from_auth(&state, &claims, bot.as_ref(), workspace_id).await?;
    let is_admin = matches!(role.as_str(), "owner" | "admin");

    let rows = if is_admin {
        GdprRequestRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id, workspace_id, subject_user_id, requested_by, request_kind, status, \
                    export_payload, summary, created_at, completed_at \
             FROM gdpr_requests \
             WHERE workspace_id = $1 \
             ORDER BY created_at DESC \
             LIMIT 100",
            vec![workspace_id.into()],
        ))
        .all(&state.db)
        .await?
    } else {
        GdprRequestRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id, workspace_id, subject_user_id, requested_by, request_kind, status, \
                    export_payload, summary, created_at, completed_at \
             FROM gdpr_requests \
             WHERE workspace_id = $1 AND subject_user_id = $2 \
             ORDER BY created_at DESC \
             LIMIT 100",
            vec![workspace_id.into(), actor_id.into()],
        ))
        .all(&state.db)
        .await?
    };

    let items: Vec<GdprRequestResponse> = rows.into_iter().map(GdprRequestRow::into_response).collect();
    Ok(ApiResponse::success(json!({ "items": items })))
}

/// `POST /api/v1/workspaces/{workspace_id}/gdpr/export`
pub async fn request_gdpr_export(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    req: Option<Json<GdprSubjectRequest>>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let (actor_id, role, is_bot) =
        require_workspace_access_from_auth(&state, &claims, bot.as_ref(), workspace_id).await?;

    let subject_user_id = req.subject_user_id.unwrap_or(actor_id);
    if subject_user_id != actor_id {
        if let Some(bot_ctx) = bot.as_ref() {
            ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
        }
        if !matches!(role.as_str(), "owner" | "admin") || (is_bot && bot.is_none()) {
            return Err(ApiError::forbidden(
                "workspace administrator access required to export another member's data",
            ));
        }
        if !subject_belongs_to_workspace(&state.db, workspace_id, subject_user_id).await? {
            return Err(ApiError::not_found("target user not found in workspace"));
        }
    } else if is_bot {
        return Err(ApiError::forbidden(
            "bots must specify a workspace member subject_user_id with admin permission",
        ));
    }

    // 1. User profile (NEVER selects password_hash)
    #[derive(FromQueryResult)]
    struct ProfileRow {
        id: Uuid,
        email: String,
        name: String,
        role: String,
        avatar_url: Option<String>,
        timezone: String,
        is_active: bool,
        created_at: Timestamp,
        updated_at: Timestamp,
    }
    let profile = ProfileRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, email, name, role, avatar_url, timezone, is_active, created_at, updated_at \
         FROM users WHERE id = $1",
        vec![subject_user_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("user not found"))?;

    // 2. Workspace membership
    #[derive(FromQueryResult)]
    struct MembershipRow {
        workspace_id: Uuid,
        role: String,
        created_at: Timestamp,
    }
    let membership = MembershipRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT workspace_id, role, created_at \
         FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
        vec![workspace_id.into(), subject_user_id.into()],
    ))
    .one(&state.db)
    .await?;

    // 3. Work items created in this workspace
    #[derive(FromQueryResult)]
    struct WorkItemRow {
        id: Uuid,
        project_id: Uuid,
        title: String,
        state: String,
        priority: String,
        created_at: Timestamp,
        updated_at: Timestamp,
    }
    let work_items = WorkItemRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT wi.id, wi.project_id, wi.title, wi.state, wi.priority, wi.created_at, wi.updated_at \
         FROM work_items wi \
         JOIN projects p ON p.id = wi.project_id \
         WHERE p.workspace_id = $1 AND wi.created_by = $2 \
         ORDER BY wi.created_at DESC",
        vec![workspace_id.into(), subject_user_id.into()],
    ))
    .all(&state.db)
    .await?;

    // 4. Comments authored in this workspace
    #[derive(FromQueryResult)]
    struct CommentRow {
        id: Uuid,
        work_item_id: Uuid,
        body: String,
        created_at: Timestamp,
        updated_at: Timestamp,
    }
    let comments = CommentRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT c.id, c.work_item_id, c.body, c.created_at, c.updated_at \
         FROM comments c \
         JOIN work_items wi ON wi.id = c.work_item_id \
         JOIN projects p ON p.id = wi.project_id \
         WHERE p.workspace_id = $1 AND c.author_id = $2 \
         ORDER BY c.created_at DESC",
        vec![workspace_id.into(), subject_user_id.into()],
    ))
    .all(&state.db)
    .await?;

    // 5. Notifications strictly scoped to this workspace
    #[derive(FromQueryResult)]
    struct NotificationRow {
        id: Uuid,
        kind: Option<String>,
        title: Option<String>,
        content: Option<String>,
        is_read: Option<bool>,
        created_at: Timestamp,
        read_at: Option<Timestamp>,
    }
    let notifications = NotificationRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT n.id, COALESCE(n.type, n.kind) AS kind, n.title, n.content, n.is_read, n.created_at, n.read_at \
         FROM notifications n \
         WHERE n.user_id = $1 AND n.workspace_id = $2 \
         ORDER BY n.created_at DESC",
        vec![subject_user_id.into(), workspace_id.into()],
    ))
    .all(&state.db)
    .await?;

    // 6. Form records owned by subject in this workspace — EXPLICITLY stripping/masking secret fields!
    #[derive(FromQueryResult)]
    struct FormRecordExportRow {
        id: Uuid,
        project_id: Uuid,
        form_id: Uuid,
        title: String,
        values: Value,
        schema: Value,
        created_at: Timestamp,
        updated_at: Timestamp,
    }
    let form_records = FormRecordExportRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT r.id, r.project_id, r.form_id, r.title, r.values, f.schema, r.created_at, r.updated_at \
         FROM form_records r \
         JOIN project_forms f ON f.id = r.form_id \
         WHERE r.workspace_id = $1 AND r.created_by = $2 \
         ORDER BY r.created_at DESC",
        vec![workspace_id.into(), subject_user_id.into()],
    ))
    .all(&state.db)
    .await?;

    // Also look up any stored form_record_secrets field_ids (metadata ONLY — never ciphertext!)
    #[derive(FromQueryResult)]
    struct SecretFieldIdRow {
        record_id: Uuid,
        field_id: String,
    }
    let secret_rows = SecretFieldIdRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT s.record_id, s.field_id \
         FROM form_record_secrets s \
         JOIN form_records r ON r.id = s.record_id \
         WHERE r.workspace_id = $1 AND r.created_by = $2",
        vec![workspace_id.into(), subject_user_id.into()],
    ))
    .all(&state.db)
    .await?;

    let mut secret_ids_by_record: std::collections::HashMap<Uuid, HashSet<String>> = std::collections::HashMap::new();
    for sr in secret_rows {
        secret_ids_by_record
            .entry(sr.record_id)
            .or_default()
            .insert(sr.field_id);
    }

    let mut secrets_redacted_count = 0usize;
    let exported_records: Vec<Value> = form_records
        .into_iter()
        .map(|rec| {
            let mut secret_keys = extract_secret_field_keys(&rec.schema);
            if let Some(extra) = secret_ids_by_record.get(&rec.id) {
                for fid in extra {
                    secret_keys.insert(fid.clone());
                    secret_keys.insert(resolve_field_key_from_schema(&rec.schema, fid));
                }
            }
            let (sanitized_values, redacted_fields) = strip_secret_fields_from_values(&rec.values, &secret_keys);
            secrets_redacted_count += redacted_fields.len();
            json!({
                "id": rec.id,
                "project_id": rec.project_id,
                "form_id": rec.form_id,
                "title": rec.title,
                "values": sanitized_values,
                "redacted_secret_fields": redacted_fields,
                "created_at": rec.created_at.to_rfc3339(),
                "updated_at": rec.updated_at.to_rfc3339(),
            })
        })
        .collect();

    // 7. SSO identities linked in this workspace
    #[derive(FromQueryResult)]
    struct SsoIdentityExportRow {
        id: Uuid,
        provider_id: Uuid,
        external_subject: String,
        email: String,
        last_login_at: Timestamp,
    }
    let sso_identities = SsoIdentityExportRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, provider_id, external_subject, email, last_login_at \
         FROM sso_identities \
         WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY last_login_at DESC",
        vec![workspace_id.into(), subject_user_id.into()],
    ))
    .all(&state.db)
    .await?;

    let export_payload = json!({
        "exported_at": Timestamp::now().to_rfc3339(),
        "workspace_id": workspace_id,
        "profile": {
            "id": profile.id,
            "email": profile.email,
            "name": profile.name,
            "role": profile.role,
            "avatar_url": profile.avatar_url,
            "timezone": profile.timezone,
            "is_active": profile.is_active,
            "created_at": profile.created_at.to_rfc3339(),
            "updated_at": profile.updated_at.to_rfc3339(),
        },
        "workspace_membership": membership.map(|m| json!({
            "workspace_id": m.workspace_id,
            "role": m.role,
            "created_at": m.created_at.to_rfc3339(),
        })),
        "work_items_created": work_items.iter().map(|wi| json!({
            "id": wi.id,
            "project_id": wi.project_id,
            "title": wi.title,
            "state": wi.state,
            "priority": wi.priority,
            "created_at": wi.created_at.to_rfc3339(),
            "updated_at": wi.updated_at.to_rfc3339(),
        })).collect::<Vec<_>>(),
        "comments_authored": comments.iter().map(|c| json!({
            "id": c.id,
            "work_item_id": c.work_item_id,
            "body": c.body,
            "created_at": c.created_at.to_rfc3339(),
            "updated_at": c.updated_at.to_rfc3339(),
        })).collect::<Vec<_>>(),
        "notifications": notifications.iter().map(|n| json!({
            "id": n.id,
            "type": n.kind,
            "title": n.title,
            "content": n.content,
            "is_read": n.is_read,
            "created_at": n.created_at.to_rfc3339(),
            "read_at": n.read_at.map(Timestamp::to_rfc3339),
        })).collect::<Vec<_>>(),
        "form_records_owned": exported_records,
        "sso_identities": sso_identities.iter().map(|s| json!({
            "id": s.id,
            "provider_id": s.provider_id,
            "external_subject": s.external_subject,
            "email": s.email,
            "last_login_at": s.last_login_at.to_rfc3339(),
        })).collect::<Vec<_>>(),
    });

    let summary = json!({
        "work_items_count": work_items.len(),
        "comments_count": comments.len(),
        "notifications_count": notifications.len(),
        "form_records_count": export_payload
            .get("form_records_owned")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        "sso_identities_count": sso_identities.len(),
        "secret_fields_redacted": secrets_redacted_count,
    });

    let row = GdprRequestRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO gdpr_requests \
             (workspace_id, subject_user_id, requested_by, request_kind, status, export_payload, summary, completed_at) \
         VALUES ($1, $2, $3, 'export', 'completed', $4, $5, now()) \
         RETURNING id, workspace_id, subject_user_id, requested_by, request_kind, status, \
                   export_payload, summary, created_at, completed_at",
        vec![
            workspace_id.into(),
            subject_user_id.into(),
            actor_id.into(),
            export_payload.into(),
            summary.into(),
        ],
    ))
    .one(&state.db)
    .await?
    .ok_or(ApiError::Internal)?;

    Ok(ApiResponse::success(row.into_response()))
}

/// `POST /api/v1/workspaces/{workspace_id}/gdpr/erasure`
///
/// Atomically anonymizes user PII, revokes all active `console_sessions`, bumps
/// `users.session_version`, revokes OAuth grants, removes SSO links & workspace membership, clears
/// user-owned `form_record_secrets` (appending `'cleared'` to `form_secret_audit`), redacts
/// authored record provenance metadata, and records an immutable `gdpr_requests` receipt.
pub async fn request_gdpr_erasure(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    req: Option<Json<GdprSubjectRequest>>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    let subject_user_id = req.subject_user_id.unwrap_or(actor_id);
    let is_self_erasure = subject_user_id == actor_id;

    if is_self_erasure && bot.is_some() {
        return Err(ApiError::forbidden(
            "bots must specify a workspace member subject_user_id with admin permission",
        ));
    }
    if !is_self_erasure && let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    // Acquire W -> A (users in ascending UUID order, directly FOR UPDATE on self-erasure)
    // strictly BEFORE S (`advance_epoch`).
    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let scope = if is_self_erasure {
        WriterScope::Workspace
    } else {
        WriterScope::WorkspaceAdminSeat
    };
    let (locks, actors) = locks
        .writer_and_target_for_revocation(&claims, bot.as_ref(), scope, subject_user_id)
        .await?;
    if !is_self_erasure && !matches!(actors.operator_role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden(
            "workspace administrator access required to erase another member",
        ));
    }

    let is_instance_admin = actors.actor_global_role == "admin" && bot.is_none();
    let target_user = actors
        .target_user
        .ok_or_else(|| ApiError::not_found("target user not found"))?;
    if target_user.entity_type != "human" {
        return Err(ApiError::forbidden("cannot GDPR-erase a bot account"));
    }
    if !is_self_erasure && target_user.role == "admin" && !is_instance_admin {
        return Err(ApiError::forbidden(
            "workspace administrators cannot GDPR-erase a global instance administrator",
        ));
    }

    let tx = locks.tx();

    // Cross-tenant & owner safety check.
    let target_member_role = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?
        .and_then(|row| row.try_get::<String>("", "role").ok());

    let has_sso_link = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM sso_identities WHERE workspace_id = $1 AND user_id = $2 LIMIT 1",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?
        .is_some();

    if target_member_role.is_none() && !has_sso_link {
        return Err(ApiError::not_found("target user not found in workspace"));
    }
    if !is_self_erasure && target_member_role.as_deref() == Some("owner") {
        return Err(ApiError::forbidden("cannot erase workspace owner"));
    }

    if is_self_erasure {
        let sole_owner_elsewhere = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 \
                 FROM workspace_members wm \
                 WHERE wm.user_id = $1 \
                   AND wm.workspace_id <> $2 \
                   AND wm.role = 'owner' \
                   AND NOT EXISTS ( \
                       SELECT 1 FROM workspace_members wm2 \
                       WHERE wm2.workspace_id = wm.workspace_id \
                         AND wm2.user_id <> $1 \
                         AND wm2.role = 'owner' \
                   ) \
                 LIMIT 1",
                vec![subject_user_id.into(), workspace_id.into()],
            ))
            .await?
            .is_some();
        if sole_owner_elsewhere {
            return Err(ApiError::Conflict(
                "cannot self-erase while sole owner of another workspace; transfer ownership first".to_string(),
            ));
        }
    }

    // Level S: advance Flow authorization epoch AFTER all level-A user locks are acquired.
    let advanced_epoch = locks::advance_epoch(&locks.fence()?).await?;

    let has_other_workspaces = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_members WHERE user_id = $1 AND workspace_id <> $2 \
             UNION ALL \
             SELECT 1 FROM sso_identities WHERE user_id = $1 AND workspace_id <> $2 \
             LIMIT 1",
            vec![subject_user_id.into(), workspace_id.into()],
        ))
        .await?
        .is_some();

    // Global account anonymization & global session revocation are ONLY allowed for verified
    // self-erasure, global instance admin callers, or single-workspace non-admin accounts.
    let erase_globally = if is_self_erasure {
        true
    } else {
        target_user.role != "admin" && (!has_other_workspaces || is_instance_admin)
    };

    // 1. Workspace-scoped OAuth grants, SSO identities, membership, private views, site access.
    let mut revoked_grants_count = revoke_user_workspace_grants(
        tx,
        subject_user_id,
        workspace_id,
        RevokeReason::AccountDisabled,
        Actor::User(actor_id),
    )
    .await?
    .len();

    let mut sso_identities_removed = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM sso_identities WHERE workspace_id = $1 AND user_id = $2",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?
        .rows_affected();

    let membership_removed = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?
        .rows_affected()
        > 0;

    crate::routes::form::archive_departed_member_private_views(tx, workspace_id, subject_user_id).await?;
    crate::site::remove_member_site_access(tx, workspace_id, subject_user_id).await?;

    // 2. Delete user-owned form_record_secrets in this workspace and append `'cleared'` audit entries!
    #[derive(FromQueryResult)]
    struct OwnedSecretRow {
        record_id: Uuid,
        field_id: String,
        project_id: Uuid,
        form_id: Uuid,
        schema: Value,
    }
    let owned_secrets = OwnedSecretRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT s.record_id, s.field_id, r.project_id, r.form_id, f.schema \
         FROM form_record_secrets s \
         JOIN form_records r ON r.id = s.record_id \
         JOIN project_forms f ON f.id = r.form_id \
         WHERE r.workspace_id = $1 AND r.created_by = $2",
        vec![workspace_id.into(), subject_user_id.into()],
    ))
    .all(tx)
    .await?;

    let secrets_cleared = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM form_record_secrets s \
             USING form_records r \
             WHERE s.record_id = r.id AND r.workspace_id = $1 AND r.created_by = $2",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?
        .rows_affected();

    let audit_actor = if bot.is_some() {
        AuditActor::Principal {
            kind: ActorKind::Bot,
            id: actor_id,
        }
    } else {
        AuditActor::Principal {
            kind: ActorKind::User,
            id: actor_id,
        }
    };

    for secret in &owned_secrets {
        let field_key = resolve_field_key_from_schema(&secret.schema, &secret.field_id);
        let audit_record = AuditRecord::new(
            AuditEvent::Cleared,
            audit_actor,
            (workspace_id, secret.project_id, secret.form_id),
            &secret.field_id,
            &field_key,
        )
        .with_record(secret.record_id)
        .with_detail("reason", DetailValue::Code("gdpr_erasure"));
        secret_audit::write(tx, &audit_record).await?;
    }

    // 3. Redact authored PII provenance metadata on form_records, delete workspace notifications,
    //    and scrub prior GDPR export_payload bundles containing plaintext PII.
    let records_redacted = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_records SET source = '{}'::jsonb, updated_at = now() \
             WHERE workspace_id = $1 AND created_by = $2",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?
        .rows_affected();

    let mut notifications_deleted = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM notifications WHERE user_id = $1 AND workspace_id = $2",
            vec![subject_user_id.into(), workspace_id.into()],
        ))
        .await?
        .rows_affected();

    let mut export_payloads_cleared = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE gdpr_requests SET export_payload = NULL \
             WHERE workspace_id = $1 AND subject_user_id = $2 AND export_payload IS NOT NULL",
            vec![workspace_id.into(), subject_user_id.into()],
        ))
        .await?
        .rows_affected();

    // 4. Global account erasure ONLY when authorized (self-erasure, instance admin, or single-workspace user).
    let (sessions_revoked, new_session_version) = if erase_globally {
        let revoked = tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE console_sessions SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
                vec![subject_user_id.into()],
            ))
            .await?
            .rows_affected();

        let anonymized_email = format!("erased-{subject_user_id}@erased.invalid");
        let version = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE users \
                 SET name = 'Erased User', \
                     email = $2, \
                     avatar_url = NULL, \
                     password_hash = '', \
                     is_active = false, \
                     session_version = session_version + 1, \
                     updated_at = now() \
                 WHERE id = $1 \
                 RETURNING session_version",
                vec![subject_user_id.into(), anonymized_email.into()],
            ))
            .await?
            .ok_or(ApiError::Internal)?
            .try_get::<i64>("", "session_version")
            .map_err(|_| ApiError::Internal)?;

        let remaining_grants = revoke_all_user_grants(
            tx,
            subject_user_id,
            RevokeReason::AccountDisabled,
            Actor::User(actor_id),
        )
        .await?;
        revoked_grants_count += remaining_grants.len();

        sso_identities_removed += tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "DELETE FROM sso_identities WHERE user_id = $1",
                vec![subject_user_id.into()],
            ))
            .await?
            .rows_affected();

        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM workspace_members WHERE user_id = $1",
            vec![subject_user_id.into()],
        ))
        .await?;

        notifications_deleted += tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "DELETE FROM notifications WHERE user_id = $1",
                vec![subject_user_id.into()],
            ))
            .await?
            .rows_affected();

        export_payloads_cleared += tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE gdpr_requests SET export_payload = NULL \
                 WHERE subject_user_id = $1 AND export_payload IS NOT NULL",
                vec![subject_user_id.into()],
            ))
            .await?
            .rows_affected();

        (revoked, version)
    } else {
        (0, target_user.session_version)
    };

    // 5. Write immutable GDPR erasure receipt.
    let summary = json!({
        "erasure_scope": if erase_globally { "global" } else { "workspace" },
        "sessions_revoked": sessions_revoked,
        "oauth_grants_revoked": revoked_grants_count,
        "sso_identities_removed": sso_identities_removed,
        "secrets_cleared": secrets_cleared,
        "records_metadata_redacted": records_redacted,
        "notifications_deleted": notifications_deleted,
        "export_payloads_cleared": export_payloads_cleared,
        "membership_removed": membership_removed,
        "user_anonymized": erase_globally,
        "session_version": new_session_version,
    });

    let receipt = GdprRequestRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO gdpr_requests \
             (workspace_id, subject_user_id, requested_by, request_kind, status, summary, completed_at) \
         VALUES ($1, $2, $3, 'erasure', 'completed', $4, now()) \
         RETURNING id, workspace_id, subject_user_id, requested_by, request_kind, status, \
                   export_payload, summary, created_at, completed_at",
        vec![
            workspace_id.into(),
            subject_user_id.into(),
            actor_id.into(),
            summary.into(),
        ],
    ))
    .one(tx)
    .await?
    .ok_or(ApiError::Internal)?;

    locks.commit().await?;

    if let Some(committed_epoch) = advanced_epoch {
        crate::flow::collab::permission_cache::invalidate_workspace_after_commit(&state, workspace_id);
        let _ =
            crate::flow::collab::revocation::revalidate_workspace_after_commit(&state, workspace_id, committed_epoch)
                .await;
    }

    Ok(ApiResponse::success(receipt.into_response()))
}

/// Clears `gdpr_requests.export_payload` on completed exports older than 7 days so plaintext PII
/// bundles are not retained indefinitely (called periodically by `worker`).
pub async fn prune_expired_gdpr_exports(db: &impl ConnectionTrait) -> Result<u64, sea_orm::DbErr> {
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        "UPDATE gdpr_requests \
         SET export_payload = NULL \
         WHERE request_kind = 'export' \
           AND export_payload IS NOT NULL \
           AND completed_at < now() - interval '7 days'",
    ))
    .await
    .map(|done| done.rows_affected())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn strips_secret_fields_from_exported_form_values() {
        let schema = json!({
            "version": 2,
            "fields": [
                { "id": "f_name", "key": "full_name", "type": "text" },
                { "id": "f_token", "key": "api_secret", "type": "secret" },
                { "id": "f_pin", "key": "tax_pin", "type": "secret" }
            ]
        });
        let secret_keys = extract_secret_field_keys(&schema);
        assert!(secret_keys.contains("api_secret"));
        assert!(secret_keys.contains("f_token"));
        assert!(secret_keys.contains("tax_pin"));
        assert!(!secret_keys.contains("full_name"));

        let values = json!({
            "full_name": "Jane Doe",
            "api_secret": "sk_live_should_never_leak",
            "tax_pin": "999-00-1234"
        });
        let (sanitized, redacted) = strip_secret_fields_from_values(&values, &secret_keys);
        assert_eq!(sanitized["full_name"], "Jane Doe");
        assert_eq!(sanitized["api_secret"], REDACTED_SECRET_SENTINEL);
        assert_eq!(sanitized["tax_pin"], REDACTED_SECRET_SENTINEL);
        assert_eq!(redacted, vec!["api_secret".to_string(), "tax_pin".to_string()]);
    }
}
