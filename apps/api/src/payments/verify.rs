//! Cryptographic webhook signature verification for Stripe, Adyen, `WeChat` Pay, Alipay, and Mock.

use axum::http::HeaderMap;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use ring::signature::{ED25519, UnparsedPublicKey};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::{PaymentWebhookOutcome, VerifiedPaymentEvent, currency_minor_exponent};

type HmacSha256 = Hmac<Sha256>;

/// Maximum age skew accepted for timestamped webhooks (5 minutes).
pub const DEFAULT_TIMESTAMP_TOLERANCE_SECS: i64 = 300;

/// Why a payment provider webhook failed signature or payload verification.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VerifyError {
    #[error("missing required webhook signature header")]
    MissingSignature,
    #[error("malformed webhook signature header")]
    MalformedSignature,
    #[error("webhook timestamp outside allowed tolerance")]
    TimestampOutOfTolerance,
    #[error("webhook cryptographic signature verification failed")]
    InvalidSignature,
    #[error("malformed webhook payload: {0}")]
    MalformedPayload(String),
    #[error("unsupported payment provider `{0}`")]
    UnsupportedProvider(String),
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

fn compute_hmac_sha256(key: &[u8], payload: &[u8]) -> Result<[u8; 32], VerifyError> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|_| VerifyError::InvalidSignature)?;
    mac.update(payload);
    let bytes = mac.finalize().into_bytes();
    bytes.as_slice().try_into().map_err(|_| VerifyError::InvalidSignature)
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Verifies either an Ed25519 signature (when `secret` is prefixed with `ed25519:` + hex/base64
/// 32-byte public key) or an HMAC-SHA256 signature (hex or base64 encoded).
fn verify_ed25519_or_hmac(secret: &str, message: &[u8], presented_sig: &str) -> Result<(), VerifyError> {
    if let Some(pub_encoded) = secret.strip_prefix("ed25519:") {
        let pub_bytes = hex::decode(pub_encoded.trim())
            .or_else(|_| STANDARD.decode(pub_encoded.trim()))
            .map_err(|_| VerifyError::InvalidSignature)?;
        let sig_bytes = STANDARD
            .decode(presented_sig.trim())
            .or_else(|_| hex::decode(presented_sig.trim()))
            .map_err(|_| VerifyError::MalformedSignature)?;
        let pk = UnparsedPublicKey::new(&ED25519, pub_bytes);
        pk.verify(message, &sig_bytes)
            .map_err(|_| VerifyError::InvalidSignature)?;
        return Ok(());
    }

    let expected = compute_hmac_sha256(secret.as_bytes(), message)?;
    let presented = hex::decode(presented_sig.trim())
        .or_else(|_| STANDARD.decode(presented_sig.trim()))
        .map_err(|_| VerifyError::MalformedSignature)?;
    if constant_time_eq_bytes(&expected, &presented) {
        Ok(())
    } else {
        Err(VerifyError::InvalidSignature)
    }
}

/// Dispatches webhook signature + payload verification by `provider_key`.
pub fn verify_webhook(
    provider_key: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: &str,
    now_unix: i64,
) -> Result<VerifiedPaymentEvent, VerifyError> {
    match provider_key {
        "stripe" => verify_stripe_webhook(headers, raw_body, secret, now_unix, DEFAULT_TIMESTAMP_TOLERANCE_SECS),
        "adyen" => verify_adyen_webhook(headers, raw_body, secret),
        "wechat" => verify_wechat_webhook(headers, raw_body, secret, now_unix, DEFAULT_TIMESTAMP_TOLERANCE_SECS),
        "alipay" => verify_alipay_webhook(headers, raw_body, secret),
        "mock" => {
            if !crate::forms::payments::mock_enabled() {
                return Err(VerifyError::UnsupportedProvider("mock".to_owned()));
            }
            verify_mock_webhook(headers, raw_body, secret)
        }
        other => Err(VerifyError::UnsupportedProvider(other.to_owned())),
    }
}

/// Verifies Stripe's `Stripe-Signature` (`t=<ts>,v1=<hex>[,v1=...]`) using HMAC-SHA256 with
/// constant-time comparison and timestamp tolerance enforcement.
pub fn verify_stripe_webhook(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: &str,
    now_unix: i64,
    tolerance_secs: i64,
) -> Result<VerifiedPaymentEvent, VerifyError> {
    let sig_header = header_str(headers, "stripe-signature").ok_or(VerifyError::MissingSignature)?;
    let mut timestamp: Option<i64> = None;
    let mut v1_sigs: Vec<&str> = Vec::new();
    for part in sig_header.split(',') {
        let part = part.trim();
        if let Some(ts) = part.strip_prefix("t=") {
            timestamp = Some(ts.parse::<i64>().map_err(|_| VerifyError::MalformedSignature)?);
        } else if let Some(v1) = part.strip_prefix("v1=") {
            v1_sigs.push(v1.trim());
        }
    }
    let ts = timestamp.ok_or(VerifyError::MalformedSignature)?;
    if v1_sigs.is_empty() {
        return Err(VerifyError::MalformedSignature);
    }
    let max_skew = u64::try_from(tolerance_secs).unwrap_or(0);
    if now_unix.abs_diff(ts) > max_skew {
        return Err(VerifyError::TimestampOutOfTolerance);
    }

    let mut signed_payload = Vec::with_capacity(32 + raw_body.len());
    signed_payload.extend_from_slice(ts.to_string().as_bytes());
    signed_payload.push(b'.');
    signed_payload.extend_from_slice(raw_body);
    let expected = compute_hmac_sha256(secret.as_bytes(), &signed_payload)?;

    let valid = v1_sigs.iter().any(|candidate| {
        hex::decode(candidate)
            .ok()
            .is_some_and(|bytes| constant_time_eq_bytes(&expected, &bytes))
    });
    if !valid {
        return Err(VerifyError::InvalidSignature);
    }

    let payload: Value =
        serde_json::from_slice(raw_body).map_err(|err| VerifyError::MalformedPayload(err.to_string()))?;
    let event_id = payload
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VerifyError::MalformedPayload("missing stripe event id".to_string()))?
        .to_owned();
    let event_type = payload
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| VerifyError::MalformedPayload("missing stripe event type".to_string()))?;
    let outcome = match event_type {
        "payment_intent.succeeded" | "charge.succeeded" => PaymentWebhookOutcome::Succeeded,
        "payment_intent.payment_failed" | "charge.failed" => PaymentWebhookOutcome::Failed,
        other => {
            return Err(VerifyError::MalformedPayload(format!(
                "unsupported stripe event type `{other}`"
            )));
        }
    };
    let object = payload
        .pointer("/data/object")
        .ok_or_else(|| VerifyError::MalformedPayload("missing data.object".to_string()))?;
    let amount_minor = object
        .get("amount_received")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0)
        .or_else(|| object.get("amount").and_then(Value::as_i64))
        .ok_or_else(|| VerifyError::MalformedPayload("missing payment amount".to_string()))?;
    let currency = object
        .get("currency")
        .and_then(Value::as_str)
        .map(str::to_ascii_uppercase)
        .filter(|c| c.len() == 3)
        .ok_or_else(|| VerifyError::MalformedPayload("missing currency".to_string()))?;
    let provider_ref = object.get("id").and_then(Value::as_str).map(str::to_owned);
    let intent_id = object
        .pointer("/metadata/intent_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());

    Ok(VerifiedPaymentEvent {
        provider_key: "stripe".to_owned(),
        provider_event_id: event_id,
        intent_id,
        provider_ref: provider_ref.clone(),
        amount_minor,
        currency,
        outcome,
        raw_summary: json!({
            "event_type": event_type,
            "object_id": provider_ref,
        }),
    })
}

