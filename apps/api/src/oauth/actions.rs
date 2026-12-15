//! `POST /api/v1/oauth/actions/execute`: one-tap interactive card action execution for Ramflux
//! (`sylvode.delegated_event.v2`).
//!
//! Authenticates an OAuth 2.1 delegated Bearer token (`sva_*`), applies the shared per-grant rate
//! limiter, verifies the short-lived HMAC-SHA256 `action_token` (including `target_kind`, grant,
//! user, workspace, and allowed action binding), enforces single-use `jti` replay protection and
//! `(grant_id, idempotency_key)` deduplication via `oauth_action_receipts`, re-validates the live
//! OAuth grant/token/user/membership inside `locks::begin(..., WsMode::Fence)`, executes state
//! transitions through the native pipelines, and writes an `oauth_operation_logs` audit row.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, post},
};
use futures_util::FutureExt;
use platform::{app::AppState, config::OAuthConfig, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::action_token::{ActionKind, ActionTokenClaims, ActionTokenError, ActionTokenKey};
use super::delegated::{check_grant_rate_limit, log_action_operation, note_use};
use super::error::{OAuthBearerError, OAuthError};
use super::metadata::api_resource_metadata_url;
use super::scopes::{ProjectScope, Scope, ScopeSet};
use super::validate::{
    AudienceRule, ForwardCredential, ValidatedToken, query_carries_access_token, validate_access_token,
};
use crate::drafts::assembly::{AppAssemblyBlueprint, KIND_APP_ASSEMBLY, preflight_assembly};
use crate::error::ApiError;
use crate::extensions::rules::PreparedRules;
use crate::forms::{
    permissions,
    relation_v2::{self, Reader, WriteMode},
    rules::{
        ensure_read_only_untouched,
        external::{RuleCaller, Writer},
    },
    signature_objects,
    validation::write_context,
};
use crate::locks::{self, WsMode};
use crate::middleware::write_credential::WriteCredential;
use crate::plugins::hooks::HookSlots;
use crate::routes::form::{find_form, find_form_with_conn, find_record, find_record_with_lock, render_title};

/// Path of the one-tap action execution endpoint.
pub const EXECUTE_ACTION_PATH: &str = "/api/v1/oauth/actions/execute";

const MAX_IDEMPOTENCY_KEY_LEN: usize = 128;
const MAX_COMMENT_LEN: usize = 2000;

struct ActionsContext {
    resource_metadata: Option<String>,
    action_key: OnceLock<Arc<ActionTokenKey>>,
}

impl ActionsContext {
    fn action_key(&self, secret: &str) -> Option<Arc<ActionTokenKey>> {
        if let Some(key) = self.action_key.get() {
            return Some(Arc::clone(key));
        }
        let derived = Arc::new(ActionTokenKey::derive(secret)?);
        Some(Arc::clone(self.action_key.get_or_init(|| derived)))
    }
}

/// Request body for `POST /api/v1/oauth/actions/execute`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecuteActionRequest {
    pub action_token: String,
    pub action: String,
    #[serde(default)]
    pub payload: Option<Value>,
}

/// Refreshed card summary returned after executing an interactive action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshedCard {
    pub status: String,
    pub title: String,
    pub updated_at: String,
}

#[derive(Debug, FromQueryResult)]
struct ReceiptRow {
    action_kind: String,
    target_id: Uuid,
    outcome_status: i32,
    response_payload: Value,
}

#[derive(Debug, FromQueryResult)]
struct UserAuthRow {
    is_active: bool,
    session_version: i64,
}

#[derive(Debug, FromQueryResult)]
struct RoleRow {
    role: String,
}

#[derive(Debug, FromQueryResult)]
struct RecordFormRow {
    form_id: Uuid,
    project_id: Uuid,
}

