//! Personal Watching list. The membership row serializes list edits, including the first insert.
use std::collections::HashSet;

use axum::{
    Extension, Json,
    extract::{Path, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError, middleware::bot_auth::require_workspace_access_from_auth, nav::watch_view, response::ApiResponse,
};

const LIMIT: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    WorkItem,
    Record,
}

impl Kind {
    pub(in crate::nav) const fn as_str(self) -> &'static str {
        match self {
            Self::WorkItem => "work_item",
            Self::Record => "record",
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Copy, Clone, Hash, PartialEq, Eq)]
pub struct Target {
    pub(in crate::nav) kind: Kind,
    pub(in crate::nav) id: Uuid,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OrderId {
    Id(Uuid),
    Target(Target),
}
#[derive(Deserialize)]
pub struct Order {
    ids: Vec<OrderId>,
}

async fn owner(state: &AppState, claims: &JwtClaims, ws: Uuid) -> Result<Uuid, ApiError> {
    Ok(require_workspace_access_from_auth(state, claims, None, ws).await?.0)
}

async fn edit(state: &AppState, claims: &JwtClaims, ws: Uuid) -> Result<(DatabaseTransaction, Uuid), ApiError> {
    let user = owner(state, claims, ws).await?;
    let tx = state.db.begin().await?;
    tx.query_one(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT user_id FROM workspace_members WHERE user_id=$1 AND workspace_id=$2 FOR UPDATE",
        [user.into(), ws.into()],
    ))
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    Ok((tx, user))
}

#[derive(FromQueryResult)]
struct Stored {
    kind: String,
    id: Uuid,
}

async fn items(tx: &DatabaseTransaction, user: Uuid, ws: Uuid) -> Result<Vec<Stored>, ApiError> {
    let query = Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT target_kind AS kind, target_id AS id FROM nav_watch_items
         WHERE user_id = $1 AND workspace_id = $2 ORDER BY position",
        [user.into(), ws.into()],
    );
    Ok(Stored::find_by_statement(query).all(tx).await?)
}

pub async fn list(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(ws): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let user = owner(&state, &claims, ws).await?;
    Ok(ApiResponse::success(
        watch_view::resolve(&state.db, user, ws, None).await?,
    ))
}

pub async fn add(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(ws): Path<Uuid>,
    Json(target): Json<Target>,
) -> Result<impl IntoResponse, ApiError> {
    let (tx, user) = edit(&state, &claims, ws).await?;
    let visible = watch_view::resolve(&tx, user, ws, Some(&target)).await?;
    if !visible.first().is_some_and(watch_view::Entry::readable) {
        return Err(ApiError::not_found("watch target unavailable"));
    }
    let existing = items(&tx, user, ws).await?;
    if !existing
        .iter()
        .any(|s| s.kind == target.kind.as_str() && s.id == target.id)
    {
        if existing.len() >= LIMIT {
            return Err(ApiError::bad_request_coded("watch_limit", "at most 50 watched items"));
        }
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO nav_watch_items(user_id, workspace_id,target_kind,target_id,position) VALUES($1,$2,$3,$4,$5)",
            [
                user.into(),
                ws.into(),
                target.kind.as_str().into(),
                target.id.into(),
                i32::try_from(existing.len()).map_err(|_| ApiError::internal())?.into(),
            ],
        ))
        .await?;
    }
    tx.commit().await?;
    Ok(ApiResponse::success(()))
}

pub async fn remove(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((ws, kind, id)): Path<(Uuid, Kind, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let (tx, user) = edit(&state, &claims, ws).await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "WITH removed AS (DELETE FROM nav_watch_items WHERE user_id = $1 AND workspace_id = $2
                         AND target_kind = $3 AND target_id = $4 RETURNING position)
         UPDATE nav_watch_items SET position = position - 1
         WHERE user_id = $1 AND workspace_id = $2 AND position > (SELECT position FROM removed)",
        [user.into(), ws.into(), kind.as_str().into(), id.into()],
    ))
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(()))
}

pub async fn order(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(ws): Path<Uuid>,
    Json(order): Json<Order>,
) -> Result<impl IntoResponse, ApiError> {
    if order.ids.len() > LIMIT {
        return Err(ApiError::bad_request_coded("watch_limit", "at most 50 watched items"));
    }
    let (tx, user) = edit(&state, &claims, ws).await?;
    let readable: Vec<_> = watch_view::resolve(&tx, user, ws, None)
        .await?
        .into_iter()
        .filter(watch_view::Entry::readable)
        .collect();
    let invalid = || ApiError::conflict_coded("watch_order_changed", "reload the watching list", None);
    if order.ids.len() != readable.len() {
        return Err(invalid());
    }
    let mut matched = HashSet::new();
    let mut positions = Vec::with_capacity(readable.len());
    for (slot, entry) in readable.iter().zip(&order.ids) {
        let mut matching = readable.iter().filter(|s| match entry {
            OrderId::Id(id) => s.id == *id,
            OrderId::Target(t) => s.id == t.id && s.kind == t.kind.as_str(),
        });
        let found = matching.next().ok_or_else(invalid)?;
        if matching.next().is_some() || !matched.insert((&found.kind, found.id)) {
            return Err(invalid());
        }
        positions.push(json!({"kind":found.kind,"id":found.id,"position":slot.position}));
    }
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE nav_watch_items w SET position=r.position FROM jsonb_to_recordset($3) AS r(kind text,id uuid,position int)
         WHERE w.user_id=$1 AND w.workspace_id=$2 AND w.target_kind=r.kind AND w.target_id=r.id",
        [user.into(), ws.into(), Value::Array(positions).into()],
    ))
    .await?;
    tx.commit().await?;
    Ok(ApiResponse::success(()))
}

#[derive(Deserialize)]
pub struct Seen {
    seen_until: Timestamp,
}

pub async fn seen(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((ws, kind, id)): Path<(Uuid, Kind, Uuid)>,
    Json(seen): Json<Seen>,
) -> Result<impl IntoResponse, ApiError> {
    let user = owner(&state, &claims, ws).await?;
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE nav_watch_items SET last_seen_at = greatest(last_seen_at, least($5::timestamptz, statement_timestamp()))
         WHERE user_id = $1 AND workspace_id = $2 AND target_kind = $3 AND target_id = $4",
            [user.into(), ws.into(), kind.as_str().into(), id.into(), seen.seen_until.into()],
        ))
        .await?;
    Ok(ApiResponse::success(()))
}
