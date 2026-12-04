//! `POST /api/v1/oauth/actions/execute`: one-tap interactive card action execution for Ramflux
//! (`sylvode.delegated_event.v2`).
//!
//! Authenticates an OAuth 2.1 delegated Bearer token (`sva_*`), verifies the short-lived
//! HMAC-SHA256 `action_token`, enforces grant/user/workspace binding and active scope checks,
//! deduplicates via `oauth_action_receipts` (`UNIQUE (grant_id, idempotency_key)`), and executes
//! the state transition atomically inside a `locks::begin(..., WsMode::Fence)` transaction.

use std::sync::{Arc, OnceLock};

use axum::{
    Extension, Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, post},
};
use platform::{app::AppState, config::OAuthConfig, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::action_token::{ActionKind, ActionTokenError, ActionTokenKey};
use super::error::{OAuthBearerError, OAuthError};
use super::metadata::api_resource_metadata_url;
use super::scopes::{ProjectScope, Scope, ScopeSet};
use super::validate::{
    AudienceRule, ForwardCredential, ValidatedToken, query_carries_access_token, validate_access_token,
};
use crate::error::ApiError;
use crate::locks::{self, WsMode};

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
    outcome_status: i32,
    response_payload: Value,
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
        "SELECT outcome_status, response_payload \
         FROM oauth_action_receipts \
         WHERE grant_id = $1 AND idempotency_key = $2",
        vec![grant_id.into(), idempotency_key.to_owned().into()],
    ))
    .one(db)
    .await?;
    Ok(row)
}

fn receipt_response(row: ReceiptRow) -> Response {
    let status = u16::try_from(row.outcome_status)
        .ok()
        .and_then(|code| StatusCode::from_u16(code).ok())
        .unwrap_or(StatusCode::OK);
    (status, Json(row.response_payload)).into_response()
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

fn project_reachable(projects: &ProjectScope, project_id: Option<Uuid>) -> bool {
    project_id.map_or(matches!(projects, ProjectScope::All), |id| projects.contains(id))
}

async fn execute_draft_action(
    tx: &DatabaseTransaction,
    validated: &ValidatedToken,
    target_id: Uuid,
    approve: bool,
    payload: Option<&Value>,
) -> Result<RefreshedCard, ApiError> {
    let is_admin = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_members \
             WHERE workspace_id = $1 AND user_id = $2 AND role IN ('owner', 'admin')",
            vec![validated.workspace_id.into(), validated.user_id.into()],
        ))
        .await?
        .is_some();
    if !is_admin {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let draft = locks::lock_draft_in_workspace(tx, validated.workspace_id, target_id)
        .await?
        .ok_or_else(|| ApiError::not_found("draft not found"))?;
    if !project_reachable(&validated.projects, draft.project_id) {
        return Err(ApiError::forbidden("draft is outside this connection's project scope"));
    }
    if draft.status != "pending" {
        return Err(ApiError::conflict_coded(
            "draft_not_pending",
            "the draft is no longer pending",
            Some(json!({ "status": draft.status })),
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
        UpdatedAtRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE artefact_drafts \
             SET status = 'rejected', \
                 reviewed_by = $1, \
                 reviewed_at = now(), \
                 review_comment = COALESCE($2, review_comment) \
             WHERE id = $3 AND workspace_id = $4 AND status = 'pending' \
             RETURNING reviewed_at AS updated_at",
            vec![
                validated.user_id.into(),
                comment.into(),
                target_id.into(),
                validated.workspace_id.into(),
            ],
        ))
        .one(tx)
        .await?
    }
    .ok_or_else(|| ApiError::conflict_coded("draft_not_pending", "the draft is no longer pending", None))?;

    let title = draft
        .spec
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| draft.target.get("title").and_then(Value::as_str))
        .unwrap_or(&draft.kind)
        .to_owned();

    Ok(RefreshedCard {
        status: next_status.to_owned(),
        title,
        updated_at: updated.updated_at.to_rfc3339(),
    })
}

