//! Durable action ownership, write-ahead journal and the exact response returned on replay.
//!
//! For keyed actions, provision a dedicated random 32-byte HMAC key in the API service
//! secret store. Supply it to its database sessions via `PGOPTIONS=-c sv.receipt_hmac_key=<64 hex digits>`.
//! Keep the same key on every API instance and when restoring receipts from a backup.
//! JWT keys can rotate independently. Keep the receipt key for the lifetime of all its rows.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::host::{Invocation, World, limits::ACTION_WRITE_BUDGET};
use crate::error::ApiError;
use crate::response::{ApiResponse, CodedErrorBody};

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum EffectState {
    Dispatched,
    Ok,
    Rejected,
    Unknown,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Effect {
    pub call_index: u32,
    pub op: String,
    pub target_ids: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_id: Option<Value>,
    pub state: EffectState,
}

pub(super) enum Reply {
    Success(StatusCode, Value),
    Refusal(StatusCode, CodedErrorBody),
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        match self {
            Self::Success(http, body) => (http, Json(body)).into_response(),
            Self::Refusal(http, body) => (http, body).into_response(),
        }
    }
}

pub(super) enum Claim {
    Owned(Uuid),
    Reply(Reply),
}

pub(super) struct Request<'a> {
    pub workspace: Uuid,
    pub installation: Uuid,
    pub generation: i32,
    pub actor: Uuid,
    pub action: &'a str,
    pub key: Option<&'a str>,
    pub digest: &'a [u8],
}

/// Refuse a keyed claim before guest admission if the database session lacks a valid verifier key.
pub(super) async fn verification_key(db: &DatabaseConnection) -> Result<ring::hmac::Key, ApiError> {
    let setting = db
        .query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT current_setting('sv.receipt_hmac_key', true) AS key",
        ))
        .await?
        .ok_or_else(ApiError::internal)?
        .try_get::<Option<String>>("", "key")?;
    let mut key = [0_u8; 32];
    if setting.is_none_or(|text| hex::decode_to_slice(text, &mut key).is_err()) {
        tracing::error!(
            "keyed plugin actions require a 32-byte hex sv.receipt_hmac_key on the API database connection"
        );
        return Err(ApiError::internal());
    }
    Ok(ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &key))
}

fn refusal(http: StatusCode, code: &'static str, message: &str, details: Option<Value>) -> Reply {
    Reply::Refusal(
        http,
        CodedErrorBody::new(i32::from(http.as_u16()), code, message.to_owned(), details),
    )
}

#[derive(FromQueryResult)]
struct Row {
    id: Uuid,
    request_digest: Vec<u8>,
    status: String,
    expired: bool,
    effects: Value,
    response_status: Option<i16>,
    response: Option<Value>,
}

impl Row {
    fn replay(self) -> Result<Reply, ApiError> {
        let status = self
            .response_status
            .and_then(|code| u16::try_from(code).ok())
            .and_then(|code| StatusCode::from_u16(code).ok())
            .ok_or_else(ApiError::internal)?;
        let mut body = self.response.ok_or_else(ApiError::internal)?;
        if let Some(data) = body.get_mut("data").and_then(Value::as_object_mut)
            && let Some(encoded) = data.remove("encoded_output")
        {
            let wire = encoded.as_str().ok_or_else(ApiError::internal)?;
            data.insert(
                "output".into(),
                serde_json::from_str(wire).map_err(|_| ApiError::internal())?,
            );
        }
        if self.status == "ok" {
            Ok(Reply::Success(status, body))
        } else {
            Ok(Reply::Refusal(
                status,
                serde_json::from_value(body).map_err(|_| ApiError::internal())?,
            ))
        }
    }
}

const COLUMNS: &str =
    "id, request_digest, status, lease_until < clock_timestamp() AS expired, effects, response_status, response";

fn lease_seconds() -> Result<i32, ApiError> {
    World::Action
        .limits()
        .wall
        .checked_add(ACTION_WRITE_BUDGET)
        .and_then(|budget| budget.as_secs().checked_add(5))
        .and_then(|seconds| i32::try_from(seconds).ok())
        .ok_or_else(ApiError::internal)
}