#[derive(Debug, FromQueryResult)]
struct UpdatedAtRow {
    updated_at: Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct UpdatedRecordRow {
    title: String,
    updated_at: Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct UpdatedTaskRow {
    status: String,
    updated_at: Timestamp,
}

enum ActionOutcome {
    Executed(RefreshedCard),
    Replayed(Response),
}

fn bearer_token(headers: &HeaderMap) -> Result<&str, OAuthBearerError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(first) = values.next() else {
        return Err(OAuthBearerError::invalid_token("a bearer token is required"));
    };
    if values.next().is_some() {
        return Err(OAuthBearerError::invalid_request(
            "exactly one Authorization header is required",
        ));
    }
    let text = first
        .to_str()
        .map_err(|_| OAuthBearerError::invalid_token("the Authorization header is not a bearer token"))?;
    match text.split_once(' ') {
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && !token.contains(' ') => {
            Ok(token)
        }
        _ => Err(OAuthBearerError::invalid_token(
            "the Authorization header is not a bearer token",
        )),
    }
}

fn parse_idempotency_key(headers: &HeaderMap) -> Result<String, OAuthBearerError> {
    let mut values = headers.get_all("idempotency-key").iter();
    let Some(first) = values.next() else {
        return Err(OAuthBearerError::invalid_request("Idempotency-Key header is required"));
    };
    if values.next().is_some() {
        return Err(OAuthBearerError::invalid_request(
            "exactly one Idempotency-Key header is required",
        ));
    }
    let raw = first
        .to_str()
        .map_err(|_| OAuthBearerError::invalid_request("Idempotency-Key must be valid UTF-8"))?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_IDEMPOTENCY_KEY_LEN
        || trimmed.bytes().any(|b| !(0x21..=0x7e).contains(&b))
    {
        return Err(OAuthBearerError::invalid_request(
            "Idempotency-Key must be 1 to 128 visible ASCII characters",
        ));
    }
    Ok(trimmed.to_owned())
}

fn scope_challenge(scopes: &[Scope]) -> ScopeSet {
    scopes
        .iter()
        .fold(ScopeSet::EMPTY, |set, scope| set.union(ScopeSet::challenge_for(*scope)))
}

async fn find_receipt(
    db: &impl ConnectionTrait,
    grant_id: Uuid,
    idempotency_key: &str,
) -> Result<Option<ReceiptRow>, ApiError> {
    let row = ReceiptRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT action_kind, target_id, outcome_status, response_payload \
         FROM oauth_action_receipts \
         WHERE grant_id = $1 AND idempotency_key = $2",
        vec![grant_id.into(), idempotency_key.to_owned().into()],
    ))
    .one(db)
    .await?;
    Ok(row)
}

async fn jti_already_consumed(db: &impl ConnectionTrait, jti: Uuid) -> Result<bool, ApiError> {
    let exists = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM oauth_action_receipts WHERE action_jti = $1",
            vec![jti.into()],
        ))
        .await?
        .is_some();
    Ok(exists)
}

fn check_existing_receipt(row: ReceiptRow, action_kind: ActionKind, target_id: Uuid) -> Result<Response, ApiError> {
    if row.action_kind != action_kind.as_str() || row.target_id != target_id {
        return Err(ApiError::conflict_coded(
            "idempotency_key_mismatch",
            "idempotency key was already used for a different action or target",
            None,
        ));
    }
    let status = u16::try_from(row.outcome_status)
        .ok()
        .and_then(|code| StatusCode::from_u16(code).ok())
        .unwrap_or(StatusCode::OK);
    Ok((status, Json(row.response_payload)).into_response())
}