async fn execute_transition_record(
    tx: &DatabaseTransaction,
    validated: &ValidatedToken,
    target_id: Uuid,
    payload: Option<&Value>,
) -> Result<RefreshedCard, ApiError> {
    let record = locks::lock_form_record_in_workspace(tx, validated.workspace_id, target_id)
        .await?
        .ok_or_else(|| ApiError::not_found("form record not found"))?;
    if !validated.projects.contains(record.project_id) {
        return Err(ApiError::forbidden(
            "form record is outside this connection's project scope",
        ));
    }

    let mut next_values = match record.values {
        Value::Object(map) => map,
        _ => Map::new(),
    };

    let transition_key = payload
        .and_then(|v| v.get("transition_key").or_else(|| v.get("transition")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_status = payload
        .and_then(|v| v.get("status"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let schema_has_transitions = record
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .is_some_and(|fields| fields.iter().any(|f| f.get("transitions").is_some()));

    let mut new_status = String::new();
    if let Some(key) = transition_key {
        if schema_has_transitions {
            let patch = crate::forms::relation_v2::transitions::patch(&record.schema, key)?;
            if let Some(patch_obj) = patch.as_object() {
                for (k, v) in patch_obj {
                    if let Some(s) = v.as_str() {
                        s.clone_into(&mut new_status);
                    }
                    next_values.insert(k.clone(), v.clone());
                }
            }
        } else {
            next_values.insert("status".to_owned(), json!(key));
            new_status = key.to_owned();
        }
    } else if let Some(status) = explicit_status {
        next_values.insert("status".to_owned(), json!(status));
        new_status = status.to_owned();
    } else if let Some(values_obj) = payload.and_then(|v| v.get("values")).and_then(Value::as_object) {
        for (k, v) in values_obj {
            if !crate::drafts::sensitive_key(k) {
                next_values.insert(k.clone(), v.clone());
            }
        }
        new_status = next_values
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("updated")
            .to_owned();
    } else {
        return Err(ApiError::bad_request_coded(
            "transition_payload_required",
            "payload must include transition_key, status, or values",
        ));
    }

    if new_status.is_empty() {
        new_status = next_values
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("transitioned")
            .to_owned();
    }

    let updated = UpdatedRecordRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records \
         SET values = $1, updated_at = now() \
         WHERE id = $2 AND workspace_id = $3 \
         RETURNING title, updated_at",
        vec![
            Value::Object(next_values).into(),
            target_id.into(),
            validated.workspace_id.into(),
        ],
    ))
    .one(tx)
    .await?
    .ok_or_else(|| ApiError::not_found("form record not found"))?;

    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO form_events (id, workspace_id, project_id, form_id, record_id, event_type, actor_id, source, payload) \
         VALUES ($1, $2, $3, $4, $5, 'form.record.transitioned', $6, $7, $8)",
        vec![
            Uuid::new_v4().into(),
            record.workspace_id.into(),
            record.project_id.into(),
            record.form_id.into(),
            target_id.into(),
            Some(validated.user_id).into(),
            json!({"type": "oauth_action", "grant_id": validated.grant_id}).into(),
            json!({"record_id": target_id, "transition_key": transition_key, "status": new_status}).into(),
        ],
    ))
    .await?;

    Ok(RefreshedCard {
        status: new_status,
        title: updated.title,
        updated_at: updated.updated_at.to_rfc3339(),
    })
}

async fn execute_submit_task_input(
    tx: &DatabaseTransaction,
    validated: &ValidatedToken,
    target_id: Uuid,
    payload: Option<&Value>,
) -> Result<RefreshedCard, ApiError> {
    let task = locks::lock_ai_task_in_workspace(tx, validated.workspace_id, target_id)
        .await?
        .ok_or_else(|| ApiError::not_found("ai task not found"))?;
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

    Ok(RefreshedCard {
        status: updated.status,
        title: task.task_type,
        updated_at: updated.updated_at.to_rfc3339(),
    })
}

async fn execute_endpoint(
    State(state): State<AppState>,
    Extension(ctx): Extension<Arc<ActionsContext>>,
    uri: Uri,
    headers: HeaderMap,
    Json(req): Json<ExecuteActionRequest>,
) -> Response {
    match handle_execute(&state, &ctx, &uri, &headers, req).await {
        Ok(response) => response,
        Err(error) => error,
    }
}

