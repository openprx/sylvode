//! Core-enforced atomic payment settlement inside a `locks::begin` transaction.
//!
//! Enforces ALL 4 settlement invariants atomically under a `FOR UPDATE` row lock on
//! `form_payment_intents`:
//! 1. `intent.status == "pending"` (prevents double-settlement),
//! 2. `intent.expires_at > clock_timestamp()` (prevents expired settlement),
//! 3. `verified_amount_minor == intent.amount_minor` AND `verified_currency == intent.currency`
//!    (prevents 1-cent tampering — records `'rejected_mismatch'` receipt and returns `409 Conflict`),
//! 4. Idempotent `payment_webhook_receipts` insert (`ON CONFLICT` returns idempotent `200 OK`).

use axum::http::HeaderMap;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::ApiError;
use crate::extensions::secrets::{PluginSecretKeyRing, load_decrypted_secret};
use crate::locks::{self, WsMode};

use super::config::load_enabled_configs_for_webhook;
use super::verify::verify_webhook;
use super::{
    PaymentWebhookOutcome, VerifiedPaymentEvent, currency_minor_exponent, ensure_provider_enabled,
    normalize_provider_key,
};

/// Result returned by [`settle_verified_webhook`] and the public webhook endpoint.
#[derive(Debug, Clone, Serialize)]
pub struct SettlementResult {
    pub status: String,
    pub idempotent: bool,
    pub receipt_id: Uuid,
    pub intent_id: Option<Uuid>,
    pub provider_key: String,
    pub provider_event_id: String,
}

#[derive(FromQueryResult)]
struct ExistingReceiptRow {
    id: Uuid,
    intent_id: Option<Uuid>,
    status: String,
}

#[derive(FromQueryResult)]
struct InsertedReceiptId {
    id: Uuid,
}

/// Extracts authoritative `(amount_minor, currency)` from a `form_payment_intents.amount` JSONB value.
pub fn extract_expected_minor_and_currency(amount: &Value) -> Result<(i64, String), ApiError> {
    let currency = amount
        .get("currency")
        .and_then(Value::as_str)
        .map(str::to_ascii_uppercase)
        .filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()))
        .ok_or_else(|| {
            ApiError::BadRequest("payment intent amount is missing a valid ISO-4217 currency".to_string())
        })?;

    if let Some(minor) = amount
        .get("amount_minor")
        .or_else(|| amount.get("minor"))
        .and_then(Value::as_i64)
    {
        if minor <= 0 {
            return Err(ApiError::BadRequest(
                "payment intent amount must be positive".to_string(),
            ));
        }
        return Ok((minor, currency));
    }

    let raw_number = amount
        .get("decimal")
        .or_else(|| amount.get("value"))
        .or_else(|| amount.get("amount"))
        .ok_or_else(|| ApiError::BadRequest("payment intent amount is missing numeric value".to_string()))?;

    let dec = match raw_number {
        Value::String(s) => s
            .trim()
            .parse::<Decimal>()
            .map_err(|_| ApiError::BadRequest("payment intent decimal amount is invalid".to_string()))?,
        Value::Number(n) => n
            .to_string()
            .parse::<Decimal>()
            .map_err(|_| ApiError::BadRequest("payment intent numeric amount is invalid".to_string()))?,
        _ => {
            return Err(ApiError::BadRequest(
                "payment intent amount value has unsupported JSON type".to_string(),
            ));
        }
    };
    if dec <= Decimal::ZERO {
        return Err(ApiError::BadRequest(
            "payment intent amount must be positive".to_string(),
        ));
    }
    let scale = 10_i64.pow(currency_minor_exponent(&currency));
    let scaled = dec * Decimal::from(scale);
    if !scaled.fract().is_zero() {
        return Err(ApiError::BadRequest(
            "payment intent amount has fractional sub-minor precision".to_string(),
        ));
    }
    let minor = scaled
        .to_i64()
        .ok_or_else(|| ApiError::BadRequest("payment intent amount overflows minor units".to_string()))?;
    Ok((minor, currency))
}

