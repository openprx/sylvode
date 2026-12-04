//! Encrypted per-installation plugin secrets, append-only audit trail, and deterministic leak scrubber.
//!
//! Secrets are encrypted at rest with AES-256-GCM using a data key derived from the configured
//! `[forms.secrets]` key ring via HKDF-SHA256 with domain separation `sylvode.plugin.secret.v1`.
//! Every envelope binds AAD = `(workspace_id, installation_id, secret_key, key_id)` so a ciphertext
//! copied across installations, workspaces, keys, or key ids fails to decrypt.

use std::collections::BTreeMap;
use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use platform::{
    config::{FormsSecretsConfig, decode_key_hex},
    timestamp::Timestamp,
};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::ApiError;

/// Domain-separation info for HKDF-SHA256 data key derivation.
const HKDF_INFO: &[u8] = b"sylvode.plugin.secret.v1";
/// AAD prefix separating plugin secret envelopes from any other envelope format.
const AAD_PREFIX: &[u8] = b"sylvode.plugin.secret.v1";
/// Longest secret plaintext in UTF-8 bytes (matches DB check `ciphertext <= 4096 + 16`).
pub const MAX_SECRET_BYTES: usize = 4_096;
/// AES-GCM authentication tag size in bytes.
pub const TAG_LEN: usize = 16;
/// Replacement marker emitted by [`scrub_secrets`].
pub const REDACTED_SECRET: &str = "[REDACTED_SECRET]";

/// Errors produced when sealing, opening, or configuring plugin secrets.
/// Error strings never carry key material or plaintext secret bytes.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PluginSecretError {
    #[error("the plugin secret key ring holds a malformed key")]
    BadKey,
    #[error("the plugin secret key id is not present in the key ring")]
    UnknownKey,
    #[error("a plugin secret value must be between 1 and {MAX_SECRET_BYTES} bytes")]
    BadLength,
    #[error("the system random source failed")]
    Random,
    #[error("the plugin secret envelope could not be sealed")]
    Seal,
    #[error("the plugin secret envelope could not be opened")]
    Open,
}

/// Clear-text plugin secret wiped on drop. `Debug` always emits `[redacted]`.
pub struct PluginSecretValue(Zeroizing<String>);

impl PluginSecretValue {
    /// Takes ownership of a plaintext secret string.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    /// Borrows the clear text strictly at an intentional host-side injection or scrubbing boundary.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }

    /// Byte length of the clear text.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the secret is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for PluginSecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Additional authenticated data binding a plugin secret envelope to its exact owner row.
#[derive(Clone, Copy, Debug)]
pub struct PluginSecretBinding<'a> {
    pub workspace_id: Uuid,
    pub installation_id: Uuid,
    pub secret_key: &'a str,
}

impl PluginSecretBinding<'_> {
    fn aad(&self, key_id: &str) -> Vec<u8> {
        let mut aad = Vec::with_capacity(AAD_PREFIX.len() + 2 + 32 + self.secret_key.len() + key_id.len());
        aad.extend_from_slice(AAD_PREFIX);
        aad.push(0);
        aad.extend_from_slice(self.workspace_id.as_bytes());
        aad.extend_from_slice(self.installation_id.as_bytes());
        aad.extend_from_slice(self.secret_key.as_bytes());
        aad.push(0);
        aad.extend_from_slice(key_id.as_bytes());
        aad
    }
}

/// Sealed AES-256-GCM envelope stored in `installation_secrets`.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedPluginSecret {
    pub key_id: String,
    pub nonce: [u8; NONCE_LEN],
    pub ciphertext: Vec<u8>,
}

impl fmt::Debug for SealedPluginSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedPluginSecret")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

struct DataKeyLen;

impl KeyType for DataKeyLen {
    fn len(&self) -> usize {
        32
    }
}

