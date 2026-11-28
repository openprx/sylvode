//! Side storage of the `secret` form field type: key ring, envelope crypto, persistence, audit.
//!
//! The clear value is never part of a record's `values`. It is encrypted into
//! `form_record_secrets` under a key of the `[forms.secrets]` ring, and every handling step is
//! appended to `form_secret_audit`. Without a configured key ring the whole feature is absent:
//! [`SecretsRuntime::ring`] is `None`, schemas cannot add a `secret` field and no other form
//! behaviour changes.

pub mod audit;
pub mod audit_list;
pub mod crypto;
pub mod lift;
pub mod markers;
pub mod reveal;
pub mod schema;
pub mod store;
pub mod transport;
pub mod write;

use std::collections::BTreeSet;

use platform::config::FormsSecretsConfig;
use sea_orm::{ConnectionTrait, DbErr};

pub use crypto::{Binding, CryptoError, SecretKeyRing, SecretValue};

/// The `[forms.secrets]` settings as handlers read them.
#[derive(Debug, Default)]
pub struct SecretsRuntime {
    /// `None` when no key is configured.
    ring: Option<SecretKeyRing>,
    allow_plain_http: bool,
    allow_missing_keys: bool,
}

impl SecretsRuntime {
    pub fn from_config(config: &FormsSecretsConfig) -> Result<Self, CryptoError> {
        Ok(Self {
            ring: SecretKeyRing::from_config(config)?,
            allow_plain_http: config.allow_plain_http,
            allow_missing_keys: config.allow_missing_keys,
        })
    }

    /// The key ring, `None` when the feature is not configured.
    pub const fn ring(&self) -> Option<&SecretKeyRing> {
        self.ring.as_ref()
    }

    /// Whether secret values and reveals are accepted over plain HTTP.
    pub const fn allow_plain_http(&self) -> bool {
        self.allow_plain_http
    }
}

/// Why the API refuses to start.
#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    #[error(
        "stored secret values use key ids that are not in [forms.secrets] keys: {ids}; add the keys back or set \
         forms.secrets.allow_missing_keys = true (those values then stay unavailable)"
    )]
    MissingKeys { ids: String },
    #[error("cannot read the stored key ids: {0}")]
    Database(#[from] DbErr),
}

/// Key ids some stored value uses that the ring cannot open.
pub fn missing_key_ids(stored: &BTreeSet<String>, ring: Option<&SecretKeyRing>) -> Vec<String> {
    stored
        .iter()
        .filter(|id| !ring.is_some_and(|ring| ring.contains(id)))
        .cloned()
        .collect()
}

/// Startup check (design 5.4): every key id in `form_record_secrets` must be in the configured
/// ring, unless `allow_missing_keys` is on. Returns the ids that stay unavailable.
pub async fn startup_check<C: ConnectionTrait>(
    conn: &C,
    runtime: &SecretsRuntime,
) -> Result<Vec<String>, StartupError> {
    let stored = store::stored_key_ids(conn).await?;
    let missing = missing_key_ids(&stored, runtime.ring());
    if !missing.is_empty() && !runtime.allow_missing_keys {
        return Err(StartupError::MissingKeys {
            ids: missing.join(", "),
        });
    }
    Ok(missing)
}
