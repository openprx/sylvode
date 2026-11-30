//! `[forms.secrets]` — the key ring of the `secret` form field type.
//!
//! The section is optional. Without keys the instance has no key ring: schemas cannot add a
//! `secret` field and nothing else changes. With keys, `active_key` names the key that encrypts
//! new values; older keys stay listed until no stored value uses them.
//!
//! A key is 32 random bytes written as 64 hex characters (`openssl rand -hex 32`). The ring is
//! independent of `auth.jwt_secret`: a key equal to it is refused, and no key is derived from it.
//! Key material is a [`Secret`], so `Debug` output of the configuration never shows it, and no
//! validation message contains a value.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::raw::{Issues, is_placeholder};
use super::secret::Secret;

/// Length of one configured key in hex characters (32 bytes).
pub const SECRET_KEY_HEX_LEN: usize = 64;
/// Longest key id.
const MAX_KEY_ID_LEN: usize = 32;
/// Most keys one ring may list.
pub const MAX_SECRET_KEYS: usize = 16;

/// The validated `[forms.secrets]` section.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FormsSecretsConfig {
    /// Id of the key that encrypts new values; `Some` exactly when `keys` is not empty.
    pub active_key: Option<String>,
    /// Key id to 64 hex characters, in id order.
    pub keys: BTreeMap<String, Secret>,
    /// Accept secret values and reveals over plain HTTP (local and QA stacks only).
    pub allow_plain_http: bool,
    /// Start although stored values name a key id that is not in `keys`.
    pub allow_missing_keys: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct RawForms {
    #[serde(default)]
    pub(super) mock_payments: bool,
    #[serde(default)]
    secrets: RawFormsSecrets,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawFormsSecrets {
    active_key: Option<String>,
    allow_plain_http: Option<bool>,
    allow_missing_keys: Option<bool>,
    keys: Option<BTreeMap<String, String>>,
}

/// `^[a-z0-9][a-z0-9_-]{0,31}$`.
pub fn key_id_ok(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=MAX_KEY_ID_LEN).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Decodes 64 hex characters (either case) into 32 bytes.
pub fn decode_key_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != SECRET_KEY_HEX_LEN || !text.is_ascii() {
        return None;
    }
    let mut out = [0_u8; 32];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        let high = nibble(*pair.first()?)?;
        let low = nibble(*pair.get(1)?)?;
        *slot = (high << 4) | low;
    }
    Some(out)
}

const fn nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

impl RawForms {
    /// `jwt_secret` is the validated `auth.jwt_secret`, for the independence rule.
    pub(super) fn validate(self, jwt_secret: Option<&Secret>, issues: &mut Issues) -> FormsSecretsConfig {
        let raw = self.secrets;
        let allow_plain_http = raw.allow_plain_http.unwrap_or(false);
        let allow_missing_keys = raw.allow_missing_keys.unwrap_or(false);
        let raw_keys = raw.keys.unwrap_or_default();
        if raw_keys.len() > MAX_SECRET_KEYS {
            issues.push(format!("forms.secrets.keys lists more than {MAX_SECRET_KEYS} keys"));
        }

        let mut keys = BTreeMap::new();
        for (id, text) in raw_keys {
            if !key_id_ok(&id) {
                issues.push(format!(
                    "forms.secrets.keys: the key id {id} must match ^[a-z0-9][a-z0-9_-]{{0,31}}$"
                ));
                continue;
            }
            let field = format!("forms.secrets.keys.{id}");
            let text = text.trim();
            if is_placeholder(text) {
                issues.push(format!(
                    "{field} must be a concrete key, not a placeholder or an unexpanded ${{...}} template; \
                     generate one with `openssl rand -hex 32`"
                ));
                continue;
            }
            let Some(bytes) = decode_key_hex(text) else {
                issues.push(format!(
                    "{field} must be exactly {SECRET_KEY_HEX_LEN} hex characters (32 bytes); generate one with \
                     `openssl rand -hex 32`"
                ));
                continue;
            };
            if jwt_secret.is_some_and(|jwt| {
                jwt.expose().eq_ignore_ascii_case(text) || jwt.expose().as_bytes() == bytes.as_slice()
            }) {
                issues.push(format!("{field} must not equal auth.jwt_secret; keys are independent"));
                continue;
            }
            let material = text.to_ascii_lowercase();
            if let Some(other) = keys
                .iter()
                .find_map(|(other, kept): (&String, &Secret)| (kept.expose() == material.as_str()).then_some(other))
            {
                issues.push(format!(
                    "{field} has the same key material as forms.secrets.keys.{other}; each key id needs its own key"
                ));
                continue;
            }
            keys.insert(id, Secret::new(material));
        }

        let active_key = match raw.active_key.map(|id| id.trim().to_string()) {
            None if keys.is_empty() => None,
            None => {
                issues.push("forms.secrets.active_key is required when forms.secrets.keys is set");
                None
            }
            Some(id) if keys.contains_key(&id) => Some(id),
            Some(id) if keys.is_empty() => {
                issues.push(format!(
                    "forms.secrets.active_key names {id} but forms.secrets.keys has no valid key"
                ));
                None
            }
            Some(id) => {
                issues.push(format!(
                    "forms.secrets.active_key names {id}, which is not in forms.secrets.keys"
                ));
                None
            }
        };

        FormsSecretsConfig {
            active_key,
            keys,
            allow_plain_http,
            allow_missing_keys,
        }
    }
}