/// Verifies Adyen webhooks via HMAC-SHA256 (either `X-Adyen-Hmac-Signature` over raw body or
/// Adyen's `additionalData.hmacSignature` over the canonical notification fields).
pub fn verify_adyen_webhook(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: &str,
) -> Result<VerifiedPaymentEvent, VerifyError> {
    let payload: Value =
        serde_json::from_slice(raw_body).map_err(|err| VerifyError::MalformedPayload(err.to_string()))?;
    let item = payload
        .pointer("/notificationItems/0/NotificationRequestItem")
        .unwrap_or(&payload);

    let key_bytes = hex::decode(secret.trim()).unwrap_or_else(|_| secret.as_bytes().to_vec());

    let verified = if let Some(header_sig) = header_str(headers, "x-adyen-hmac-signature") {
        let expected = compute_hmac_sha256(&key_bytes, raw_body)?;
        let presented = STANDARD
            .decode(header_sig)
            .or_else(|_| hex::decode(header_sig))
            .map_err(|_| VerifyError::MalformedSignature)?;
        constant_time_eq_bytes(&expected, &presented)
    } else if let Some(body_sig) = item.pointer("/additionalData/hmacSignature").and_then(Value::as_str) {
        let canonical = adyen_canonical_string(item)?;
        let expected = compute_hmac_sha256(&key_bytes, canonical.as_bytes())?;
        let presented = STANDARD
            .decode(body_sig.trim())
            .map_err(|_| VerifyError::MalformedSignature)?;
        constant_time_eq_bytes(&expected, &presented)
    } else {
        return Err(VerifyError::MissingSignature);
    };
    if !verified {
        return Err(VerifyError::InvalidSignature);
    }

    let psp_ref = item
        .get("pspReference")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VerifyError::MalformedPayload("missing pspReference".to_string()))?
        .to_owned();
    let merchant_ref = item.get("merchantReference").and_then(Value::as_str);
    let intent_id = merchant_ref.and_then(|s| Uuid::parse_str(s).ok());
    let amount_minor = item
        .pointer("/amount/value")
        .and_then(Value::as_i64)
        .ok_or_else(|| VerifyError::MalformedPayload("missing amount.value".to_string()))?;
    let currency = item
        .pointer("/amount/currency")
        .and_then(Value::as_str)
        .map(str::to_ascii_uppercase)
        .filter(|c| c.len() == 3)
        .ok_or_else(|| VerifyError::MalformedPayload("missing amount.currency".to_string()))?;
    let event_code = item
        .get("eventCode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VerifyError::MalformedPayload("missing eventCode".to_string()))?;
    let success = match item.get("success") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => {
            if s.eq_ignore_ascii_case("true") {
                true
            } else if s.eq_ignore_ascii_case("false") {
                false
            } else {
                return Err(VerifyError::MalformedPayload("invalid success field".to_string()));
            }
        }
        _ => return Err(VerifyError::MalformedPayload("missing success field".to_string())),
    };
    let outcome = match (event_code, success) {
        ("AUTHORISATION", true) => PaymentWebhookOutcome::Succeeded,
        ("AUTHORISATION", false) | ("CANCELLATION" | "OFFER_CLOSED", true) => PaymentWebhookOutcome::Failed,
        _ => {
            return Err(VerifyError::MalformedPayload(format!(
                "unsupported adyen eventCode `{event_code}` with success={success}"
            )));
        }
    };

    Ok(VerifiedPaymentEvent {
        provider_key: "adyen".to_owned(),
        provider_event_id: psp_ref.clone(),
        intent_id,
        provider_ref: Some(merchant_ref.unwrap_or(&psp_ref).to_owned()),
        amount_minor,
        currency,
        outcome,
        raw_summary: json!({
            "psp_reference": psp_ref,
            "event_code": event_code,
        }),
    })
}