fn optional_comment(payload: Option<&Value>) -> Result<Option<String>, ApiError> {
    let Some(comment) = payload
        .and_then(|v| v.get("comment"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    if comment.chars().count() > MAX_COMMENT_LEN {
        return Err(ApiError::bad_request_coded(
            "comment_too_long",
            "comment cannot exceed 2000 characters",
        ));
    }
    Ok(Some(comment.to_owned()))
}

fn extract_transition_key(payload: Option<&Value>) -> Result<&str, ApiError> {
    payload
        .and_then(|v| v.get("transition_key").or_else(|| v.get("transition")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::bad_request_coded(
                "transition_key_required",
                "payload must include a non-empty transition_key",
            )
        })
}

fn project_reachable(projects: &ProjectScope, project_id: Option<Uuid>) -> bool {
    project_id.map_or(matches!(projects, ProjectScope::All), |id| projects.contains(id))
}

/// Re-validates the live user account, session version, workspace membership, active OAuth client,
/// grant, token, scopes, project scope, and workspace delegation toggle inside the `WsMode::Fence`
/// transaction so revocations or demotions concurrent with request entry always fail closed.
async fn recheck_oauth_principal_in_tx(
    tx: &DatabaseTransaction,
    validated: &ValidatedToken,
) -> Result<String, ApiError> {
    let invalid = || ApiError::Unauthorized("invalid access token".to_owned());

    let user = UserAuthRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT is_active, session_version FROM users WHERE id = $1 FOR SHARE",
        vec![validated.user_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(invalid)?;
    if !user.is_active || user.session_version != validated.user_session_version {
        return Err(invalid());
    }

    let member = RoleRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT role FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
        vec![validated.workspace_id.into(), validated.user_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(invalid)?;

    super::token::load_active_client_shared(tx, &validated.client_id)
        .await?
        .ok_or_else(invalid)?;

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 0))",
        vec![super::grants::consent_key(validated.user_id, &validated.client_id).into()],
    ))
    .await?;

    let projects = match &validated.projects {
        ProjectScope::All => None,
        ProjectScope::Selected(ids) => Some(ids.to_vec()),
    };
    let live = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM oauth_tokens t JOIN oauth_grants g ON g.id = t.grant_id
             LEFT JOIN workspace_delegation_settings s ON s.workspace_id = g.workspace_id
             WHERE t.id = $1 AND g.workspace_id = $2 AND g.user_id = $3 AND g.user_session_version = $4
               AND t.kind = 'access' AND t.client_id = g.client_id AND t.resource = $7
               AND t.scopes @> $8 AND t.scopes <@ $8 AND g.scopes @> $8
               AND ((g.project_mode = 'all' AND $9::uuid[] IS NULL) OR (g.project_mode = 'selected' AND $9 IS NOT NULL
                 AND ARRAY(SELECT project_id FROM oauth_grant_projects WHERE grant_id = g.id ORDER BY project_id) = $9))
               AND g.id = $5 AND g.client_id = $6 AND t.revoked_at IS NULL AND t.expires_at > clock_timestamp()
               AND g.status = 'active' AND g.expires_at > clock_timestamp() AND coalesce(s.allow_connected_apps, true)",
            vec![
                validated.token_id.into(),
                validated.workspace_id.into(),
                validated.user_id.into(),
                validated.user_session_version.into(),
                validated.grant_id.into(),
                validated.client_id.as_ref().into(),
                validated.resource.as_str().into(),
                validated.scopes.to_names().into(),
                projects.into(),
            ],
        ))
        .await?
        .is_some();
    if !live {
        return Err(invalid());
    }

    Ok(member.role)
}