#[allow(clippy::too_many_arguments)]
async fn insert_receipt_idempotent(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
    event: &VerifiedPaymentEvent,
    intent_id: Option<Uuid>,
    status: &str,
    summary: Value,
) -> Result<Option<Uuid>, ApiError> {
    let row = InsertedReceiptId::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO payment_webhook_receipts
         (workspace_id, project_id, provider_key, provider_event_id, intent_id, verified_amount_minor, currency, status, raw_summary)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (workspace_id, project_id, provider_key, provider_event_id) DO NOTHING
         RETURNING id",
        vec![
            workspace_id.into(),
            project_id.into(),
            event.provider_key.clone().into(),
            event.provider_event_id.clone().into(),
            intent_id.into(),
            event.amount_minor.into(),
            event.currency.clone().into(),
            status.to_owned().into(),
            summary.into(),
        ],
    ))
    .one(db)
    .await?;
    Ok(row.map(|r| r.id))
}

async fn load_existing_receipt(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
    provider_key: &str,
    provider_event_id: &str,
) -> Result<Option<ExistingReceiptRow>, ApiError> {
    let row = ExistingReceiptRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, intent_id, status
         FROM payment_webhook_receipts
         WHERE workspace_id = $1 AND project_id = $2 AND provider_key = $3 AND provider_event_id = $4",
        vec![
            workspace_id.into(),
            project_id.into(),
            provider_key.to_owned().into(),
            provider_event_id.to_owned().into(),
        ],
    ))
    .one(db)
    .await?;
    Ok(row)
}

fn replay_existing_receipt(
    existing: ExistingReceiptRow,
    event: &VerifiedPaymentEvent,
) -> Result<SettlementResult, ApiError> {
    match existing.status.as_str() {
        "settled" | "failed" => Ok(SettlementResult {
            status: existing.status,
            idempotent: true,
            receipt_id: existing.id,
            intent_id: existing.intent_id,
            provider_key: event.provider_key.clone(),
            provider_event_id: event.provider_event_id.clone(),
        }),
        "rejected_mismatch" => Err(ApiError::conflict_coded(
            "payment_amount_mismatch",
            "verified webhook amount or currency does not match payment intent",
            Some(json!({ "receipt_id": existing.id })),
        )),
        _ => Err(ApiError::conflict_coded(
            "payment_intent_not_pending",
            "payment intent is no longer pending or has expired",
            Some(json!({ "receipt_id": existing.id })),
        )),
    }
}