/// Compilation, log storage and guest execution may together exceed one lease. A live
/// request renews ownership only while it is being polled. Dropping it stops renewal.
pub(super) async fn run_claimed(
    db: &DatabaseConnection,
    id: Uuid,
    run: impl Future<Output = Invocation>,
) -> Result<Reply, ApiError> {
    let renew = async {
        let sql = "UPDATE extension_action_receipts
                   SET lease_until = clock_timestamp() + make_interval(secs => $2::int)
                   WHERE id = $1 AND status = 'running'";
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let renewed = db
                .execute(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    sql,
                    [id.into(), lease_seconds()?.into()],
                ))
                .await?;
            if renewed.rows_affected() == 0 {
                // Another request recovered the lease, or completion just committed.
                return current_reply(db, id).await?.ok_or_else(ApiError::internal);
            }
        }
    };
    tokio::select! {
        reply = async {
            match try_finalize(db, id, Some(run.await)).await? {
                Some(reply) => Ok(reply),
                None => current_reply(db, id).await?.ok_or_else(ApiError::internal),
            }
        } => reply,
        reply = renew => reply,
    }
}

pub(super) async fn claim(db: &DatabaseConnection, req: Request<'_>) -> Result<Claim, ApiError> {
    let lease = lease_seconds()?;
    let sql = "INSERT INTO extension_action_receipts
                   (workspace_id, installation_id, generation, actor_id, action, idempotency_key,
                    request_digest, status, lease_until)
               VALUES ($1, $2, $3, $4, $5, $6, $7, 'running', clock_timestamp() + make_interval(secs => $8::int))
               ON CONFLICT (installation_id, actor_id, idempotency_key) WHERE idempotency_key IS NOT NULL
               DO NOTHING RETURNING id";
    let inserted = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [
                req.workspace.into(),
                req.installation.into(),
                req.generation.into(),
                req.actor.into(),
                req.action.into(),
                req.key.into(),
                req.digest.into(),
                lease.into(),
            ],
        ))
        .await?;
    if let Some(row) = inserted {
        return Ok(Claim::Owned(row.try_get("", "id")?));
    }
    let key = req.key.ok_or_else(ApiError::internal)?;
    let reply = lookup(db, req.installation, req.actor, key, req.digest)
        .await?
        .ok_or_else(ApiError::internal)?;
    Ok(Claim::Reply(reply))
}

/// Replays a prior claim even if the installation or its declared actions have since changed.
/// The route verifies current workspace membership before looking up the caller's key.
pub(super) async fn lookup(
    db: &DatabaseConnection,
    installation: Uuid,
    actor: Uuid,
    key: &str,
    digest: &[u8],
) -> Result<Option<Reply>, ApiError> {
    let row = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "SELECT {COLUMNS} FROM extension_action_receipts
                 WHERE installation_id=$1 AND actor_id=$2 AND idempotency_key=$3"
        ),
        [installation.into(), actor.into(), key.into()],
    ))
    .one(db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let reply = if row.request_digest != digest {
        refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "idempotency_key_reused",
            "the key belongs to a different action request",
            None,
        )
    } else if row.status != "running" {
        row.replay()?
    } else if row.expired {
        return match try_finalize(db, row.id, None).await? {
            Some(reply) => Ok(Some(reply)),
            None => current_reply(db, row.id).await,
        };
    } else {
        in_progress(row.id)
    };
    Ok(Some(reply))
}

fn public_effects(journal: Value) -> Result<Vec<Effect>, ApiError> {
    let mut effects: Vec<Effect> = serde_json::from_value(journal).map_err(|_| ApiError::internal())?;
    for effect in &mut effects {
        if effect.state == EffectState::Dispatched {
            effect.state = EffectState::Unknown;
        }
    }
    Ok(effects)
}

fn in_progress(id: Uuid) -> Reply {
    refusal(
        StatusCode::CONFLICT,
        "plugin_action_in_progress",
        "the action is still running",
        Some(json!({"receipt_id": id})),
    )
}

