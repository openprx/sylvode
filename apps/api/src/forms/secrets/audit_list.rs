//! `GET /api/v1/forms/{form_id}/secret-audit`: the secret audit trail of one form (design 6.2).
//!
//! Workspace owners and admins who are signed-in console users only. Rows are fixed-shape: the
//! event, who, from where, and reason codes; the table cannot hold a value (see [`super::audit`]).

use axum::{
    Extension,
    extract::{Path, Query, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{DbBackend, FromQueryResult, Statement, Value as SeaValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::reveal::ensure_console_caller;
use crate::{
    error::ApiError,
    forms::permissions::role_is_form_admin,
    response::ApiResponse,
    routes::form::{find_form, require_form_action},
};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 100;

#[derive(Debug, Deserialize)]
pub struct AuditListQuery {
    pub record_id: Option<Uuid>,
    pub field_key: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(FromQueryResult)]
struct AuditRow {
    id: Uuid,
    occurred_at: Timestamp,
    occurred_us: i64,
    record_id: Option<Uuid>,
    field_key: String,
    event: String,
    actor_kind: String,
    actor_id: Option<Uuid>,
    client_ip: Option<String>,
    user_agent: Option<String>,
    request_id: Option<Uuid>,
    detail: Value,
}

#[derive(Serialize)]
struct AuditItem {
    id: Uuid,
    occurred_at: Timestamp,
    record_id: Option<Uuid>,
    field_key: String,
    event: String,
    actor_kind: String,
    actor_id: Option<Uuid>,
    client_ip: Option<String>,
    user_agent: Option<String>,
    request_id: Option<Uuid>,
    detail: Value,
}

#[derive(Serialize)]
struct AuditPage {
    items: Vec<AuditItem>,
    next_cursor: Option<String>,
}

/// The keyset position: microseconds since the epoch and the row id, `"<us>_<uuid>"`.
fn parse_cursor(cursor: &str) -> Result<(i64, Uuid), ApiError> {
    cursor
        .split_once('_')
        .and_then(|(micros, id)| Some((micros.parse::<i64>().ok()?, Uuid::parse_str(id).ok()?)))
        .ok_or_else(|| ApiError::bad_request_coded("invalid_cursor", "the cursor is not valid"))
}

const MICROS_SQL: &str = "CAST(EXTRACT(EPOCH FROM occurred_at) * 1000000 AS bigint)";

pub async fn list_secret_audit(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(form_id): Path<Uuid>,
    Query(query): Query<AuditListQuery>,
) -> Result<impl IntoResponse, ApiError> {
    ensure_console_caller()?;
    let form = find_form(&state, form_id).await?;
    let (_, role, is_bot) = require_form_action(&state, &claims, None, &form, "form.view").await?;
    if is_bot || !role_is_form_admin(&role) {
        return Err(ApiError::forbidden(
            "the secret audit trail is only available to workspace owners and admins",
        ));
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let mut conditions = vec!["workspace_id = $1".to_owned(), "form_id = $2".to_owned()];
    let mut values: Vec<SeaValue> = vec![form.workspace_id.into(), form.id.into()];
    if let Some(record_id) = query.record_id {
        values.push(record_id.into());
        conditions.push(format!("record_id = ${}", values.len()));
    }
    if let Some(field_key) = query.field_key.as_deref().filter(|key| !key.is_empty()) {
        values.push(field_key.into());
        conditions.push(format!("field_key = ${}", values.len()));
    }
    if let Some(cursor) = query.cursor.as_deref() {
        let (micros, id) = parse_cursor(cursor)?;
        values.push(micros.into());
        let micros_param = values.len();
        values.push(id.into());
        conditions.push(format!("({MICROS_SQL}, id) < (${micros_param}, ${})", values.len()));
    }
    values.push(i64::from(limit + 1).into());
    let sql = format!(
        "SELECT id, occurred_at, {MICROS_SQL} AS occurred_us, record_id, field_key, event, actor_kind, actor_id, \
                CAST(client_ip AS text) AS client_ip, user_agent, request_id, detail \
         FROM form_secret_audit WHERE {} ORDER BY occurred_at DESC, id DESC LIMIT ${}",
        conditions.join(" AND "),
        values.len()
    );

    let mut rows = AuditRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .all(&state.db)
        .await?;
    let has_more = rows.len() > usize::try_from(limit).unwrap_or(usize::MAX);
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let next_cursor = if has_more {
        rows.last().map(|row| format!("{}_{}", row.occurred_us, row.id))
    } else {
        None
    };
    let items = rows
        .into_iter()
        .map(|row| AuditItem {
            id: row.id,
            occurred_at: row.occurred_at,
            record_id: row.record_id,
            field_key: row.field_key,
            event: row.event,
            actor_kind: row.actor_kind,
            actor_id: row.actor_id,
            client_ip: row.client_ip,
            user_agent: row.user_agent,
            request_id: row.request_id,
            detail: row.detail,
        })
        .collect();
    Ok(ApiResponse::success(AuditPage { items, next_cursor }))
}