fn derive_plugin_data_key(ikm: &[u8; 32]) -> Result<LessSafeKey, PluginSecretError> {
    let prk = Salt::new(HKDF_SHA256, &[]).extract(ikm.as_slice());
    let mut data_key = Zeroizing::new([0_u8; 32]);
    prk.expand(&[HKDF_INFO], DataKeyLen)
        .and_then(|okm| okm.fill(data_key.as_mut_slice()))
        .map_err(|_| PluginSecretError::BadKey)?;
    let unbound = UnboundKey::new(&AES_256_GCM, data_key.as_slice()).map_err(|_| PluginSecretError::BadKey)?;
    Ok(LessSafeKey::new(unbound))
}

/// Key ring deriving domain-separated AES-256-GCM data keys for `installation_secrets`.
pub struct PluginSecretKeyRing {
    active: String,
    keys: BTreeMap<String, LessSafeKey>,
    rng: SystemRandom,
}

impl fmt::Debug for PluginSecretKeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginSecretKeyRing")
            .field("active", &self.active)
            .field("key_ids", &self.keys.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl PluginSecretKeyRing {
    /// Builds the plugin secret key ring from `[forms.secrets]`; returns `None` when unset.
    pub fn from_config(config: &FormsSecretsConfig) -> Result<Option<Self>, PluginSecretError> {
        let Some(active) = config.active_key.clone() else {
            return Ok(None);
        };
        let mut keys = BTreeMap::new();
        for (id, text) in &config.keys {
            let ikm = Zeroizing::new(decode_key_hex(text.expose()).ok_or(PluginSecretError::BadKey)?);
            keys.insert(id.clone(), derive_plugin_data_key(&ikm)?);
        }
        if !keys.contains_key(&active) {
            return Err(PluginSecretError::UnknownKey);
        }
        Ok(Some(Self {
            active,
            keys,
            rng: SystemRandom::new(),
        }))
    }

    /// Builds a single-key ring directly from a 32-byte hex string (useful for tests).
    pub fn from_hex_key(key_id: impl Into<String>, key_hex: &str) -> Result<Self, PluginSecretError> {
        let active = key_id.into();
        let ikm = Zeroizing::new(decode_key_hex(key_hex).ok_or(PluginSecretError::BadKey)?);
        let mut keys = BTreeMap::new();
        keys.insert(active.clone(), derive_plugin_data_key(&ikm)?);
        Ok(Self {
            active,
            keys,
            rng: SystemRandom::new(),
        })
    }

    /// Active key id used for new envelopes.
    #[must_use]
    pub fn active_key_id(&self) -> &str {
        &self.active
    }

    /// Whether the ring can decrypt envelopes encrypted under `key_id`.
    #[must_use]
    pub fn contains(&self, key_id: &str) -> bool {
        self.keys.contains_key(key_id)
    }

    /// Encrypts `value` under the active key using a fresh 96-bit random nonce.
    pub fn seal(
        &self,
        binding: &PluginSecretBinding<'_>,
        value: &PluginSecretValue,
    ) -> Result<SealedPluginSecret, PluginSecretError> {
        let mut nonce = [0_u8; NONCE_LEN];
        self.rng.fill(&mut nonce).map_err(|_| PluginSecretError::Random)?;
        self.seal_with_nonce(&self.active, binding, nonce, value)
    }

    fn seal_with_nonce(
        &self,
        key_id: &str,
        binding: &PluginSecretBinding<'_>,
        nonce: [u8; NONCE_LEN],
        value: &PluginSecretValue,
    ) -> Result<SealedPluginSecret, PluginSecretError> {
        if value.is_empty() || value.len() > MAX_SECRET_BYTES {
            return Err(PluginSecretError::BadLength);
        }
        let key = self.keys.get(key_id).ok_or(PluginSecretError::UnknownKey)?;
        let mut buffer = Zeroizing::new(Vec::with_capacity(value.len() + TAG_LEN));
        buffer.extend_from_slice(value.expose().as_bytes());
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(binding.aad(key_id)),
            &mut *buffer,
        )
        .map_err(|_| PluginSecretError::Seal)?;
        Ok(SealedPluginSecret {
            key_id: key_id.to_owned(),
            nonce,
            ciphertext: buffer.to_vec(),
        })
    }

    /// Opens an envelope from `installation_secrets`. Fails on tampered bytes, unknown key id, or
    /// mismatched `(workspace_id, installation_id, secret_key)` AAD.
    pub fn open(
        &self,
        binding: &PluginSecretBinding<'_>,
        key_id: &str,
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<PluginSecretValue, PluginSecretError> {
        let key = self.keys.get(key_id).ok_or(PluginSecretError::UnknownKey)?;
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| PluginSecretError::Open)?;
        let mut buffer = Zeroizing::new(ciphertext.to_vec());
        let plain = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(binding.aad(key_id)),
                &mut buffer,
            )
            .map_err(|_| PluginSecretError::Open)?;
        let text = std::str::from_utf8(plain).map_err(|_| PluginSecretError::Open)?;
        Ok(PluginSecretValue::new(text.to_owned()))
    }
}