/// A concurrent finalizer may have completed, renewed, or lost its row to retention.
async fn current_reply(db: &DatabaseConnection, id: Uuid) -> Result<Option<Reply>, ApiError> {
    let row = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT {COLUMNS} FROM extension_action_receipts WHERE id=$1"),
        [id.into()],
    ))
    .one(db)
    .await?;
    row.map(|row| {
        if row.status == "running" {
            Ok(in_progress(id))
        } else {
            row.replay()
        }
    })
    .transpose()
}

/// Only the winner can take the final snapshot. Journal updates, lease renewals
/// and other finalizers serialize on the conditional UPDATE. Both writes commit together.
async fn try_finalize(
    db: &DatabaseConnection,
    id: Uuid,
    invocation: Option<Invocation>,
) -> Result<Option<Reply>, ApiError> {
    let tx = db.begin().await?;
    let claimed = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "UPDATE extension_action_receipts SET finished_at=clock_timestamp()
                 WHERE id=$1 AND status='running' AND ($2 OR lease_until < clock_timestamp())
                 RETURNING {COLUMNS}"
        ),
        [id.into(), invocation.is_some().into()],
    ))
    .one(&tx)
    .await?;
    let reply = if let Some(row) = claimed {
        Some(complete(&tx, row, invocation).await?)
    } else {
        None
    };
    tx.commit().await?;
    Ok(reply)
}

/// Keyless calls have no retry lookup to recover their abandoned lease.
pub(super) async fn recover_keyless(db: &DatabaseConnection) -> Result<(), ApiError> {
    loop {
        let batch = db
            .query_all(Statement::from_string(
                DbBackend::Postgres,
                "SELECT id FROM extension_action_receipts WHERE idempotency_key IS NULL
             AND status='running' AND lease_until < clock_timestamp() ORDER BY created_at LIMIT 64",
            ))
            .await?;
        if batch.is_empty() {
            return Ok(());
        }
        for row in batch {
            let _reply = try_finalize(db, row.try_get("", "id")?, None).await?;
        }
    }
}

async fn complete(db: &impl ConnectionTrait, row: Row, invocation: Option<Invocation>) -> Result<Reply, ApiError> {
    let mut effects = public_effects(row.effects)?;
    let ceiling_slot = invocation
        .as_ref()
        .and_then(|run| run.ceiling_call)
        .and_then(|index| effects.iter().position(|effect| effect.call_index == index));
    if let Some(effect) = ceiling_slot.and_then(|slot| effects.get_mut(slot)) {
        effect.state = EffectState::Unknown;
    }
    let ceiling_slot = ceiling_slot
        .map(i32::try_from)
        .transpose()
        .map_err(|_| ApiError::internal())?;
    let invocation_id = invocation.as_ref().map(|run| run.record.id);
    let result = invocation.map(|run| run.result);
    let status = if result.is_none() || effects.iter().any(|e| e.state == EffectState::Unknown) {
        "unknown"
    } else if matches!(result, Some(Ok(_))) {
        "ok"
    } else if effects.iter().any(|e| e.state == EffectState::Ok) {
        "partial"
    } else {
        "failed"
    };
    let receipt = json!({"id": row.id, "status": status, "effects": effects});
    let reply = match (status, result) {
        ("ok", Some(Ok(output))) => Reply::Success(
            StatusCode::OK,
            json!(
                ApiResponse::success(json!({
                    "ok": true, "output": output, "invocation": invocation_id, "receipt": receipt
                }))
                .0
            ),
        ),
        ("failed", Some(Err(error))) => {
            let code = error.code;
            let mut details = match error.into_details() {
                Some(Value::Object(details)) => details,
                _ => Map::new(),
            };
            details.insert("receipt".into(), receipt);
            Reply::Refusal(
                StatusCode::OK,
                CodedErrorBody::new(
                    code.status(),
                    code.as_str(),
                    code.message().to_owned(),
                    Some(Value::Object(details)),
                ),
            )
        }
        ("partial", _) => refusal(
            StatusCode::CONFLICT,
            "plugin_action_partial",
            "the action stopped after a successful write",
            Some(json!({"receipt": receipt})),
        ),
        _ => refusal(
            StatusCode::CONFLICT,
            "plugin_action_unknown",
            "the action outcome is uncertain",
            Some(json!({"receipt": receipt})),
        ),
    };
    let (http, mut stored_body) = match &reply {
        Reply::Success(http, body) => (*http, body.clone()),
        Reply::Refusal(http, body) => (*http, serde_json::to_value(body).map_err(|_| ApiError::internal())?),
    };
    if let Some(data) = stored_body.get_mut("data").and_then(Value::as_object_mut)
        && data.get("output").is_some_and(|value| needs_json_text(value, 120))
        && let Some(output) = data.remove("output")
    {
        data.insert("encoded_output".into(), Value::String(output.to_string()));
    }
    let sql = "UPDATE extension_action_receipts
               SET invocation_id = $2, status = $3, response_status = $4, response = $5,
                   effects = CASE WHEN $6::int IS NULL THEN effects
                                  ELSE jsonb_set(effects, ARRAY[$6::int::text, 'state'], to_jsonb('unknown'::text)) END
               WHERE id = $1 AND status = 'running'";
    let response_status = i16::try_from(http.as_u16()).map_err(|_| ApiError::internal())?;
    let rows = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [
                row.id.into(),
                invocation_id.into(),
                status.into(),
                response_status.into(),
                stored_body.into(),
                ceiling_slot.into(),
            ],
        ))
        .await?;
    if rows.rows_affected() != 1 {
        return Err(ApiError::internal());
    }
    Ok(reply)
}