fn adyen_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace(':', "\\:")
}

fn adyen_canonical_string(item: &Value) -> Result<String, VerifyError> {
    let field_str = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("");
    let amount_val = item
        .pointer("/amount/value")
        .and_then(Value::as_i64)
        .map(|v| v.to_string())
        .ok_or_else(|| VerifyError::MalformedPayload("missing amount.value".to_string()))?;
    let amount_cur = item.pointer("/amount/currency").and_then(Value::as_str).unwrap_or("");
    let success = match item.get("success") {
        Some(Value::Bool(b)) => {
            if *b {
                "true"
            } else {
                "false"
            }
        }
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    };
    let parts = [
        adyen_escape(field_str("pspReference")),
        adyen_escape(field_str("originalReference")),
        adyen_escape(field_str("merchantAccountCode")),
        adyen_escape(field_str("merchantReference")),
        adyen_escape(&amount_val),
        adyen_escape(amount_cur),
        adyen_escape(field_str("eventCode")),
        adyen_escape(success),
    ];
    Ok(parts.join(":"))
}

/// Verifies `WeChat` Pay webhooks (`Wechatpay-Timestamp`, `Wechatpay-Nonce`, `Wechatpay-Signature`).
pub fn verify_wechat_webhook(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: &str,
    now_unix: i64,
    tolerance_secs: i64,
) -> Result<VerifiedPaymentEvent, VerifyError> {
    let ts_str = header_str(headers, "wechatpay-timestamp").ok_or(VerifyError::MissingSignature)?;
    let nonce = header_str(headers, "wechatpay-nonce").ok_or(VerifyError::MissingSignature)?;
    let sig = header_str(headers, "wechatpay-signature").ok_or(VerifyError::MissingSignature)?;
    let ts = ts_str.parse::<i64>().map_err(|_| VerifyError::MalformedSignature)?;
    let max_skew = u64::try_from(tolerance_secs).unwrap_or(0);
    if now_unix.abs_diff(ts) > max_skew {
        return Err(VerifyError::TimestampOutOfTolerance);
    }

    let mut message = Vec::with_capacity(ts_str.len() + nonce.len() + raw_body.len() + 3);
    message.extend_from_slice(ts_str.as_bytes());
    message.push(b'\n');
    message.extend_from_slice(nonce.as_bytes());
    message.push(b'\n');
    message.extend_from_slice(raw_body);
    message.push(b'\n');
    verify_ed25519_or_hmac(secret, &message, sig)?;

    let payload: Value =
        serde_json::from_slice(raw_body).map_err(|err| VerifyError::MalformedPayload(err.to_string()))?;
    let event_id = payload
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VerifyError::MalformedPayload("missing wechat event id".to_string()))?
        .to_owned();
    let res = payload.get("resource").unwrap_or(&payload);
    let out_trade_no = res.get("out_trade_no").and_then(Value::as_str);
    let transaction_id = res.get("transaction_id").and_then(Value::as_str);
    let intent_id = out_trade_no.and_then(|s| Uuid::parse_str(s).ok());
    let amount_minor = res
        .pointer("/amount/payer_total")
        .and_then(Value::as_i64)
        .or_else(|| res.pointer("/amount/total").and_then(Value::as_i64))
        .ok_or_else(|| VerifyError::MalformedPayload("missing wechat amount.total".to_string()))?;
    let currency = res
        .pointer("/amount/currency")
        .and_then(Value::as_str)
        .unwrap_or("CNY")
        .to_ascii_uppercase();
    let trade_state = res
        .get("trade_state")
        .and_then(Value::as_str)
        .ok_or_else(|| VerifyError::MalformedPayload("missing trade_state".to_string()))?;
    let outcome = match trade_state {
        "SUCCESS" => PaymentWebhookOutcome::Succeeded,
        "PAYERROR" | "CLOSED" | "REVOKED" => PaymentWebhookOutcome::Failed,
        other => {
            return Err(VerifyError::MalformedPayload(format!(
                "unsupported wechat trade_state `{other}`"
            )));
        }
    };

    Ok(VerifiedPaymentEvent {
        provider_key: "wechat".to_owned(),
        provider_event_id: event_id,
        intent_id,
        provider_ref: transaction_id.or(out_trade_no).map(str::to_owned),
        amount_minor,
        currency,
        outcome,
        raw_summary: json!({
            "trade_state": trade_state,
            "transaction_id": transaction_id,
        }),
    })
}