/// Process-wide plugin secrets runtime derived from `[forms.secrets]`.
#[derive(Debug, Default)]
pub struct PluginSecretsRuntime {
    ring: Option<PluginSecretKeyRing>,
}

impl PluginSecretsRuntime {
    pub fn from_config(config: &FormsSecretsConfig) -> Result<Self, PluginSecretError> {
        Ok(Self {
            ring: PluginSecretKeyRing::from_config(config)?,
        })
    }

    #[must_use]
    pub const fn ring(&self) -> Option<&PluginSecretKeyRing> {
        self.ring.as_ref()
    }
}

/// Validates a secret key identifier (`^[a-z][a-z0-9_]{1,63}$`).
pub fn validate_secret_key(key: &str) -> Result<(), ApiError> {
    let mut chars = key.chars();
    let valid = (2..=64).contains(&key.len())
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !valid {
        return Err(ApiError::BadRequest(
            "secret_key must match ^[a-z][a-z0-9_]{1,63}$".to_string(),
        ));
    }
    Ok(())
}

fn percent_encode(bytes: &[u8], uppercase: bool, space_as_plus: bool) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(3));
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else if space_as_plus && b == b' ' {
            out.push('+');
        } else {
            use std::fmt::Write as _;
            let _ = if uppercase {
                write!(out, "%{b:02X}")
            } else {
                write!(out, "%{b:02x}")
            };
        }
    }
    out
}

fn push_base64_variants(needles: &mut Vec<String>, bytes: &[u8]) {
    needles.push(STANDARD.encode(bytes));
    needles.push(STANDARD_NO_PAD.encode(bytes));
    needles.push(URL_SAFE.encode(bytes));
    needles.push(URL_SAFE_NO_PAD.encode(bytes));
}

fn build_secret_needles(secrets: &[&str]) -> Vec<String> {
    let mut needles: Vec<String> = Vec::with_capacity(secrets.len().saturating_mul(20));
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        needles.push((*secret).to_owned());
        let bytes = secret.as_bytes();
        push_base64_variants(&mut needles, bytes);

        // HTTP Basic auth forms (`<secret>:` and `:<secret>`), whose base64 framing shifts
        // alignment / final characters for 2/3 of secret lengths.
        let basic_user = Zeroizing::new(format!("{secret}:"));
        push_base64_variants(&mut needles, basic_user.as_bytes());
        let basic_pass = Zeroizing::new(format!(":{secret}"));
        push_base64_variants(&mut needles, basic_pass.as_bytes());

        // URL percent-encoded variants (RFC 3986 + form-urlencoded, upper and lower hex).
        needles.push(percent_encode(bytes, true, false));
        needles.push(percent_encode(bytes, false, false));
        needles.push(percent_encode(bytes, true, true));
        needles.push(percent_encode(bytes, false, true));

        // JSON-escaped string form as it appears verbatim in raw JSON response bodies.
        if let Ok(json_quoted) = serde_json::to_string(secret)
            && let Some(escaped) = json_quoted.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
            && !escaped.is_empty()
        {
            needles.push(escaped.to_owned());
        }

        // Hex-encoded variants (lowercase and uppercase).
        needles.push(hex::encode(bytes));
        needles.push(hex::encode_upper(bytes));
    }
    needles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    needles.dedup();
    needles
}

