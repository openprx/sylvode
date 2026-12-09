//! Short-lived HMAC-SHA256 action tokens (`sva1.<base64url_payload>.<base64url_hmac>`) for
//! Ramflux interactive card one-tap actions (`sylvode.delegated_event.v2`).
//!
//! Each token is strictly bound to `(grant_id, user_id, workspace_id, target_kind, target_id,
//! allowed_actions, exp, jti)` and signed with an HKDF-SHA256 derived key from the instance's
//! signing secret. Verification checks the signature in constant time via `ring::hmac::verify`
//! before decoding the payload.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::hkdf;
use ring::hmac;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::scopes::Scope;

/// Token prefix for v1 interactive card action tokens.
pub const ACTION_TOKEN_PREFIX: &str = "sva1";
/// Default action token lifetime in seconds (15 minutes).
pub const ACTION_TOKEN_TTL_SECS: i64 = 900;
/// Upper bound on encoded token length to reject oversized inputs early.
const MAX_ACTION_TOKEN_LEN: usize = 4096;

const HKDF_SALT: &[u8] = b"sylvode.oauth.action_token.salt.v1";
const HKDF_INFO: &[u8] = b"sylvode.oauth.action_token.hmac.v1";

/// Supported one-tap interactive card actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionKind {
    ApproveDraft,
    RejectDraft,
    TransitionRecord,
    SubmitTaskInput,
}

impl ActionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApproveDraft => "approve_draft",
            Self::RejectDraft => "reject_draft",
            Self::TransitionRecord => "transition_record",
            Self::SubmitTaskInput => "submit_task_input",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "approve_draft" => Some(Self::ApproveDraft),
            "reject_draft" => Some(Self::RejectDraft),
            "transition_record" => Some(Self::TransitionRecord),
            "submit_task_input" => Some(Self::SubmitTaskInput),
            _ => None,
        }
    }

    /// Scopes any of which authorize executing this action.
    pub const fn required_scopes(self) -> &'static [Scope] {
        match self {
            Self::ApproveDraft | Self::RejectDraft => &[Scope::ApprovalsWrite],
            Self::TransitionRecord => &[Scope::FormsWrite],
            Self::SubmitTaskInput => &[Scope::ApprovalsWrite, Scope::WorkItemsWrite],
        }
    }

    /// Expected `target_kind` claim bound in the signed action token for this action.
    pub const fn expected_target_kind(self) -> &'static str {
        match self {
            Self::ApproveDraft | Self::RejectDraft => "draft",
            Self::TransitionRecord => "form_record",
            Self::SubmitTaskInput => "ai_task",
        }
    }
}

/// Claims embedded in an `sva1` action token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionTokenClaims {
    pub grant_id: Uuid,
    pub user_id: Uuid,
    pub workspace_id: Uuid,
    pub target_kind: String,
    pub target_id: Uuid,
    pub allowed_actions: Vec<String>,
    pub exp: i64,
    pub jti: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_digest: Option<String>,
}

/// Failure reasons when minting or verifying an action token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionTokenError {
    Malformed,
    InvalidSignature,
    Expired,
    EncodingFailed,
}

/// HKDF-derived HMAC-SHA256 signing key for interactive card action tokens.
pub struct ActionTokenKey {
    hmac_key: hmac::Key,
}

impl fmt::Debug for ActionTokenKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ActionTokenKey([REDACTED])")
    }
}

struct HmacKeyLen;

impl hkdf::KeyType for HmacKeyLen {
    fn len(&self) -> usize {
        32
    }
}

