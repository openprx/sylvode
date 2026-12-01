//! `requestState`: the sealed continuation of an `input_required` result.
//!
//! The payload binds the state to the principal, the method, the registry tool and a digest of the
//! arguments of the call that produced it, so a state is useless for any other call. Nothing is kept
//! on the server.

use crate::sealed::{KeyRing, OpenError, Purpose, now_ms};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The longest state the server emits.
pub const MAX_EMITTED_LEN: usize = 1_536;
pub const TTL_CONFIRM_MS: u64 = 600_000;
pub const TTL_FIELDS_MS: u64 = 900_000;
pub const TTL_SECRET_MS: u64 = 1_800_000;
const METHOD: &str = "tools/call";

/// What the state continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Confirm,
    Fields,
    Secret,
    Approval,
}

impl Reason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::Fields => "fields",
            Self::Secret => "secret",
            Self::Approval => "approval",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "confirm" => Some(Self::Confirm),
            "fields" => Some(Self::Fields),
            "secret" => Some(Self::Secret),
            "approval" => Some(Self::Approval),
            _ => None,
        }
    }
}

/// What a state is bound to.
#[derive(Debug, Clone, Copy)]
pub struct Binding<'a> {
    pub principal: &'a str,
    /// The registry tool, after wrapper resolution.
    pub tool: &'a str,
    pub arguments: &'a Value,
}

#[derive(Serialize, Deserialize)]
struct Payload {
    v: u8,
    p: String,
    m: String,
    t: String,
    a: String,
    r: String,
    #[serde(default)]
    d: Value,
    i: u64,
    e: u64,
}

/// Base64url SHA-256 of the serialised arguments. The workspace builds `serde_json` without
/// `preserve_order`, so object keys serialise sorted and a reordering does not change the digest.
pub fn arguments_digest(arguments: &Value) -> String {
    let bytes = serde_json::to_vec(arguments).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(Sha256::digest(bytes))
}

/// Seals a state of `reason` carrying `data`, valid for `ttl_ms`. `None` when it cannot be sealed or
/// would exceed [`MAX_EMITTED_LEN`].
pub fn issue(ring: &KeyRing, binding: &Binding<'_>, reason: Reason, data: Value, ttl_ms: u64) -> Option<String> {
    let now = now_ms();
    let payload = Payload {
        v: 1,
        p: binding.principal.to_string(),
        m: METHOD.to_string(),
        t: binding.tool.to_string(),
        a: arguments_digest(binding.arguments),
        r: reason.as_str().to_string(),
        d: data,
        i: now,
        e: now.saturating_add(ttl_ms),
    };
    let bytes = serde_json::to_vec(&payload).ok()?;
    let sealed = ring.seal(Purpose::RequestState, &bytes).ok()?;
    (sealed.len() <= MAX_EMITTED_LEN).then_some(sealed)
}

/// An opened, bound and unexpired state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub reason: Reason,
    pub data: Value,
}

/// The verdict on a presented state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    Valid(Verified),
    /// Opened and bound to this call, but past its expiry: the person is asked again.
    Expired(Verified),
    /// Anything else; the code is for the log.
    Invalid(&'static str),
}

/// Checks a presented state in the order the contract fixes: shape and key, authentication, binding,
/// then expiry.
pub fn check(ring: &KeyRing, binding: &Binding<'_>, presented: &str) -> Checked {
    let opened = match ring.open(Purpose::RequestState, presented) {
        Ok(bytes) => bytes,
        Err(error) => return Checked::Invalid(error.code()),
    };
    let Ok(payload) = serde_json::from_slice::<Payload>(&opened) else {
        return Checked::Invalid(OpenError::Invalid.code());
    };
    let bound = payload.v == 1
        && payload.p == binding.principal
        && payload.m == METHOD
        && payload.t == binding.tool
        && payload.a == arguments_digest(binding.arguments);
    let Some(reason) = Reason::parse(&payload.r).filter(|_| bound) else {
        return Checked::Invalid("binding");
    };
    let expired = payload.e <= now_ms();
    let verified = Verified {
        reason,
        data: payload.d,
    };
    if expired {
        Checked::Expired(verified)
    } else {
        Checked::Valid(verified)
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ring() -> KeyRing {
        KeyRing::ephemeral().expect("ring")
    }

    fn binding<'a>(principal: &'a str, tool: &'a str, arguments: &'a Value) -> Binding<'a> {
        Binding {
            principal,
            tool,
            arguments,
        }
    }

    #[test]
    fn a_state_opens_only_for_the_same_principal_tool_and_arguments() {
        let ring = ring();
        let args = json!({"work_item_id": "a", "b": 1});
        let state = issue(
            &ring,
            &binding("b:1", "work_items.delete", &args),
            Reason::Confirm,
            json!({"x": 1}),
            TTL_CONFIRM_MS,
        )
        .expect("state");
        assert!(state.starts_with("svs1."));
        assert!(state.len() <= MAX_EMITTED_LEN);
        let same = check(&ring, &binding("b:1", "work_items.delete", &args), &state);
        assert_eq!(
            same,
            Checked::Valid(Verified {
                reason: Reason::Confirm,
                data: json!({"x": 1})
            })
        );
        let other_args = json!({"work_item_id": "b", "b": 1});
        for (principal, tool, arguments) in [
            ("b:2", "work_items.delete", &args),
            ("b:1", "comments.delete", &args),
            ("b:1", "work_items.delete", &other_args),
        ] {
            assert_eq!(
                check(&ring, &binding(principal, tool, arguments), &state),
                Checked::Invalid("binding"),
                "{principal} {tool}"
            );
        }
    }

    #[test]
    fn the_argument_digest_ignores_key_order() {
        let a: Value = serde_json::from_str(r#"{"a":1,"b":{"x":1,"y":2}}"#).expect("json");
        let b: Value = serde_json::from_str(r#"{"b":{"y":2,"x":1},"a":1}"#).expect("json");
        assert_eq!(arguments_digest(&a), arguments_digest(&b));
        assert_ne!(arguments_digest(&a), arguments_digest(&json!({"a": 2})));
    }

    #[test]
    fn an_expired_state_is_reported_as_expired_after_the_binding_check() {
        let ring = ring();
        let args = json!({});
        let state = issue(&ring, &binding("b:1", "t.x", &args), Reason::Fields, json!(null), 0).expect("state");
        assert!(matches!(
            check(&ring, &binding("b:1", "t.x", &args), &state),
            Checked::Expired(_)
        ));
        assert_eq!(
            check(&ring, &binding("b:2", "t.x", &args), &state),
            Checked::Invalid("binding")
        );
    }

    #[test]
    fn garbage_and_foreign_states_are_invalid() {
        let ring = ring();
        let args = json!({});
        let binding = binding("b:1", "t.x", &args);
        assert_eq!(check(&ring, &binding, "nonsense"), Checked::Invalid("malformed"));
        let other = KeyRing::ephemeral().expect("ring");
        let foreign = issue(&other, &binding, Reason::Secret, json!(null), TTL_SECRET_MS).expect("state");
        assert_eq!(check(&ring, &binding, &foreign), Checked::Invalid("invalid"));
    }

    #[test]
    fn an_oversized_payload_is_not_issued() {
        let ring = ring();
        let args = json!({});
        let big = json!({"x": "y".repeat(4000)});
        assert!(issue(&ring, &binding("b:1", "t.x", &args), Reason::Fields, big, TTL_FIELDS_MS).is_none());
    }
}