/// Deterministically redacts active secret values from `text`, replacing them with `"[REDACTED_SECRET]"`.
///
/// Covers raw, standard/URL-safe base64, HTTP Basic-auth base64, URL-encoded, JSON-escaped, and hex forms.
#[must_use]
pub fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    if text.is_empty() || secrets.is_empty() {
        return text.to_owned();
    }
    let needles = build_secret_needles(secrets);
    let mut out = text.to_owned();
    for needle in &needles {
        if !needle.is_empty() && out.contains(needle.as_str()) {
            out = out.replace(needle.as_str(), REDACTED_SECRET);
        }
    }
    out
}

/// Deterministically redacts every occurrence of any active secret value (and all encoded variants)
/// directly at the byte level so non-UTF-8 binary payloads can never bypass scrubbing.
#[must_use]
pub fn scrub_secret_bytes(input: &[u8], secrets: &[&str]) -> Vec<u8> {
    if input.is_empty() || secrets.is_empty() {
        return input.to_vec();
    }
    let needles = build_secret_needles(secrets);
    let replacement = REDACTED_SECRET.as_bytes();
    let mut out = input.to_vec();
    for needle_str in &needles {
        let needle = needle_str.as_bytes();
        if needle.is_empty() || needle.len() > out.len() {
            continue;
        }
        if out.windows(needle.len()).any(|w| w == needle) {
            let mut next = Vec::with_capacity(out.len());
            let mut cursor = 0usize;
            while let Some(rest) = out.get(cursor..) {
                if let Some(rel) = rest.windows(needle.len()).position(|w| w == needle) {
                    if let Some(prefix) = rest.get(..rel) {
                        next.extend_from_slice(prefix);
                    }
                    next.extend_from_slice(replacement);
                    cursor = cursor.saturating_add(rel).saturating_add(needle.len());
                } else {
                    next.extend_from_slice(rest);
                    break;
                }
            }
            out = next;
        }
    }
    out
}