async fn handle_execute(
    state: &AppState,
    ctx: &ActionsContext,
    uri: &Uri,
    headers: &HeaderMap,
    req: ExecuteActionRequest,
) -> Result<Response, Response> {
    let with_metadata = |error: OAuthBearerError| match &ctx.resource_metadata {
        Some(url) => error.with_resource_metadata(url.as_str()).into_response(),
        None => error.into_response(),
    };

    if query_carries_access_token(uri.query().unwrap_or("")) {
        return Err(with_metadata(OAuthBearerError::invalid_request(
            "access tokens are accepted only in the Authorization header",
        )));
    }
    let token = bearer_token(headers).map_err(with_metadata)?;
    let idempotency_key = parse_idempotency_key(headers).map_err(with_metadata)?;

    let validated = validate_access_token(&state.db, token, AudienceRule::Api(ForwardCredential::absent()))
        .await
        .map_err(|failure| failure.to_error(ctx.resource_metadata.as_deref()).into_response())?;

    let Some(action_kind) = ActionKind::parse(&req.action) else {
        return Err(with_metadata(OAuthBearerError::invalid_request(
            "action must be one of: approve_draft, reject_draft, transition_record, submit_task_input",
        )));
    };

    let Some(action_key) = ctx.action_key(state.cfg.jwt_secret.expose()) else {
        return Err(OAuthBearerError::server_error().into_response());
    };
    let now_unix = Timestamp::now().unix_timestamp();
    let claims = action_key.verify(&req.action_token, now_unix).map_err(|err| {
        let msg = match err {
            ActionTokenError::Expired => "the action token has expired",
            ActionTokenError::Malformed | ActionTokenError::InvalidSignature | ActionTokenError::EncodingFailed => {
                "the action token is invalid"
            }
        };
        with_metadata(OAuthBearerError::forbidden(msg))
    })?;

    if claims.grant_id != validated.grant_id
        || claims.user_id != validated.user_id
        || claims.workspace_id != validated.workspace_id
    {
        return Err(with_metadata(OAuthBearerError::forbidden(
            "the action token is not bound to this connection",
        )));
    }

    if !claims
        .allowed_actions
        .iter()
        .any(|allowed| allowed == action_kind.as_str())
    {
        return Err(with_metadata(OAuthBearerError::forbidden(
            "the requested action is not allowed by this action token",
        )));
    }

    let required_scopes = action_kind.required_scopes();
    if !required_scopes.iter().any(|scope| validated.scopes.allows(*scope)) {
        return Err(with_metadata(OAuthBearerError::insufficient_scope(
            "the connection does not include the required scope for this action",
            Some(scope_challenge(required_scopes)),
        )));
    }

    let response = run_transactional_action(
        &state.db,
        &validated,
        &idempotency_key,
        action_kind,
        claims.target_id,
        req.payload.as_ref(),
    )
    .await
    .map_err(IntoResponse::into_response)?;

    Ok(response)
}

async fn run_transactional_action(
    db: &DatabaseConnection,
    validated: &ValidatedToken,
    idempotency_key: &str,
    action_kind: ActionKind,
    target_id: Uuid,
    payload: Option<&Value>,
) -> Result<Response, ApiError> {
    let locks = locks::begin(db, validated.workspace_id, WsMode::Fence).await?;
    let tx = locks.tx();

    // Fast path: idempotent replay returns the exact stored response without re-executing.
    if let Some(existing) = find_receipt(tx, validated.grant_id, idempotency_key).await? {
        locks.commit().await?;
        return Ok(receipt_response(existing));
    }

    let refreshed_card = match action_kind {
        ActionKind::ApproveDraft => execute_draft_action(tx, validated, target_id, true, payload).await?,
        ActionKind::RejectDraft => execute_draft_action(tx, validated, target_id, false, payload).await?,
        ActionKind::TransitionRecord => execute_transition_record(tx, validated, target_id, payload).await?,
        ActionKind::SubmitTaskInput => execute_submit_task_input(tx, validated, target_id, payload).await?,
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
             (id, workspace_id, grant_id, user_id, idempotency_key, action_kind, target_id, outcome_status, response_payload) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, 200, $8) \
             ON CONFLICT (grant_id, idempotency_key) DO NOTHING",
            vec![
                Uuid::new_v4().into(),
                validated.workspace_id.into(),
                validated.grant_id.into(),
                validated.user_id.into(),
                idempotency_key.to_owned().into(),
                action_kind.as_str().to_owned().into(),
                target_id.into(),
                response_payload.clone().into(),
            ],
        ))
        .await?;

    if inserted.rows_affected() == 0 {
        // Concurrent request with identical (grant_id, idempotency_key) won: roll back our
        // duplicate state transition and replay the winning receipt.
        drop(locks);
        if let Some(existing) = find_receipt(db, validated.grant_id, idempotency_key).await? {
            return Ok(receipt_response(existing));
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