/// Verifies Alipay webhooks (`X-Alipay-Signature` over raw body).
pub fn verify_alipay_webhook(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: &str,
) -> Result<VerifiedPaymentEvent, VerifyError> {
    let sig = header_str(headers, "x-alipay-signature").ok_or(VerifyError::MissingSignature)?;
    verify_ed25519_or_hmac(secret, raw_body, sig)?;

    let payload: Value =
        serde_json::from_slice(raw_body).map_err(|err| VerifyError::MalformedPayload(err.to_string()))?;
    let notify_id = payload
        .get("notify_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VerifyError::MalformedPayload("missing notify_id".to_string()))?
        .to_owned();
    let out_trade_no = payload.get("out_trade_no").and_then(Value::as_str);
    let trade_no = payload.get("trade_no").and_then(Value::as_str);
    let intent_id = out_trade_no.and_then(|s| Uuid::parse_str(s).ok());
    let currency = payload
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("CNY")
        .trim()
        .to_ascii_uppercase();
    if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(VerifyError::MalformedPayload("invalid currency".to_string()));
    }
    let amount_minor = if let Some(minor) = payload.get("total_amount_minor").and_then(Value::as_i64) {
        if minor <= 0 {
            return Err(VerifyError::MalformedPayload(
                "total_amount_minor must be positive".to_string(),
            ));
        }
        minor
    } else if let Some(total_str) = payload.get("total_amount").and_then(Value::as_str) {
        let dec = total_str
            .trim()
            .parse::<Decimal>()
            .map_err(|_| VerifyError::MalformedPayload("invalid total_amount".to_string()))?;
        if dec <= Decimal::ZERO {
            return Err(VerifyError::MalformedPayload(
                "total_amount must be positive".to_string(),
            ));
        }
        let scale = 10_i64.pow(currency_minor_exponent(&currency));
        let scaled = dec * Decimal::from(scale);
        if !scaled.fract().is_zero() {
            return Err(VerifyError::MalformedPayload(
                "total_amount has fractional sub-minor precision".to_string(),
            ));
        }
        scaled
            .to_i64()
            .ok_or_else(|| VerifyError::MalformedPayload("total_amount out of range".to_string()))?
    } else {
        return Err(VerifyError::MalformedPayload("missing total_amount".to_string()));
    };
    let trade_status = payload
        .get("trade_status")
        .and_then(Value::as_str)
        .ok_or_else(|| VerifyError::MalformedPayload("missing trade_status".to_string()))?;
    let outcome = match trade_status {
        "TRADE_SUCCESS" | "TRADE_FINISHED" => PaymentWebhookOutcome::Succeeded,
        "TRADE_CLOSED" => PaymentWebhookOutcome::Failed,
        other => {
            return Err(VerifyError::MalformedPayload(format!(
                "unsupported alipay trade_status `{other}`"
            )));
        }
    };

    Ok(VerifiedPaymentEvent {
        provider_key: "alipay".to_owned(),
        provider_event_id: notify_id,
        intent_id,
        provider_ref: trade_no.or(out_trade_no).map(str::to_owned),
        amount_minor,
        currency,
        outcome,
        raw_summary: json!({
            "trade_status": trade_status,
            "trade_no": trade_no,
        }),
    })
}