/// Recursively scrubs secret values from all string nodes and object keys inside a JSON value.
pub fn scrub_json_value(value: &mut Value, secrets: &[&str]) {
    if secrets.is_empty() {
        return;
    }
    match value {
        Value::String(text) => {
            let scrubbed = scrub_secrets(text, secrets);
            *text = scrubbed;
        }
        Value::Array(items) => {
            for item in items {
                scrub_json_value(item, secrets);
            }
        }
        Value::Object(map) => {
            let old = std::mem::take(map);
            for (k, mut v) in old {
                let scrubbed_key = scrub_secrets(&k, secrets);
                scrub_json_value(&mut v, secrets);
                map.insert(scrubbed_key, v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Public metadata for a stored installation secret. Never carries ciphertext, nonce, or plaintext.
#[derive(Debug, Clone, Serialize, FromQueryResult)]
pub struct SecretMetadata {
    pub secret_key: String,
    pub key_id: String,
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Lists secret key metadata for an installation without ever selecting ciphertext or plaintext.
pub async fn list_secret_metadata(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
) -> Result<Vec<SecretMetadata>, ApiError> {
    let rows = SecretMetadata::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT secret_key, key_id, updated_by, created_at, updated_at
         FROM installation_secrets
         WHERE workspace_id = $1 AND installation_id = $2
         ORDER BY secret_key ASC",
        vec![workspace_id.into(), installation_id.into()],
    ))
    .all(db)
    .await?;
    Ok(rows)
}

/// Appends one immutable audit entry to `installation_secret_audit`.
pub async fn record_secret_audit(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    secret_key: &str,
    action: &str,
    actor_id: Option<Uuid>,
    metadata: Value,
) -> Result<(), ApiError> {
    let meta = if metadata.is_object() { metadata } else { json!({}) };
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO installation_secret_audit
         (workspace_id, installation_id, secret_key, action, actor_id, metadata)
         VALUES ($1, $2, $3, $4, $5, $6)",
        vec![
            workspace_id.into(),
            installation_id.into(),
            secret_key.to_owned().into(),
            action.to_owned().into(),
            actor_id.into(),
            meta.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// Encrypts and stores (or rotates) an installation secret, recording `'set'` or `'rotated'` audit.
pub async fn upsert_secret(
    db: &impl ConnectionTrait,
    ring: &PluginSecretKeyRing,
    workspace_id: Uuid,
    installation_id: Uuid,
    secret_key: &str,
    value: &PluginSecretValue,
    actor_id: Option<Uuid>,
) -> Result<SecretMetadata, ApiError> {
    validate_secret_key(secret_key)?;
    let binding = PluginSecretBinding {
        workspace_id,
        installation_id,
        secret_key,
    };
    let sealed = ring.seal(&binding, value).map_err(|err| {
        if err == PluginSecretError::BadLength {
            ApiError::BadRequest(err.to_string())
        } else {
            tracing::error!(%err, "failed to seal plugin installation secret");
            ApiError::Internal
        }
    })?;

    let existing = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM installation_secrets WHERE workspace_id = $1 AND installation_id = $2 AND secret_key = $3",
            vec![
                workspace_id.into(),
                installation_id.into(),
                secret_key.to_owned().into(),
            ],
        ))
        .await?
        .is_some();

    let row = SecretMetadata::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO installation_secrets
         (workspace_id, installation_id, secret_key, key_id, nonce, ciphertext, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (installation_id, secret_key) DO UPDATE SET
           key_id = EXCLUDED.key_id,
           nonce = EXCLUDED.nonce,
           ciphertext = EXCLUDED.ciphertext,
           updated_by = EXCLUDED.updated_by,
           updated_at = now()
         WHERE installation_secrets.workspace_id = EXCLUDED.workspace_id
         RETURNING secret_key, key_id, updated_by, created_at, updated_at",
        vec![
            workspace_id.into(),
            installation_id.into(),
            secret_key.to_owned().into(),
            sealed.key_id.clone().into(),
            sealed.nonce.to_vec().into(),
            sealed.ciphertext.into(),
            actor_id.into(),
        ],
    ))
    .one(db)
    .await?
    .ok_or(ApiError::Internal)?;

    let action = if existing { "rotated" } else { "set" };
    record_secret_audit(
        db,
        workspace_id,
        installation_id,
        secret_key,
        action,
        actor_id,
        json!({ "key_id": sealed.key_id }),
    )
    .await?;

    Ok(row)
}

/// Deletes an installation secret and records `'deleted'` in `installation_secret_audit`.
pub async fn delete_secret(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    secret_key: &str,
    actor_id: Option<Uuid>,
) -> Result<bool, ApiError> {
    validate_secret_key(secret_key)?;
    let result = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM installation_secrets
             WHERE workspace_id = $1 AND installation_id = $2 AND secret_key = $3",
            vec![
                workspace_id.into(),
                installation_id.into(),
                secret_key.to_owned().into(),
            ],
        ))
        .await?;
    let deleted = result.rows_affected() > 0;
    if deleted {
        record_secret_audit(
            db,
            workspace_id,
            installation_id,
            secret_key,
            "deleted",
            actor_id,
            json!({}),
        )
        .await?;
    }
    Ok(deleted)
}

#[derive(FromQueryResult)]
struct EncryptedSecretRow {
    secret_key: String,
    key_id: String,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

/// Loads and decrypts a single secret for host-side use (`{{secret:key}}` or webhook verification).
pub async fn load_decrypted_secret(
    db: &impl ConnectionTrait,
    ring: &PluginSecretKeyRing,
    workspace_id: Uuid,
    installation_id: Uuid,
    secret_key: &str,
) -> Result<Option<PluginSecretValue>, ApiError> {
    validate_secret_key(secret_key)?;
    let row = EncryptedSecretRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT secret_key, key_id, nonce, ciphertext
         FROM installation_secrets
         WHERE workspace_id = $1 AND installation_id = $2 AND secret_key = $3",
        vec![
            workspace_id.into(),
            installation_id.into(),
            secret_key.to_owned().into(),
        ],
    ))
    .one(db)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    let binding = PluginSecretBinding {
        workspace_id,
        installation_id,
        secret_key: &row.secret_key,
    };
    let value = ring
        .open(&binding, &row.key_id, &row.nonce, &row.ciphertext)
        .map_err(|err| {
            tracing::error!(%err, key_id = %row.key_id, "failed to open plugin installation secret");
            ApiError::Internal
        })?;
    Ok(Some(value))
}