#[allow(clippy::too_many_arguments)]
async fn execute_draft_action(
    tx: &DatabaseTransaction,
    validated: &ValidatedToken,
    role: &str,
    idempotency_key: &str,
    claims: &ActionTokenClaims,
    action_kind: ActionKind,
    approve: bool,
    payload: Option<&Value>,
) -> Result<ActionOutcome, ApiError> {
    if !matches!(role, "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let target_id = claims.target_id;
    let draft = locks::lock_draft_in_workspace(tx, validated.workspace_id, target_id)
        .await?
        .ok_or_else(|| ApiError::not_found("draft not found"))?;

    // Post-lock idempotency recheck to handle concurrent identical deliveries cleanly as 200 OK.
    if let Some(existing) = find_receipt(tx, validated.grant_id, idempotency_key).await? {
        return Ok(ActionOutcome::Replayed(check_existing_receipt(
            existing,
            action_kind,
            target_id,
        )?));
    }

    if !project_reachable(&validated.projects, draft.project_id) {
        return Err(ApiError::forbidden("draft is outside this connection's project scope"));
    }
    if draft.is_expired {
        return Err(ApiError::conflict_coded(
            "draft_expired",
            "the approval window of this draft has expired",
            None,
        ));
    }
    if draft.status != "pending" {
        return Err(ApiError::conflict_coded(
            "draft_not_pending",
            "the draft is no longer pending",
            Some(json!({ "status": draft.status })),
        ));
    }

    let presented_digest = payload
        .and_then(|v| v.get("review_digest").or_else(|| v.get("digest")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(claims.review_digest.as_deref());

    if approve {
        // Non-assembly drafts (`form_schema`, `layout`, `site_page`, `package_upload`, `bot_write`)
        // must run their kind-specific apply/replay pipeline in the console rather than flipping
        // `status = 'approved'` without applying their effect.
        if draft.kind != KIND_APP_ASSEMBLY {
            return Err(ApiError::conflict_coded(
                "draft_kind_requires_console_approval",
                "this draft kind must be approved in the console to apply its changes",
                Some(json!({ "kind": draft.kind })),
            ));
        }
        if draft.validation.get("valid").and_then(Value::as_bool) == Some(false) {
            return Err(ApiError::bad_request_coded(
                "draft_invalid",
                "the draft does not validate",
            ));
        }
        let blueprint: AppAssemblyBlueprint = serde_json::from_value(draft.spec.clone()).map_err(|err| {
            ApiError::bad_request_coded("assembly_blueprint_corrupt", format!("invalid stored blueprint: {err}"))
        })?;
        let preflight = preflight_assembly(&blueprint)?;
        if preflight.digest != draft.review_digest {
            return Err(ApiError::conflict_coded(
                "draft_stale",
                "the draft changed since it was reviewed; review the new state",
                Some(json!({ "review_digest": preflight.digest })),
            ));
        }
        let Some(digest) = presented_digest else {
            return Err(ApiError::bad_request_coded(
                "review_digest_required",
                "review_digest is required to approve a draft",
            ));
        };
        if digest != draft.review_digest {
            return Err(ApiError::conflict_coded(
                "draft_stale",
                "the provided review_digest does not match this draft",
                Some(json!({ "review_digest": draft.review_digest })),
            ));
        }
    } else if let Some(digest) = presented_digest
        && digest != draft.review_digest
    {
        return Err(ApiError::conflict_coded(
            "draft_stale",
            "the provided review_digest does not match this draft",
            Some(json!({ "review_digest": draft.review_digest })),
        ));
    }

    let comment = optional_comment(payload)?;
    let next_status = if approve { "approved" } else { "rejected" };
    let updated = if approve {
        let result_patch = json!({
            "approved_via": "oauth_action",
            "grant_id": validated.grant_id,
            "reviewer_id": validated.user_id,
        });
        UpdatedAtRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE artefact_drafts \
             SET status = 'approved', \
                 reviewed_by = $1, \
                 reviewed_at = now(), \
                 review_comment = COALESCE($2, review_comment), \
                 result = COALESCE(result, $3) \
             WHERE id = $4 AND workspace_id = $5 AND status = 'pending' \
               AND (expires_at IS NULL OR expires_at > clock_timestamp()) \
             RETURNING reviewed_at AS updated_at",
            vec![
                validated.user_id.into(),
                comment.into(),
                result_patch.into(),
                target_id.into(),
                validated.workspace_id.into(),
            ],
        ))
        .one(tx)
        .await?
    } else {
        let row = UpdatedAtRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE artefact_drafts \
             SET status = 'rejected', \
                 reviewed_by = $1, \
                 reviewed_at = now(), \
                 review_comment = COALESCE($2, review_comment) \
             WHERE id = $3 AND workspace_id = $4 AND status = 'pending' \
               AND (expires_at IS NULL OR expires_at > clock_timestamp()) \
             RETURNING reviewed_at AS updated_at",
            vec![
                validated.user_id.into(),
                comment.into(),
                target_id.into(),
                validated.workspace_id.into(),
            ],
        ))
        .one(tx)
        .await?;
        if row.is_some() && draft.kind == "package_upload" {
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "DELETE FROM package_upload_blobs WHERE draft_id = $1",
                vec![target_id.into()],
            ))
            .await?;
        }
        row
    }
    .ok_or_else(|| ApiError::conflict_coded("draft_not_pending", "the draft is no longer pending", None))?;

    let title = draft
        .spec
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| draft.target.get("title").and_then(Value::as_str))
        .unwrap_or(&draft.kind)
        .to_owned();

    Ok(ActionOutcome::Executed(RefreshedCard {
        status: next_status.to_owned(),
        title,
        updated_at: updated.updated_at.to_rfc3339(),
    }))
}

