//! The envelope of a `secret` form field value: HKDF-SHA256 data keys and AES-256-GCM.
//!
//! Every configured key is input keying material only. The data key that encrypts is derived from
//! it with HKDF-SHA256 (no salt, a fixed domain-separation label), so the same configured key can
//! later serve another purpose under another label. Each encryption draws a fresh random 96-bit
//! nonce. The additional authenticated data binds the ciphertext to its workspace, form, record,
//! field and key id: an envelope copied to another row, field or key id fails to open.
//!
//! Clear text lives in [`SecretValue`] and in `Zeroizing` buffers, which are wiped on drop. Key
//! material is never formatted: [`SecretKeyRing`] and [`SecretValue`] print as `[redacted]`.

use std::collections::BTreeMap;
use std::fmt;

use platform::config::{FormsSecretsConfig, decode_key_hex};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Domain-separation label of the data key derivation.
const HKDF_INFO: &[u8] = b"sv.forms.secret.aes256gcm.v1";
/// Prefix of the additional authenticated data.
const AAD_PREFIX: &[u8] = b"sv.forms.secret.v1";
/// Longest clear text, in UTF-8 bytes (design 3.1; the column check allows 4,096 + 16 tag bytes).
pub const MAX_SECRET_BYTES: usize = 4_096;
/// Bytes the GCM tag adds to the ciphertext.
pub const TAG_LEN: usize = 16;

/// Why an envelope could not be built or opened. The text never carries key or clear-text bytes.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("the key ring holds a malformed key")]
    BadKey,
    #[error("the key id is not in the key ring")]
    UnknownKey,
    #[error("a secret value must be between 1 and {MAX_SECRET_BYTES} bytes")]
    BadLength,
    #[error("the system random source failed")]
    Random,
    #[error("the envelope could not be sealed")]
    Seal,
    #[error("the envelope could not be opened")]
    Open,
}

/// A clear-text secret. Wiped on drop; `Debug` prints `[redacted]`; there is no `Display`,
/// `Serialize` or `Clone`, so the value reaches an output only through a deliberate [`expose`].
///
/// [`expose`]: SecretValue::expose
pub struct SecretValue(Zeroizing<String>);

impl SecretValue {
    /// Takes ownership of the text (it is moved, not copied).
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    /// Borrows the clear text. Every call site is a deliberate decision to handle the secret.
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }

    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the value is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// The row an envelope belongs to; every member is part of the authenticated data.
#[derive(Clone, Copy, Debug)]
pub struct Binding<'a> {
    pub workspace_id: Uuid,
    pub form_id: Uuid,
    pub record_id: Uuid,
    pub field_id: &'a str,
}

impl Binding<'_> {
    /// `"sv.forms.secret.v1" 0x00 workspace(16) form(16) record(16) field_id 0x00 key_id`.
    fn aad(&self, key_id: &str) -> Vec<u8> {
        let mut aad = Vec::with_capacity(AAD_PREFIX.len() + 2 + 48 + self.field_id.len() + key_id.len());
        aad.extend_from_slice(AAD_PREFIX);
        aad.push(0);
        aad.extend_from_slice(self.workspace_id.as_bytes());
        aad.extend_from_slice(self.form_id.as_bytes());
        aad.extend_from_slice(self.record_id.as_bytes());
        aad.extend_from_slice(self.field_id.as_bytes());
        aad.push(0);
        aad.extend_from_slice(key_id.as_bytes());
        aad
    }
}

/// An encrypted value as stored in `form_record_secrets`.
#[derive(Clone, PartialEq, Eq)]
pub struct Sealed {
    pub key_id: String,
    pub nonce: [u8; NONCE_LEN],
    /// Cipher text followed by the 16-byte tag.
    pub ciphertext: Vec<u8>,
}

impl fmt::Debug for Sealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sealed")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

/// Output length of the data key derivation.
struct DataKeyLen;

impl KeyType for DataKeyLen {
    fn len(&self) -> usize {
        32
    }
}

/// The configured keys, each reduced to its derived data key.
pub struct SecretKeyRing {
    active: String,
    keys: BTreeMap<String, LessSafeKey>,
    rng: SystemRandom,
}