/// Loads all decryptable secrets of an installation so host boundaries can scrub them from outputs.
pub async fn load_all_decrypted_secrets(
    db: &impl ConnectionTrait,
    ring: &PluginSecretKeyRing,
    workspace_id: Uuid,
    installation_id: Uuid,
) -> Result<Vec<PluginSecretValue>, ApiError> {
    let rows = EncryptedSecretRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT secret_key, key_id, nonce, ciphertext
         FROM installation_secrets
         WHERE workspace_id = $1 AND installation_id = $2",
        vec![workspace_id.into(), installation_id.into()],
    ))
    .all(db)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let binding = PluginSecretBinding {
            workspace_id,
            installation_id,
            secret_key: &row.secret_key,
        };
        if let Ok(value) = ring.open(&binding, &row.key_id, &row.nonce, &row.ciphertext) {
            out.push(value);
        }
    }
    Ok(out)
}

/// Returns the configured runtime key ring or a coded error when `[forms.secrets]` is not configured.
pub fn require_runtime_ring() -> Result<&'static PluginSecretKeyRing, ApiError> {
    crate::config::runtime()
        .plugin_secrets
        .ring()
        .ok_or_else(|| ApiError::Coded {
            status: 503,
            code: "plugin_secrets_not_configured",
            message: "plugin secret encryption keys are not configured on this server".to_string(),
            details: None,
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use serde_json::json;
    use uuid::Uuid;

    use super::{
        PluginSecretBinding, PluginSecretError, PluginSecretKeyRing, PluginSecretValue, REDACTED_SECRET,
        scrub_json_value, scrub_secret_bytes, scrub_secrets, validate_secret_key,
    };

    const TEST_KEY_HEX: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn seal_open_roundtrip_and_aad_binding() {
        let ring = PluginSecretKeyRing::from_hex_key("k1", TEST_KEY_HEX).expect("valid key");
        let ws = Uuid::from_bytes([0x11; 16]);
        let inst = Uuid::from_bytes([0x22; 16]);
        let binding = PluginSecretBinding {
            workspace_id: ws,
            installation_id: inst,
            secret_key: "stripe_api_key",
        };
        let secret = PluginSecretValue::new("sk_live_super_secret_12345".to_owned());
        assert_eq!(format!("{secret:?}"), "[redacted]");

        let sealed = ring.seal(&binding, &secret).expect("seal");
        assert_eq!(sealed.key_id, "k1");

        let opened = ring
            .open(&binding, &sealed.key_id, &sealed.nonce, &sealed.ciphertext)
            .expect("open");
        assert_eq!(opened.expose(), "sk_live_super_secret_12345");

        // Mismatched workspace, installation, secret_key, or key_id must fail to open.
        let wrong_ws = PluginSecretBinding {
            workspace_id: Uuid::from_bytes([0x99; 16]),
            ..binding
        };
        assert_eq!(
            ring.open(&wrong_ws, &sealed.key_id, &sealed.nonce, &sealed.ciphertext)
                .err(),
            Some(PluginSecretError::Open)
        );

        let wrong_inst = PluginSecretBinding {
            installation_id: Uuid::from_bytes([0x88; 16]),
            ..binding
        };
        assert_eq!(
            ring.open(&wrong_inst, &sealed.key_id, &sealed.nonce, &sealed.ciphertext)
                .err(),
            Some(PluginSecretError::Open)
        );

        let wrong_key = PluginSecretBinding {
            secret_key: "other_key",
            ..binding
        };
        assert_eq!(
            ring.open(&wrong_key, &sealed.key_id, &sealed.nonce, &sealed.ciphertext)
                .err(),
            Some(PluginSecretError::Open)
        );

        assert_eq!(
            ring.open(&binding, "k2", &sealed.nonce, &sealed.ciphertext).err(),
            Some(PluginSecretError::UnknownKey)
        );

        // Tampered ciphertext must fail authentication.
        let mut tampered = sealed.ciphertext.clone();
        if let Some(first) = tampered.first_mut() {
            *first ^= 0xff;
        }
        assert_eq!(
            ring.open(&binding, &sealed.key_id, &sealed.nonce, &tampered).err(),
            Some(PluginSecretError::Open)
        );
    }

    #[test]
    fn leak_scrubber_redacts_raw_and_base64_variants() {
        let secret = "sk_live_999888777_stripe+key/==";
        let b64_std = STANDARD.encode(secret.as_bytes());
        let b64_url = URL_SAFE_NO_PAD.encode(secret.as_bytes());

        let text = format!("raw={secret} std={b64_std} url={b64_url} safe=ok");
        let scrubbed = scrub_secrets(&text, &[secret]);
        assert!(!scrubbed.contains(secret));
        assert!(!scrubbed.contains(&b64_std));
        assert!(!scrubbed.contains(&b64_url));
        assert_eq!(
            scrubbed,
            format!("raw={REDACTED_SECRET} std={REDACTED_SECRET} url={REDACTED_SECRET} safe=ok")
        );

        let mut payload = json!({
            "error": format!("auth failed with {b64_std}"),
            "nested": [secret, 42, true]
        });
        scrub_json_value(&mut payload, &[secret]);
        assert_eq!(
            payload,
            json!({
                "error": format!("auth failed with {REDACTED_SECRET}"),
                "nested": [REDACTED_SECRET, 42, true]
            })
        );
    }

    #[test]
    fn leak_scrubber_blocks_non_utf8_encoding_basic_auth_and_json_key_bypasses() {
        let secret = "sk_live_key\"with\\slash/plus+eq=";
        let basic_user = STANDARD.encode(format!("{secret}:").as_bytes());
        let basic_pass = STANDARD.encode(format!(":{secret}").as_bytes());
        let hex_lower = hex::encode(secret.as_bytes());
        let hex_upper = hex::encode_upper(secret.as_bytes());
        let json_escaped = serde_json::to_string(secret).expect("json");
        let json_inner = json_escaped.trim_matches('"');
        let url_upper = "sk_live_key%22with%5Cslash%2Fplus%2Beq%3D";
        let url_lower = "sk_live_key%22with%5cslash%2fplus%2beq%3d";

        // 1-byte non-UTF-8 prefix (0xFF) must NOT bypass byte-level body scrubbing.
        let mut raw_body = vec![0xFF_u8, b' '];
        raw_body.extend_from_slice(
            format!(
                "raw={secret} bu={basic_user} bp={basic_pass} hl={hex_lower} hu={hex_upper} je={json_inner} uu={url_upper} ul={url_lower}"
            )
            .as_bytes(),
        );
        let scrubbed_bytes = scrub_secret_bytes(&raw_body, &[secret]);
        assert_eq!(scrubbed_bytes.first(), Some(&0xFF));
        let lossy = String::from_utf8_lossy(&scrubbed_bytes);
        for leaked in [
            secret,
            &basic_user,
            &basic_pass,
            &hex_lower,
            &hex_upper,
            json_inner,
            url_upper,
            url_lower,
        ] {
            assert!(!lossy.contains(leaked), "leaked variant `{leaked}` in `{lossy}`");
        }

        // JSON object keys carrying secrets must also be scrubbed.
        let mut key_payload = json!({
            secret: "v1",
            format!("prefix_{basic_user}"): {
                hex_lower.clone(): "v2"
            }
        });
        scrub_json_value(&mut key_payload, &[secret]);
        let serialized = key_payload.to_string();
        assert!(!serialized.contains(secret));
        assert!(!serialized.contains(&basic_user));
        assert!(!serialized.contains(&hex_lower));
        assert!(serialized.contains(REDACTED_SECRET));
    }

    #[test]
    fn secret_key_validation_enforces_pattern() {
        assert!(validate_secret_key("stripe_api_key").is_ok());
        assert!(validate_secret_key("a1").is_ok());
        assert!(validate_secret_key("A_BAD").is_err());
        assert!(validate_secret_key("1bad").is_err());
        assert!(validate_secret_key("a").is_err());
        assert!(validate_secret_key("bad-dash").is_err());
    }
}
