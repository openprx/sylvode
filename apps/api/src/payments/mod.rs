//! Real payment gateway contract, cryptographic webhook verification, and core-enforced atomic settlement.
//!
//! External payment plugins never mutate `form_payment_intents` directly. Inbound provider webhooks
//! are cryptographically verified in Rust core, then settled inside a `locks::begin` transaction
//! that locks `form_payment_intents` `FOR UPDATE` and checks state, expiry, exact amount/currency,
//! and receipt idempotency atomically.

pub mod config;
pub mod settlement;
pub mod verify;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::ApiError;

/// Supported Stage 2 payment gateway identifiers.
pub const SUPPORTED_PROVIDERS: [&str; 5] = ["stripe", "adyen", "wechat", "alipay", "mock"];

/// Validates that `provider_key` is one of the supported payment gateway keys.
pub fn normalize_provider_key(raw: &str) -> Result<String, ApiError> {
    let key = raw.trim().to_ascii_lowercase();
    if !SUPPORTED_PROVIDERS.contains(&key.as_str()) {
        return Err(ApiError::BadRequest(format!(
            "unsupported payment provider `{raw}`; expected one of stripe, adyen, wechat, alipay, mock"
        )));
    }
    Ok(key)
}

/// Ensures the requested payment provider is enabled in this server's runtime configuration.
/// In particular, `"mock"` is forbidden unless `[forms] mock_payments = true` (or test scope).
pub(crate) fn ensure_provider_enabled(provider_key: &str) -> Result<(), ApiError> {
    if provider_key == "mock" && !crate::forms::payments::mock_enabled() {
        return Err(ApiError::Coded {
            status: 422,
            code: "payment_provider_disabled",
            message: "mock payment provider is disabled on this server".to_string(),
            details: None,
        });
    }
    Ok(())
}

/// ISO-4217 minor-unit exponent (`0` for JPY/KRW/..., `3` for KWD/BHD/..., `2` default).
pub(crate) fn currency_minor_exponent(currency: &str) -> u32 {
    match currency {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "VND" | "VUV"
        | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "JOD" | "KWD" | "OMR" | "TND" => 3,
        _ => 2,
    }
}

/// Verified outcome reported by an external payment provider webhook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentWebhookOutcome {
    Succeeded,
    Failed,
}

/// Cryptographically verified payment webhook event passed into core atomic settlement.
#[derive(Debug, Clone)]
pub struct VerifiedPaymentEvent {
    pub provider_key: String,
    pub provider_event_id: String,
    pub intent_id: Option<Uuid>,
    pub provider_ref: Option<String>,
    pub amount_minor: i64,
    pub currency: String,
    pub outcome: PaymentWebhookOutcome,
    pub raw_summary: Value,
}