impl fmt::Debug for SecretKeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretKeyRing")
            .field("active", &self.active)
            .field("key_ids", &self.keys.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

fn derive_data_key(ikm: &[u8; 32]) -> Result<LessSafeKey, CryptoError> {
    let prk = Salt::new(HKDF_SHA256, &[]).extract(ikm.as_slice());
    let mut data_key = Zeroizing::new([0_u8; 32]);
    prk.expand(&[HKDF_INFO], DataKeyLen)
        .and_then(|okm| okm.fill(data_key.as_mut_slice()))
        .map_err(|_| CryptoError::BadKey)?;
    let unbound = UnboundKey::new(&AES_256_GCM, data_key.as_slice()).map_err(|_| CryptoError::BadKey)?;
    Ok(LessSafeKey::new(unbound))
}

impl SecretKeyRing {
    /// Builds the ring from the validated section; `None` when no key is configured.
    pub fn from_config(config: &FormsSecretsConfig) -> Result<Option<Self>, CryptoError> {
        let Some(active) = config.active_key.clone() else {
            return Ok(None);
        };
        let mut keys = BTreeMap::new();
        for (id, text) in &config.keys {
            let ikm = Zeroizing::new(decode_key_hex(text.expose()).ok_or(CryptoError::BadKey)?);
            keys.insert(id.clone(), derive_data_key(&ikm)?);
        }
        if !keys.contains_key(&active) {
            return Err(CryptoError::UnknownKey);
        }
        Ok(Some(Self {
            active,
            keys,
            rng: SystemRandom::new(),
        }))
    }

    /// Id of the key that encrypts new values.
    pub fn active_key_id(&self) -> &str {
        &self.active
    }

    /// Whether the ring can open values written with `key_id`.
    pub fn contains(&self, key_id: &str) -> bool {
        self.keys.contains_key(key_id)
    }

    /// Encrypts `value` for `binding` under the active key with a fresh random nonce.
    pub fn seal(&self, binding: &Binding<'_>, value: &SecretValue) -> Result<Sealed, CryptoError> {
        let mut nonce = [0_u8; NONCE_LEN];
        self.rng.fill(&mut nonce).map_err(|_| CryptoError::Random)?;
        self.seal_with_nonce(&self.active, binding, nonce, value)
    }

    fn seal_with_nonce(
        &self,
        key_id: &str,
        binding: &Binding<'_>,
        nonce: [u8; NONCE_LEN],
        value: &SecretValue,
    ) -> Result<Sealed, CryptoError> {
        if value.is_empty() || value.len() > MAX_SECRET_BYTES {
            return Err(CryptoError::BadLength);
        }
        let key = self.keys.get(key_id).ok_or(CryptoError::UnknownKey)?;
        let mut buffer = Zeroizing::new(Vec::with_capacity(value.len() + TAG_LEN));
        buffer.extend_from_slice(value.expose().as_bytes());
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(binding.aad(key_id)),
            &mut *buffer,
        )
        .map_err(|_| CryptoError::Seal)?;
        Ok(Sealed {
            key_id: key_id.to_owned(),
            nonce,
            ciphertext: buffer.to_vec(),
        })
    }

    /// Decrypts an envelope read from `form_record_secrets`. Fails for a key id outside the ring,
    /// a changed byte, and a binding other than the one the value was sealed for.
    pub fn open(
        &self,
        binding: &Binding<'_>,
        key_id: &str,
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<SecretValue, CryptoError> {
        let key = self.keys.get(key_id).ok_or(CryptoError::UnknownKey)?;
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| CryptoError::Open)?;
        let mut buffer = Zeroizing::new(ciphertext.to_vec());
        let plain = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(binding.aad(key_id)),
                &mut buffer,
            )
            .map_err(|_| CryptoError::Open)?;
        let text = std::str::from_utf8(plain).map_err(|_| CryptoError::Open)?;
        Ok(SecretValue::new(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use platform::config::{FormsSecretsConfig, Secret};
    use uuid::Uuid;

    use super::{Binding, CryptoError, SecretKeyRing, SecretValue};

    fn ring() -> SecretKeyRing {
        let config = FormsSecretsConfig {
            active_key: Some("k1".to_owned()),
            keys: BTreeMap::from([(
                "k1".to_owned(),
                Secret::new("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"),
            )]),
            allow_plain_http: false,
            allow_missing_keys: false,
        };
        SecretKeyRing::from_config(&config)
            .expect("the fixed key is valid")
            .expect("a key is configured")
    }

    /// Fixed vector: configured key `000102..1f`, key id `k1`, nonce `a0..ab`, workspace, form and
    /// record ids `1111..`, `2222..`, `3333..` (repeated bytes), field id `f_9a01`, clear text
    /// `sk_live_fixed-vector`. The expected ciphertext was produced by an independent
    /// implementation (HKDF-SHA256 with empty salt and info `sv.forms.secret.aes256gcm.v1`, then
    /// AES-256-GCM with the AAD layout of the design) and is pinned here.
    #[test]
    fn fixed_vector_seals_opens_and_refuses_another_binding() {
        const EXPECTED: &str = "abcd4675d1177267651653856f00488d6718a54a9bd69c649478848a9f9efec7cddaffa7";
        let ring = ring();
        let binding = Binding {
            workspace_id: Uuid::from_bytes([0x11; 16]),
            form_id: Uuid::from_bytes([0x22; 16]),
            record_id: Uuid::from_bytes([0x33; 16]),
            field_id: "f_9a01",
        };
        let nonce = [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab];
        let value = SecretValue::new("sk_live_fixed-vector".to_owned());

        let sealed = ring.seal_with_nonce("k1", &binding, nonce, &value).expect("seal");
        let hex = hex::encode(&sealed.ciphertext);
        assert_eq!(hex, EXPECTED);

        let opened = ring.open(&binding, "k1", &nonce, &sealed.ciphertext).expect("open");
        assert_eq!(opened.expose(), "sk_live_fixed-vector");

        let other_field = Binding {
            field_id: "f_9a02",
            ..binding
        };
        assert_eq!(
            ring.open(&other_field, "k1", &nonce, &sealed.ciphertext).err(),
            Some(CryptoError::Open)
        );
        let other_record = Binding {
            record_id: Uuid::from_bytes([0x34; 16]),
            ..binding
        };
        assert_eq!(
            ring.open(&other_record, "k1", &nonce, &sealed.ciphertext).err(),
            Some(CryptoError::Open)
        );
        assert_eq!(
            ring.open(&binding, "k2", &nonce, &sealed.ciphertext).err(),
            Some(CryptoError::UnknownKey)
        );
    }
}