#[allow(clippy::too_many_arguments)]
async fn execute_transition_record(
    state: &AppState,
    tx: &DatabaseTransaction,
    validated: &ValidatedToken,
    role: &str,
    idempotency_key: &str,
    target_id: Uuid,
    payload: Option<&Value>,
) -> Result<ActionOutcome, ApiError> {
    if !matches!(role, "owner" | "admin" | "member") {
        return Err(ApiError::forbidden(
            "workspace member access required to transition records",
        ));
    }
    // Delegated OAuth connections never exercise workspace admin/owner privileges on form writes
    // (matching `middleware/bot_auth.rs` and `signature_objects::writer_role`).
    let delegated_role = "member";
    let transition_key = extract_transition_key(payload)?;

    let located = RecordFormRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT form_id, project_id FROM form_records WHERE id = $1 AND workspace_id = $2",
        vec![target_id.into(), validated.workspace_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(|| ApiError::not_found("form record not found"))?;
    if !validated.projects.contains(located.project_id) {
        return Err(ApiError::forbidden(
            "form record is outside this connection's project scope",
        ));
    }

    locks::lock_relation_forms(tx, &[located.form_id]).await?;
    let form = find_form_with_conn(tx, located.form_id).await?;
    if form.workspace_id != validated.workspace_id || !validated.projects.contains(form.project_id) {
        return Err(ApiError::forbidden(
            "form record is outside this connection's project scope",
        ));
    }
    if form.archived_at.is_some() {
        return Err(ApiError::conflict_coded("form_archived", "the form is archived", None));
    }
    PreparedRules::revalidate(tx).await?;

    let patch = relation_v2::transitions::patch(&form.schema, transition_key)?;
    let reader = Reader::console(delegated_role, validated.user_id, false)?;
    let plan = relation_v2::plan_write(
        tx,
        &form,
        &reader,
        relation_v2::Source::Edit(target_id, &patch),
        relation_v2::Family::Prepared(&[]),
        Some(&patch),
    )
    .await?;
    locks::lock_record_rows(tx, &plan.records).await?;

    let record = find_record_with_lock(tx, target_id, "").await?;
    let form_matches = record.form_id == form.id;
    let workspace_matches = record.workspace_id == validated.workspace_id;
    if !form_matches || !workspace_matches || record.archived_at.is_some() {
        return Err(ApiError::not_found("form record not found"));
    }

    // Post-lock idempotency recheck after acquiring the form record row lock.
    if let Some(existing) = find_receipt(tx, validated.grant_id, idempotency_key).await? {
        return Ok(ActionOutcome::Replayed(check_existing_receipt(
            existing,
            ActionKind::TransitionRecord,
            target_id,
        )?));
    }

    signature_objects::authorize_write(
        tx,
        &form,
        validated.user_id,
        delegated_role,
        false,
        "record.update",
        relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    permissions::ensure_field_write_policy_allows_with_conn(tx, form.id, delegated_role, &patch).await?;
    let denied_read_fields = permissions::denied_read_field_keys_with_conn(tx, form.id, delegated_role).await?;
    ensure_read_only_untouched(&form.schema, &patch, Some(&record.values), &denied_read_fields)?;

    let ctx = write_context(
        &form,
        Some(target_id),
        RuleCaller {
            actor_id: Some(validated.user_id),
            role: delegated_role.to_owned(),
            is_bot: false,
        },
        Writer::Update,
        denied_read_fields,
    );

    let (out, changes) = relation_v2::write(
        tx,
        &reader,
        &form,
        &ctx,
        WriteMode::Transition(&record.values, transition_key),
        &patch,
        patch.clone(),
        &BTreeSet::new(),
    )
    .boxed()
    .await?;

    let next_title = if form.title_template.trim().is_empty() {
        record.title.clone()
    } else {
        render_title(&form.title_template, target_id, &out.values)
    };

    relation_v2::persist_values(
        tx,
        &form,
        target_id,
        &out.values,
        &next_title,
        changes.transition_keys.as_ref(),
    )
    .await?;

    let updated = UpdatedRecordRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET updated_at = now() \
         WHERE id = $1 AND workspace_id = $2 \
         RETURNING title, updated_at",
        vec![target_id.into(), validated.workspace_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(|| ApiError::not_found("form record not found"))?;

    changes
        .apply(tx, plan, &form, target_id, Some(validated.user_id))
        .await?
        .finish(tx, state)
        .await?;

    let new_status = patch
        .as_object()
        .and_then(|obj| obj.keys().next())
        .and_then(|field_key| out.values.get(field_key))
        .and_then(Value::as_str)
        .or_else(|| out.values.get("status").and_then(Value::as_str))
        .unwrap_or("transitioned")
        .to_owned();

    Ok(ActionOutcome::Executed(RefreshedCard {
        status: new_status,
        title: updated.title,
        updated_at: updated.updated_at.to_rfc3339(),
    }))
}

async fn execute_submit_task_input(
    tx: &DatabaseTransaction,
    validated: &ValidatedToken,
    role: &str,
    idempotency_key: &str,
    target_id: Uuid,
    payload: Option<&Value>,
) -> Result<ActionOutcome, ApiError> {
    if !matches!(role, "owner" | "admin" | "member") {
        return Err(ApiError::forbidden(
            "workspace member access required to submit task input",
        ));
    }

    let task = locks::lock_ai_task_in_workspace(tx, validated.workspace_id, target_id)
        .await?
        .ok_or_else(|| ApiError::not_found("ai task not found"))?;

    // Post-lock idempotency recheck after acquiring the AI task row lock.
    if let Some(existing) = find_receipt(tx, validated.grant_id, idempotency_key).await? {
        return Ok(ActionOutcome::Replayed(check_existing_receipt(
            existing,
            ActionKind::SubmitTaskInput,
            target_id,
        )?));
    }

    if !validated.projects.contains(task.project_id) {
        return Err(ApiError::forbidden("task is outside this connection's project scope"));
    }

    let mut next_payload = match task.payload {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let sanitized_input = payload.map_or_else(|| json!({}), super::stream::envelope::strip_secret_fields);
    next_payload.insert("submitted_input".to_owned(), sanitized_input);
    next_payload.insert("submitted_by".to_owned(), json!(validated.user_id));

    let updated = UpdatedTaskRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE ai_tasks \
         SET payload = $1, \
             status = CASE WHEN status = 'pending' THEN 'acknowledged' ELSE status END, \
             updated_at = now() \
         WHERE id = $2 \
         RETURNING status, updated_at",
        vec![Value::Object(next_payload).into(), target_id.into()],
    ))
    .one(tx)
    .await?
    .ok_or_else(|| ApiError::not_found("ai task not found"))?;

    Ok(ActionOutcome::Executed(RefreshedCard {
        status: updated.status,
        title: task.task_type,
        updated_at: updated.updated_at.to_rfc3339(),
    }))
}

async fn execute_endpoint(
    State(state): State<AppState>,
    Extension(ctx): Extension<Arc<ActionsContext>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match handle_execute(&state, &ctx, &uri, &headers, &body).await {
        Ok(response) => response,
        Err(error) => *error,
    }
}

async fn handle_execute(
    state: &AppState,
    ctx: &ActionsContext,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Response, Box<Response>> {
    let started = Instant::now();
    let with_metadata = |error: OAuthBearerError| {
        Box::new(match &ctx.resource_metadata {
            Some(url) => error.with_resource_metadata(url.as_str()).into_response(),
            None => error.into_response(),
        })
    };

    if query_carries_access_token(uri.query().unwrap_or("")) {
        return Err(with_metadata(OAuthBearerError::invalid_request(
            "access tokens are accepted only in the Authorization header",
        )));
    }
    let token = bearer_token(headers).map_err(with_metadata)?;

    let validated = validate_access_token(&state.db, token, AudienceRule::Api(ForwardCredential::absent()))
        .await
        .map_err(|failure| Box::new(failure.to_error(ctx.resource_metadata.as_deref()).into_response()))?;

    if let Err(limited) = check_grant_rate_limit(validated.grant_id) {
        return Err(with_metadata(OAuthBearerError::from(limited)));
    }
    note_use(&state.db, validated.token_id, validated.grant_id);

    let idempotency_key = parse_idempotency_key(headers).map_err(with_metadata)?;
    let req: ExecuteActionRequest = serde_json::from_slice(body)
        .map_err(|_| with_metadata(OAuthBearerError::invalid_request("invalid action request body")))?;

    let request_id = Uuid::new_v4();
    let response = execute_authenticated(state, ctx, &validated, &idempotency_key, req).await;
    let status = response.status();
    let (business_code, error_message) = if status.is_success() {
        (0_i32, None)
    } else {
        (i32::from(status.as_u16()), Some("oauth action rejected"))
    };

    if let Err(err) = log_action_operation(
        &state.db,
        validated.grant_id,
        &validated.client_id,
        validated.user_id,
        validated.workspace_id,
        EXECUTE_ACTION_PATH,
        request_id,
        business_code,
        error_message,
        started,
    )
    .await
    {
        tracing::error!(request_id = %request_id, %err, "failed to record oauth action operation log");
        return Err(Box::new(OAuthBearerError::server_error().into_response()));
    }

    Ok(response)
}

async fn execute_authenticated(
    state: &AppState,
    ctx: &ActionsContext,
    validated: &ValidatedToken,
    idempotency_key: &str,
    req: ExecuteActionRequest,
) -> Response {
    let with_metadata = |error: OAuthBearerError| match &ctx.resource_metadata {
        Some(url) => error.with_resource_metadata(url.as_str()).into_response(),
        None => error.into_response(),
    };

    let Some(action_kind) = ActionKind::parse(&req.action) else {
        return with_metadata(OAuthBearerError::invalid_request(
            "action must be one of: approve_draft, reject_draft, transition_record, submit_task_input",
        ));
    };

    let Some(action_key) = ctx.action_key(state.cfg.jwt_secret.expose()) else {
        return OAuthBearerError::server_error().into_response();
    };
    let now_unix = Timestamp::now().unix_timestamp();
    let claims = match action_key.verify(&req.action_token, now_unix) {
        Ok(claims) => claims,
        Err(err) => {
            let msg = match err {
                ActionTokenError::Expired => "the action token has expired",
                ActionTokenError::Malformed | ActionTokenError::InvalidSignature | ActionTokenError::EncodingFailed => {
                    "the action token is invalid"
                }
            };
            return with_metadata(OAuthBearerError::forbidden(msg));
        }
    };

    if claims.grant_id != validated.grant_id
        || claims.user_id != validated.user_id
        || claims.workspace_id != validated.workspace_id
    {
        return with_metadata(OAuthBearerError::forbidden(
            "the action token is not bound to this connection",
        ));
    }

    if !claims
        .allowed_actions
        .iter()
        .any(|allowed| allowed == action_kind.as_str())
    {
        return with_metadata(OAuthBearerError::forbidden(
            "the requested action is not allowed by this action token",
        ));
    }

    if claims.target_kind != action_kind.expected_target_kind() {
        return with_metadata(OAuthBearerError::forbidden(
            "the action token target kind does not match the requested action",
        ));
    }

    let required_scopes = action_kind.required_scopes();
    if !required_scopes.iter().any(|scope| validated.scopes.allows(*scope)) {
        return with_metadata(OAuthBearerError::insufficient_scope(
            "the connection does not include the required scope for this action",
            Some(scope_challenge(required_scopes)),
        ));
    }

    let credential = WriteCredential::Delegated {
        grant: validated.grant_id,
        token: validated.token_id,
    };

    let result = if action_kind == ActionKind::TransitionRecord {
        Box::pin(run_transition_with_hooks(
            state,
            validated,
            idempotency_key,
            &claims,
            req.payload.as_ref(),
            credential,
        ))
        .await
    } else {
        Box::pin(credential.scope(Box::pin(run_transactional_action(
            state,
            validated,
            idempotency_key,
            action_kind,
            &claims,
            req.payload.as_ref(),
        ))))
        .await
    };

    match result {
        Ok(response) => response,
        Err(err) => err.into_response(),
    }
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "HookSlots::reserve must be held across PreparedRules::prepare and the scoped transaction (AUD-L1.1-F1)"
)]
async fn run_transition_with_hooks(
    state: &AppState,
    validated: &ValidatedToken,
    idempotency_key: &str,
    claims: &ActionTokenClaims,
    payload: Option<&Value>,
    credential: WriteCredential,
) -> Result<Response, ApiError> {
    // Reserve plugin hook slots and prepared form rules BEFORE opening the database transaction
    // so lock ordering matches the native form transition path.
    if let Ok(record) = find_record(state, claims.target_id).await
        && record.workspace_id == validated.workspace_id
        && let Ok(form) = find_form(state, record.form_id).await
        && form.workspace_id == validated.workspace_id
    {
        let slots = HookSlots::reserve(state, form.workspace_id, form.project_id).await?;
        let rules = PreparedRules::prepare(state, form.workspace_id, form.project_id, &form.schema).await?;
        return Box::pin(
            rules.scope(slots.scope(credential.scope(Box::pin(run_transactional_action(
                state,
                validated,
                idempotency_key,
                ActionKind::TransitionRecord,
                claims,
                payload,
            ))))),
        )
        .await;
    }

    Box::pin(credential.scope(Box::pin(run_transactional_action(
        state,
        validated,
        idempotency_key,
        ActionKind::TransitionRecord,
        claims,
        payload,
    ))))
    .await
}

async fn run_transactional_action(
    state: &AppState,
    validated: &ValidatedToken,
    idempotency_key: &str,
    action_kind: ActionKind,
    claims: &ActionTokenClaims,
    payload: Option<&Value>,
) -> Result<Response, ApiError> {
    let target_id = claims.target_id;
    let locks = locks::begin(&state.db, validated.workspace_id, WsMode::Fence).await?;
    let tx = locks.tx();

    // Re-validate live OAuth grant, token, client, user session version, and membership inside the
    // fenced transaction to close revocation TOCTOU windows.
    let role = recheck_oauth_principal_in_tx(tx, validated).await?;

    // Fast path: idempotent replay returns the exact stored response without re-executing, or 409
    // if the caller reused an Idempotency-Key for a different action_kind or target_id.
    if let Some(existing) = find_receipt(tx, validated.grant_id, idempotency_key).await? {
        locks.commit().await?;
        return check_existing_receipt(existing, action_kind, target_id);
    }

    // Single-use action token replay guard: reject a fresh Idempotency-Key carrying an already-used jti.
    if jti_already_consumed(tx, claims.jti).await? {
        return Err(ApiError::conflict_coded(
            "action_token_replayed",
            "this action token has already been used",
            None,
        ));
    }

    let outcome = match action_kind {
        ActionKind::ApproveDraft => {
            execute_draft_action(
                tx,
                validated,
                &role,
                idempotency_key,
                claims,
                action_kind,
                true,
                payload,
            )
            .await?
        }
        ActionKind::RejectDraft => {
            execute_draft_action(
                tx,
                validated,
                &role,
                idempotency_key,
                claims,
                action_kind,
                false,
                payload,
            )
            .await?
        }
        ActionKind::TransitionRecord => {
            execute_transition_record(state, tx, validated, &role, idempotency_key, target_id, payload).await?
        }
        ActionKind::SubmitTaskInput => {
            execute_submit_task_input(tx, validated, &role, idempotency_key, target_id, payload).await?
        }
    };

    let refreshed_card = match outcome {
        ActionOutcome::Replayed(response) => {
            locks.commit().await?;
            return Ok(response);
        }
        ActionOutcome::Executed(card) => card,
    };

    let response_payload = json!({
        "ok": true,
        "action": action_kind.as_str(),
        "target_id": target_id,
        "refreshed_card": refreshed_card,
    });

    let inserted = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO oauth_action_receipts \
             (id, workspace_id, grant_id, user_id, idempotency_key, action_jti, action_kind, target_id, outcome_status, response_payload) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 200, $9) \
             ON CONFLICT DO NOTHING",
            vec![
                Uuid::new_v4().into(),
                validated.workspace_id.into(),
                validated.grant_id.into(),
                validated.user_id.into(),
                idempotency_key.to_owned().into(),
                claims.jti.into(),
                action_kind.as_str().to_owned().into(),
                target_id.into(),
                response_payload.clone().into(),
            ],
        ))
        .await?;

    if inserted.rows_affected() == 0 {
        // Concurrent request with identical (grant_id, idempotency_key) or action_jti won:
        // roll back our duplicate state transition and either replay or reject as replayed.
        drop(locks);
        if let Some(existing) = find_receipt(&state.db, validated.grant_id, idempotency_key).await? {
            return check_existing_receipt(existing, action_kind, target_id);
        }
        if jti_already_consumed(&state.db, claims.jti).await? {
            return Err(ApiError::conflict_coded(
                "action_token_replayed",
                "this action token has already been used",
                None,
            ));
        }
        return Err(ApiError::conflict_coded(
            "idempotency_conflict",
            "conflicting concurrent action execution",
            None,
        ));
    }

    locks.commit().await?;
    Ok((StatusCode::OK, Json(response_payload)).into_response())
}

async fn not_found() -> Response {
    OAuthError::not_found().into_response()
}

/// The one-tap action execution route. Without `[oauth] issuer` the path answers 404.
pub fn routes(config: Option<&Arc<OAuthConfig>>) -> Router<AppState> {
    config.map_or_else(
        || Router::new().route(EXECUTE_ACTION_PATH, any(not_found)),
        |config| {
            let context = Arc::new(ActionsContext {
                resource_metadata: api_resource_metadata_url(config),
                action_key: OnceLock::new(),
            });
            Router::new()
                .route(EXECUTE_ACTION_PATH, post(execute_endpoint))
                .layer(Extension(context))
        },
    )
}