impl ActionTokenKey {
    /// Derives the 32-byte HMAC-SHA256 key from the instance signing secret via HKDF-SHA256.
    pub fn derive(secret: &str) -> Option<Self> {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, HKDF_SALT);
        let prk = salt.extract(secret.as_bytes());
        let okm = prk.expand(&[HKDF_INFO], HmacKeyLen).ok()?;
        let mut raw = Zeroizing::new([0_u8; 32]);
        okm.fill(raw.as_mut_slice()).ok()?;
        Some(Self {
            hmac_key: hmac::Key::new(hmac::HMAC_SHA256, raw.as_slice()),
        })
    }

    /// Mints an `sva1.<base64url_payload>.<base64url_hmac>` token for `claims`.
    pub fn mint(&self, claims: &ActionTokenClaims) -> Result<String, ActionTokenError> {
        let payload_json = serde_json::to_vec(claims).map_err(|_| ActionTokenError::EncodingFailed)?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);
        let signing_input = format!("{ACTION_TOKEN_PREFIX}.{payload_b64}");
        let tag = hmac::sign(&self.hmac_key, signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(tag.as_ref());
        Ok(format!("{signing_input}.{sig_b64}"))
    }

    /// Verifies the constant-time HMAC-SHA256 signature, decodes claims, and checks `exp > now`.
    pub fn verify(&self, token: &str, now_unix_secs: i64) -> Result<ActionTokenClaims, ActionTokenError> {
        if token.is_empty() || token.len() > MAX_ACTION_TOKEN_LEN {
            return Err(ActionTokenError::Malformed);
        }
        let mut parts = token.split('.');
        let Some(prefix) = parts.next() else {
            return Err(ActionTokenError::Malformed);
        };
        let Some(payload_b64) = parts.next() else {
            return Err(ActionTokenError::Malformed);
        };
        let Some(sig_b64) = parts.next() else {
            return Err(ActionTokenError::Malformed);
        };
        if parts.next().is_some() || prefix != ACTION_TOKEN_PREFIX || payload_b64.is_empty() || sig_b64.is_empty() {
            return Err(ActionTokenError::Malformed);
        }
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| ActionTokenError::Malformed)?;
        let signing_input = format!("{ACTION_TOKEN_PREFIX}.{payload_b64}");
        hmac::verify(&self.hmac_key, signing_input.as_bytes(), &sig_bytes)
            .map_err(|_| ActionTokenError::InvalidSignature)?;
        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| ActionTokenError::Malformed)?;
        let claims: ActionTokenClaims =
            serde_json::from_slice(&payload_bytes).map_err(|_| ActionTokenError::Malformed)?;
        if claims.exp <= now_unix_secs {
            return Err(ActionTokenError::Expired);
        }
        Ok(claims)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn key() -> ActionTokenKey {
        ActionTokenKey::derive("stage3-action-token-test-secret-0123456789").expect("key")
    }

    fn sample_claims(exp: i64) -> ActionTokenClaims {
        ActionTokenClaims {
            grant_id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
            workspace_id: Uuid::new_v4(),
            target_kind: "draft".to_owned(),
            target_id: Uuid::new_v4(),
            allowed_actions: vec!["approve_draft".to_owned(), "reject_draft".to_owned()],
            exp,
            jti: Uuid::new_v4(),
            review_digest: None,
        }
    }

    #[test]
    fn action_token_round_trips_and_rejects_tampering_or_expiry() {
        let k = key();
        let now = 1_800_000_000_i64;
        let claims = sample_claims(now + ACTION_TOKEN_TTL_SECS);
        let token = k.mint(&claims).expect("mint");
        assert!(token.starts_with("sva1."));
        assert_eq!(token.split('.').count(), 3);
        assert_eq!(k.verify(&token, now), Ok(claims.clone()));

        // Expired token is rejected.
        assert_eq!(k.verify(&token, claims.exp), Err(ActionTokenError::Expired));
        assert_eq!(k.verify(&token, claims.exp + 1), Err(ActionTokenError::Expired));

        // Different secret fails signature check.
        let other = ActionTokenKey::derive("different-secret-abcdef0123456789").expect("other");
        assert_eq!(other.verify(&token, now), Err(ActionTokenError::InvalidSignature));

        // Tampered payload fails signature check.
        let parts: Vec<&str> = token.split('.').collect();
        let mut tampered_claims = claims;
        tampered_claims.target_id = Uuid::new_v4();
        let tampered_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&tampered_claims).unwrap());
        let tampered = format!("sva1.{tampered_payload}.{}", parts[2]);
        assert_eq!(k.verify(&tampered, now), Err(ActionTokenError::InvalidSignature));

        // Malformed forms.
        for bad in ["", "sva2.a.b", "sva1.onlytwo", "sva1.a.b.c", "sva1..b"] {
            assert_eq!(k.verify(bad, now), Err(ActionTokenError::Malformed), "{bad:?}");
        }
    }

    #[test]
    fn debug_redacts_key_material() {
        assert_eq!(format!("{:?}", key()), "ActionTokenKey([REDACTED])");
    }
}