/// `PostgreSQL` JSONB cannot represent U+0000. A deeply nested guest output may also
/// exceed the JSON decoder's depth limit once wrapped in the response envelope.
/// Encode just that output as JSON text and restore it at its original depth on replay.
fn needs_json_text(value: &Value, depth_left: usize) -> bool {
    let Some(next) = depth_left.checked_sub(1) else {
        return true;
    };
    match value {
        Value::String(s) => s.contains('\0'),
        Value::Object(map) => map.iter().any(|(k, v)| k.contains('\0') || needs_json_text(v, next)),
        Value::Array(items) => items.iter().any(|v| needs_json_text(v, next)),
        _ => false,
    }
}

/// The array offset is assigned by the locked UPDATE. A missing or settled receipt refuses dispatch.
pub(super) async fn append(db: &impl ConnectionTrait, id: Uuid, effect: &Effect) -> Result<i32, ApiError> {
    let sql = "UPDATE extension_action_receipts SET effects = effects || jsonb_build_array($2::jsonb)
               WHERE id = $1 AND status = 'running' AND lease_until >= clock_timestamp()
               RETURNING jsonb_array_length(effects) - 1 AS slot";
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [id.into(), json!(effect).into()],
        ))
        .await?
        .ok_or_else(ApiError::internal)?;
    Ok(row.try_get("", "slot")?)
}

pub(super) async fn settle(db: &impl ConnectionTrait, id: Uuid, slot: i32, effect: &Effect) -> Result<(), ApiError> {
    let rows = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE extension_action_receipts SET effects=jsonb_set(effects, ARRAY[$2::int::text], $3)
         WHERE id=$1 AND effects->$2::int->>'state'='dispatched'",
            [id.into(), slot.into(), json!(effect).into()],
        ))
        .await?;
    if rows.rows_affected() != 1 {
        return Err(ApiError::internal());
    }
    Ok(())
}

/// Remove an admission that missed its deadline during the write-ahead round trip.
pub(super) async fn withdraw(db: &impl ConnectionTrait, id: Uuid, slot: i32) -> Result<(), ApiError> {
    let sql = "UPDATE extension_action_receipts SET effects = effects - $2::int
               WHERE id = $1 AND effects->$2::int->>'state' = 'dispatched'";
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [id.into(), slot.into()],
    ))
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