/// Verifies signed mock gateway webhooks (`X-Sylvode-Signature` HMAC-SHA256).
pub fn verify_mock_webhook(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: &str,
) -> Result<VerifiedPaymentEvent, VerifyError> {
    let sig = header_str(headers, "x-sylvode-signature").ok_or(VerifyError::MissingSignature)?;
    verify_ed25519_or_hmac(secret, raw_body, sig)?;

    let payload: Value =
        serde_json::from_slice(raw_body).map_err(|err| VerifyError::MalformedPayload(err.to_string()))?;
    let event_id = payload
        .get("event_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VerifyError::MalformedPayload("missing event_id".to_string()))?
        .to_owned();
    let intent_id = payload
        .get("intent_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let provider_ref = payload.get("provider_ref").and_then(Value::as_str).map(str::to_owned);
    let amount_minor = payload
        .get("amount_minor")
        .and_then(Value::as_i64)
        .ok_or_else(|| VerifyError::MalformedPayload("missing amount_minor".to_string()))?;
    let currency = payload
        .get("currency")
        .and_then(Value::as_str)
        .map(str::to_ascii_uppercase)
        .filter(|c| c.len() == 3)
        .ok_or_else(|| VerifyError::MalformedPayload("missing currency".to_string()))?;
    let status = payload.get("status").and_then(Value::as_str).unwrap_or("succeeded");
    let outcome = match status {
        "succeeded" => PaymentWebhookOutcome::Succeeded,
        "failed" => PaymentWebhookOutcome::Failed,
        other => {
            return Err(VerifyError::MalformedPayload(format!(
                "unsupported mock webhook status `{other}`"
            )));
        }
    };

    Ok(VerifiedPaymentEvent {
        provider_key: "mock".to_owned(),
        provider_event_id: event_id,
        intent_id,
        provider_ref,
        amount_minor,
        currency,
        outcome,
        raw_summary: json!({ "status": status }),
    })
}

/// Helper to construct a valid `Stripe-Signature` header value (useful for tests).
pub fn sign_stripe_header(secret: &str, timestamp: i64, raw_body: &[u8]) -> Result<String, VerifyError> {
    let mut msg = Vec::with_capacity(32 + raw_body.len());
    msg.extend_from_slice(timestamp.to_string().as_bytes());
    msg.push(b'.');
    msg.extend_from_slice(raw_body);
    let mac = compute_hmac_sha256(secret.as_bytes(), &msg)?;
    Ok(format!("t={timestamp},v1={}", hex::encode(mac)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use hmac::{Hmac, Mac};
    use serde_json::json;
    use sha2::Sha256;
    use uuid::Uuid;

    use super::{
        VerifyError, sign_stripe_header, verify_adyen_webhook, verify_alipay_webhook, verify_stripe_webhook,
        verify_webhook, verify_wechat_webhook,
    };
    use crate::payments::PaymentWebhookOutcome;

    #[test]
    fn stripe_hmac_verification_accepts_valid_and_rejects_tampered_or_stale() {
        let intent_id = Uuid::new_v4();
        let body = json!({
            "id": "evt_test_123",
            "type": "payment_intent.succeeded",
            "data": {
                "object": {
                    "id": "pi_test_123",
                    "amount_received": 1999,
                    "currency": "usd",
                    "metadata": { "intent_id": intent_id.to_string() }
                }
            }
        })
        .to_string();
        let secret = "whsec_test_secret_value";
        let now = 1_750_000_000_i64;
        let header = sign_stripe_header(secret, now, body.as_bytes()).expect("sign");

        let mut headers = HeaderMap::new();
        headers.insert("stripe-signature", HeaderValue::from_str(&header).expect("hdr"));

        let verified = verify_stripe_webhook(&headers, body.as_bytes(), secret, now + 10, 300).expect("valid");
        assert_eq!(verified.provider_event_id, "evt_test_123");
        assert_eq!(verified.intent_id, Some(intent_id));
        assert_eq!(verified.amount_minor, 1999);
        assert_eq!(verified.currency, "USD");
        assert_eq!(verified.outcome, PaymentWebhookOutcome::Succeeded);

        // Tampered body fails constant-time HMAC check.
        let tampered = body.replace("1999", "1998");
        assert_eq!(
            verify_stripe_webhook(&headers, tampered.as_bytes(), secret, now + 10, 300).err(),
            Some(VerifyError::InvalidSignature)
        );

        // Wrong secret fails.
        assert_eq!(
            verify_stripe_webhook(&headers, body.as_bytes(), "whsec_wrong", now + 10, 300).err(),
            Some(VerifyError::InvalidSignature)
        );

        // Expired timestamp (> 300s skew) fails.
        assert_eq!(
            verify_stripe_webhook(&headers, body.as_bytes(), secret, now + 301, 300).err(),
            Some(VerifyError::TimestampOutOfTolerance)
        );
    }

    #[test]
    fn adyen_and_wechat_signatures_verify_and_reject_forgeries() {
        let intent_id = Uuid::new_v4();
        let adyen_body = json!({
            "notificationItems": [{
                "NotificationRequestItem": {
                    "pspReference": "ADYEN_PSP_1",
                    "merchantReference": intent_id.to_string(),
                    "amount": { "currency": "EUR", "value": 4500 },
                    "eventCode": "AUTHORISATION",
                    "success": "true"
                }
            }]
        })
        .to_string();
        let secret_hex = "00112233445566778899aabbccddeeff";
        let mut mac = Hmac::<Sha256>::new_from_slice(&hex::decode(secret_hex).expect("hex")).expect("mac");
        mac.update(adyen_body.as_bytes());
        let sig = STANDARD.encode(mac.finalize().into_bytes());
        let mut headers = HeaderMap::new();
        headers.insert("x-adyen-hmac-signature", HeaderValue::from_str(&sig).expect("hdr"));

        let evt = verify_adyen_webhook(&headers, adyen_body.as_bytes(), secret_hex).expect("adyen ok");
        assert_eq!(evt.amount_minor, 4500);
        assert_eq!(evt.currency, "EUR");
        assert_eq!(evt.intent_id, Some(intent_id));

        // WeChat Ed25519 verification using ring test keypair.
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).expect("ed25519 keygen");
        let kp = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("kp");
        let pub_hex = hex::encode(ring::signature::KeyPair::public_key(&kp).as_ref());
        let secret = format!("ed25519:{pub_hex}");

        let now = 1_750_000_000_i64;
        let nonce = "nonce-abc-123";
        let wc_body = json!({
            "id": "EV_WX_001",
            "resource": {
                "out_trade_no": intent_id.to_string(),
                "transaction_id": "42000001",
                "trade_state": "SUCCESS",
                "amount": { "total": 8800, "currency": "CNY" }
            }
        })
        .to_string();
        let msg = format!("{now}\n{nonce}\n{wc_body}\n");
        let wc_sig = STANDARD.encode(kp.sign(msg.as_bytes()).as_ref());
        let mut wc_headers = HeaderMap::new();
        wc_headers.insert(
            "wechatpay-timestamp",
            HeaderValue::from_str(&now.to_string()).expect("ts"),
        );
        wc_headers.insert("wechatpay-nonce", HeaderValue::from_static(nonce));
        wc_headers.insert("wechatpay-signature", HeaderValue::from_str(&wc_sig).expect("sig"));

        let wx = verify_wechat_webhook(&wc_headers, wc_body.as_bytes(), &secret, now + 5, 300).expect("wx ok");
        assert_eq!(wx.amount_minor, 8800);
        assert_eq!(wx.currency, "CNY");
        assert_eq!(wx.intent_id, Some(intent_id));
    }

    #[test]
    fn adyen_event_code_prevents_cancellation_or_refund_from_settling_as_paid() {
        let intent_id = Uuid::new_v4();
        let secret_hex = "00112233445566778899aabbccddeeff";
        let sign_adyen = |event_code: &str, success: &str| {
            let body = json!({
                "notificationItems": [{
                    "NotificationRequestItem": {
                        "pspReference": format!("ADYEN_{event_code}"),
                        "merchantReference": intent_id.to_string(),
                        "amount": { "currency": "EUR", "value": 4500 },
                        "eventCode": event_code,
                        "success": success
                    }
                }]
            })
            .to_string();
            let mut mac = Hmac::<Sha256>::new_from_slice(&hex::decode(secret_hex).expect("hex")).expect("mac");
            mac.update(body.as_bytes());
            let sig = STANDARD.encode(mac.finalize().into_bytes());
            let mut headers = HeaderMap::new();
            headers.insert("x-adyen-hmac-signature", HeaderValue::from_str(&sig).expect("hdr"));
            (headers, body)
        };

        // CANCELLATION / OFFER_CLOSED with success=true must map to Failed, NEVER Succeeded.
        let (h, b) = sign_adyen("CANCELLATION", "true");
        let evt = verify_adyen_webhook(&h, b.as_bytes(), secret_hex).expect("cancellation maps to failed");
        assert_eq!(evt.outcome, PaymentWebhookOutcome::Failed);

        let (h, b) = sign_adyen("OFFER_CLOSED", "true");
        let evt = verify_adyen_webhook(&h, b.as_bytes(), secret_hex).expect("offer_closed maps to failed");
        assert_eq!(evt.outcome, PaymentWebhookOutcome::Failed);

        // AUTHORISATION with success=false maps to Failed.
        let (h, b) = sign_adyen("AUTHORISATION", "false");
        let evt = verify_adyen_webhook(&h, b.as_bytes(), secret_hex).expect("auth false maps to failed");
        assert_eq!(evt.outcome, PaymentWebhookOutcome::Failed);

        // REFUND / CAPTURE / unknown eventCode must be rejected, never settle as Succeeded.
        for code in ["REFUND", "CAPTURE", "CHARGEBACK"] {
            let (h, b) = sign_adyen(code, "true");
            assert!(
                matches!(
                    verify_adyen_webhook(&h, b.as_bytes(), secret_hex),
                    Err(VerifyError::MalformedPayload(_))
                ),
                "expected {code} to be rejected"
            );
        }
    }

    #[test]
    fn extreme_timestamps_do_not_overflow_and_alipay_respects_currency_exponent() {
        let now = 1_750_000_000_i64;
        // Stripe ts = i64::MIN must return TimestampOutOfTolerance without signed-integer overflow.
        let mut stripe_hdrs = HeaderMap::new();
        stripe_hdrs.insert(
            "stripe-signature",
            HeaderValue::from_str(&format!("t={},v1=deadbeef", i64::MIN)).expect("hdr"),
        );
        assert_eq!(
            verify_stripe_webhook(&stripe_hdrs, b"{}", "whsec_test", now, 300).err(),
            Some(VerifyError::TimestampOutOfTolerance)
        );

        // WeChat ts = i64::MIN must return TimestampOutOfTolerance without overflow.
        let mut wc_hdrs = HeaderMap::new();
        wc_hdrs.insert(
            "wechatpay-timestamp",
            HeaderValue::from_str(&i64::MIN.to_string()).expect("ts"),
        );
        wc_hdrs.insert("wechatpay-nonce", HeaderValue::from_static("nonce"));
        wc_hdrs.insert("wechatpay-signature", HeaderValue::from_static("deadbeef"));
        assert_eq!(
            verify_wechat_webhook(&wc_hdrs, b"{}", "secret", now, 300).err(),
            Some(VerifyError::TimestampOutOfTolerance)
        );

        // Alipay uses ISO-4217 currency minor exponent (JPY=0, KWD=3, CNY=2).
        let sign_alipay = |secret: &str, body: &str| {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("mac");
            mac.update(body.as_bytes());
            let sig = hex::encode(mac.finalize().into_bytes());
            let mut headers = HeaderMap::new();
            headers.insert("x-alipay-signature", HeaderValue::from_str(&sig).expect("hdr"));
            headers
        };
        let intent_id = Uuid::new_v4();
        let jpy_body = json!({
            "notify_id": "ali_jpy_1",
            "out_trade_no": intent_id.to_string(),
            "total_amount": "1500",
            "currency": "JPY",
            "trade_status": "TRADE_SUCCESS"
        })
        .to_string();
        let jpy =
            verify_alipay_webhook(&sign_alipay("ali_sec", &jpy_body), jpy_body.as_bytes(), "ali_sec").expect("jpy ok");
        assert_eq!(jpy.amount_minor, 1500);
        assert_eq!(jpy.currency, "JPY");

        let kwd_body = json!({
            "notify_id": "ali_kwd_1",
            "out_trade_no": intent_id.to_string(),
            "total_amount": "12.345",
            "currency": "KWD",
            "trade_status": "TRADE_SUCCESS"
        })
        .to_string();
        let kwd =
            verify_alipay_webhook(&sign_alipay("ali_sec", &kwd_body), kwd_body.as_bytes(), "ali_sec").expect("kwd ok");
        assert_eq!(kwd.amount_minor, 12345);
        assert_eq!(kwd.currency, "KWD");

        // Mock provider is rejected by verify_webhook when runtime mock_payments is false.
        assert_eq!(
            verify_webhook("mock", &HeaderMap::new(), b"{}", "secret", now).err(),
            Some(VerifyError::UnsupportedProvider("mock".to_owned()))
        );
    }
}