/// Core atomic settlement engine inside a `locks::begin` transaction.
///
/// Locks `form_payment_intents` `FOR UPDATE`, strictly bound to `(workspace_id, project_id)` and
/// matching `intent.provider_key == event.provider_key`.
pub async fn settle_verified_webhook(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    project_id: Uuid,
    event: &VerifiedPaymentEvent,
) -> Result<SettlementResult, ApiError> {
    let guard = locks::begin(db, workspace_id, WsMode::Guard).await?;
    let tx = guard.tx();

    // Idempotency fast-path: if this exact provider event was already recorded, replay its decision.
    if let Some(existing) = load_existing_receipt(
        tx,
        workspace_id,
        project_id,
        &event.provider_key,
        &event.provider_event_id,
    )
    .await?
    {
        guard.commit().await?;
        return replay_existing_receipt(existing, event);
    }

    // Lock the payment intent row `FOR UPDATE` strictly scoped to `(workspace_id, project_id)`.
    let Some(intent) = locks::lock_payment_intent_for_settlement(
        tx,
        workspace_id,
        project_id,
        event.intent_id,
        event.provider_ref.as_deref(),
    )
    .await?
    else {
        let _ = insert_receipt_idempotent(
            tx,
            workspace_id,
            project_id,
            event,
            event.intent_id,
            "rejected_state",
            json!({ "reason": "intent_not_found", "summary": event.raw_summary }),
        )
        .await?;
        guard.commit().await?;
        return Err(ApiError::not_found("payment intent not found"));
    };

    // Post-lock idempotency recheck: if a concurrent identical webhook committed while we waited
    // on `FOR UPDATE OF i`, replay its winning receipt as idempotent 200 OK instead of 409.
    if let Some(existing) = load_existing_receipt(
        tx,
        workspace_id,
        project_id,
        &event.provider_key,
        &event.provider_event_id,
    )
    .await?
    {
        guard.commit().await?;
        return replay_existing_receipt(existing, event);
    }

    // Cross-provider defense: intent must have been created for the exact verifying provider.
    if intent.provider_key != event.provider_key {
        let receipt_id = insert_receipt_idempotent(
            tx,
            workspace_id,
            project_id,
            event,
            Some(intent.id),
            "rejected_state",
            json!({
                "reason": "provider_mismatch",
                "expected_provider": intent.provider_key,
                "webhook_provider": event.provider_key,
                "summary": event.raw_summary,
            }),
        )
        .await?;
        guard.commit().await?;
        return Err(ApiError::conflict_coded(
            "payment_provider_mismatch",
            "verified webhook provider does not match payment intent provider",
            Some(json!({ "intent_id": intent.id, "receipt_id": receipt_id })),
        ));
    }

    // Invariant 1: intent must currently be `pending` (prevents double-settlement).
    if intent.status != "pending" {
        let receipt_id = insert_receipt_idempotent(
            tx,
            workspace_id,
            project_id,
            event,
            Some(intent.id),
            "rejected_state",
            json!({
                "reason": "intent_not_pending",
                "current_status": intent.status,
                "summary": event.raw_summary,
            }),
        )
        .await?;
        guard.commit().await?;
        return Err(ApiError::conflict_coded(
            "payment_intent_not_pending",
            format!("payment intent is in status `{}` and cannot be settled", intent.status),
            Some(json!({ "intent_id": intent.id, "receipt_id": receipt_id })),
        ));
    }

    // Invariant 2: intent must not be expired (`expires_at > clock_timestamp()`).
    if intent.is_expired {
        let receipt_id = insert_receipt_idempotent(
            tx,
            workspace_id,
            project_id,
            event,
            Some(intent.id),
            "rejected_state",
            json!({
                "reason": "intent_expired",
                "expires_at": intent.expires_at,
                "summary": event.raw_summary,
            }),
        )
        .await?;
        guard.commit().await?;
        return Err(ApiError::conflict_coded(
            "payment_intent_expired",
            "payment intent has expired and cannot be settled",
            Some(json!({ "intent_id": intent.id, "receipt_id": receipt_id })),
        ));
    }

    // Invariant 3: exact amount_minor AND currency match (prevents 1-cent / currency tampering).
    let (expected_minor, expected_currency) = extract_expected_minor_and_currency(&intent.amount)?;
    if event.amount_minor != expected_minor || !event.currency.eq_ignore_ascii_case(&expected_currency) {
        let receipt_id = insert_receipt_idempotent(
            tx,
            workspace_id,
            project_id,
            event,
            Some(intent.id),
            "rejected_mismatch",
            json!({
                "reason": "amount_or_currency_mismatch",
                "expected_amount_minor": expected_minor,
                "expected_currency": expected_currency,
                "verified_amount_minor": event.amount_minor,
                "verified_currency": event.currency,
                "summary": event.raw_summary,
            }),
        )
        .await?;
        guard.commit().await?;
        return Err(ApiError::conflict_coded(
            "payment_amount_mismatch",
            "verified payment amount or currency does not match payment intent",
            Some(json!({
                "intent_id": intent.id,
                "receipt_id": receipt_id,
                "expected_amount_minor": expected_minor,
                "expected_currency": expected_currency,
                "verified_amount_minor": event.amount_minor,
                "verified_currency": event.currency,
            })),
        ));
    }

    // Invariant 4: idempotent receipt insert + atomic state transition of `form_payment_intents`.
    let (receipt_status, next_intent_status) = match event.outcome {
        PaymentWebhookOutcome::Succeeded => ("settled", "succeeded"),
        PaymentWebhookOutcome::Failed => ("failed", "failed"),
    };

    let inserted_receipt = insert_receipt_idempotent(
        tx,
        workspace_id,
        project_id,
        event,
        Some(intent.id),
        receipt_status,
        json!({
            "expected_amount_minor": expected_minor,
            "expected_currency": expected_currency,
            "summary": event.raw_summary,
        }),
    )
    .await?;

    let Some(receipt_id) = inserted_receipt else {
        // Concurrent duplicate webhook inserted the receipt between our check and insert.
        let existing = load_existing_receipt(
            tx,
            workspace_id,
            project_id,
            &event.provider_key,
            &event.provider_event_id,
        )
        .await?
        .ok_or(ApiError::Internal)?;
        guard.commit().await?;
        return replay_existing_receipt(existing, event);
    };

    let updated = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_payment_intents
             SET status = $2,
                 paid_at = CASE WHEN $2 = 'succeeded' THEN clock_timestamp() ELSE paid_at END
             WHERE id = $1
               AND provider_key = $3
               AND status = 'pending'
               AND expires_at > clock_timestamp()",
            vec![
                intent.id.into(),
                next_intent_status.into(),
                event.provider_key.clone().into(),
            ],
        ))
        .await?;

    if updated.rows_affected() != 1 {
        return Err(ApiError::conflict_coded(
            "payment_intent_not_pending",
            "payment intent state changed before settlement could commit",
            Some(json!({ "intent_id": intent.id })),
        ));
    }

    guard.commit().await?;

    Ok(SettlementResult {
        status: receipt_status.to_owned(),
        idempotent: false,
        receipt_id,
        intent_id: Some(intent.id),
        provider_key: event.provider_key.clone(),
        provider_event_id: event.provider_event_id.clone(),
    })
}

fn webhook_unauthorized() -> ApiError {
    ApiError::Unauthorized("webhook verification failed".to_string())
}

/// Full inbound webhook entrypoint verifying signatures and delegating to [`settle_verified_webhook`].
///
/// Resolves enabled gateway webhook secrets for `(workspace_id, provider_key)`, binds the verified
/// config's `project_id`, and returns a uniform `401 Unauthorized` on verification or configuration
/// failure so unauthenticated callers cannot probe configured workspaces or providers.
pub async fn process_inbound_webhook(
    db: &DatabaseConnection,
    ring: &PluginSecretKeyRing,
    workspace_id: Uuid,
    raw_provider_key: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
    now_unix: i64,
) -> Result<SettlementResult, ApiError> {
    let Ok(provider_key) = normalize_provider_key(raw_provider_key) else {
        return Err(webhook_unauthorized());
    };
    if ensure_provider_enabled(&provider_key).is_err() {
        return Err(webhook_unauthorized());
    }
    let configs = load_enabled_configs_for_webhook(db, workspace_id, &provider_key).await?;
    if configs.is_empty() {
        return Err(webhook_unauthorized());
    }

    let mut verified: Option<(Uuid, VerifiedPaymentEvent)> = None;

    for cfg in &configs {
        let (Some(inst_id), Some(secret_key)) = (cfg.installation_id, cfg.webhook_secret_key.as_deref()) else {
            continue;
        };
        let Some(secret_val) = load_decrypted_secret(db, ring, workspace_id, inst_id, secret_key).await? else {
            continue;
        };
        match verify_webhook(&provider_key, headers, raw_body, secret_val.expose(), now_unix) {
            Ok(event) => {
                verified = Some((cfg.project_id, event));
                break;
            }
            Err(err) => {
                tracing::debug!(
                    workspace_id = %workspace_id,
                    project_id = %cfg.project_id,
                    provider = %provider_key,
                    %err,
                    "payment webhook candidate verification failed"
                );
            }
        }
    }

    let Some((verified_project_id, event)) = verified else {
        return Err(webhook_unauthorized());
    };

    settle_verified_webhook(db, workspace_id, verified_project_id, &event).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::extract_expected_minor_and_currency;

    #[test]
    fn extracts_minor_units_for_decimal_and_zero_decimal_currencies() {
        assert_eq!(
            extract_expected_minor_and_currency(&json!({"amount_minor": 1999, "currency": "usd"})).expect("minor"),
            (1999, "USD".to_string())
        );
        assert_eq!(
            extract_expected_minor_and_currency(&json!({"decimal": "19.99", "currency": "USD"})).expect("decimal"),
            (1999, "USD".to_string())
        );
        assert_eq!(
            extract_expected_minor_and_currency(&json!({"decimal": "1500", "currency": "JPY"})).expect("jpy"),
            (1500, "JPY".to_string())
        );
        assert_eq!(
            extract_expected_minor_and_currency(&json!({"value": "12.345", "currency": "KWD"})).expect("kwd"),
            (12345, "KWD".to_string())
        );
        // Sub-cent precision rejected for 2-decimal currency.
        assert!(extract_expected_minor_and_currency(&json!({"decimal": "19.999", "currency": "USD"})).is_err());
        // Zero / negative rejected.
        assert!(extract_expected_minor_and_currency(&json!({"amount_minor": 0, "currency": "USD"})).is_err());
    }
}
