//! Sealed values: the opaque strings the server hands a client and expects back unchanged.
//!
//! Two purposes share one key ring and never open each other's output:
//!
//! * `requestState` (`svs1.<kid>.<base64url>`), the continuation of an `input_required` result;
//! * task handles (`svt1.<kid>.<base64url>`), the `taskId` of the tasks extension.
//!
//! Wire format of the body: `nonce (12 bytes) || ciphertext || tag (16 bytes)`, AES-256-GCM, with the
//! additional data `"<prefix>|<kid>"`. Each purpose has its own subkey, derived from the master key
//! with HKDF-SHA256 (salt `sylvode-mcp-state`, info per purpose), so a value of one purpose fails
//! to open as the other even when both prefixes were forged. Nothing is stored on the server.
//!
//! Without `[mcp.state]` keys the ring holds one random key made at start: sealed values then die
//! with the process, which is acceptable for `requestState` and not for a task handle, so
//! [`KeyRing::persistent`] tells the caller whether handles may be issued.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use platform::config::McpStateConfig;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::BTreeMap;

const HKDF_SALT: &[u8] = b"sylvode-mcp-state";
const KEY_LEN: usize = 32;
const TAG_LEN: usize = 16;
/// The longest sealed string `open` looks at; longer input is refused before any work.
pub const MAX_OPEN_LEN: usize = 4_096;
/// The key id of the ephemeral key.
const EPHEMERAL_KID: &str = "e0";

/// What a sealed value is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    RequestState,
    TaskHandle,
}

impl Purpose {
    const fn prefix(self) -> &'static str {
        match self {
            Self::RequestState => "svs1",
            Self::TaskHandle => "svt1",
        }
    }

    const fn info(self) -> &'static [u8] {
        match self {
            Self::RequestState => b"request-state-v1",
            Self::TaskHandle => b"task-handle-v1",
        }
    }
}

/// Why a sealed value could not be opened. The reason is for logs only; clients get one answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// Too long, wrong prefix, bad shape or bad base64.
    Malformed,
    /// The key id is not in the ring.
    UnknownKey,
    /// Authentication failed: altered, forged, or sealed for the other purpose.
    Invalid,
}

impl OpenError {
    /// A short code for the request log.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::UnknownKey => "unknown_key",
            Self::Invalid => "invalid",
        }
    }
}

/// Why the ring could not be built or a value sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealError(&'static str);

impl std::fmt::Display for SealError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for SealError {}

struct PurposeKeys {
    request_state: LessSafeKey,
    task_handle: LessSafeKey,
}

impl PurposeKeys {
    const fn get(&self, purpose: Purpose) -> &LessSafeKey {
        match purpose {
            Purpose::RequestState => &self.request_state,
            Purpose::TaskHandle => &self.task_handle,
        }
    }
}

/// The keys that seal and open. Cheap to share behind an `Arc`.
pub struct KeyRing {
    keys: BTreeMap<String, PurposeKeys>,
    active: String,
    persistent: bool,
    rng: SystemRandom,
}

impl std::fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyRing")
            .field("active", &self.active)
            .field("keys", &self.keys.len())
            .field("persistent", &self.persistent)
            .finish_non_exhaustive()
    }
}

struct Len32;

impl hkdf::KeyType for Len32 {
    fn len(&self) -> usize {
        KEY_LEN
    }
}

fn derive(master: &[u8; KEY_LEN], purpose: Purpose) -> Result<LessSafeKey, SealError> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, HKDF_SALT).extract(master);
    let info = [purpose.info()];
    let okm = prk
        .expand(&info, Len32)
        .map_err(|_| SealError("key derivation failed"))?;
    let mut sub = [0_u8; KEY_LEN];
    okm.fill(&mut sub).map_err(|_| SealError("key derivation failed"))?;
    let unbound = UnboundKey::new(&AES_256_GCM, &sub).map_err(|_| SealError("key setup failed"))?;
    Ok(LessSafeKey::new(unbound))
}

fn purpose_keys(master: &[u8; KEY_LEN]) -> Result<PurposeKeys, SealError> {
    Ok(PurposeKeys {
        request_state: derive(master, Purpose::RequestState)?,
        task_handle: derive(master, Purpose::TaskHandle)?,
    })
}

impl KeyRing {
    /// The ring of `[mcp.state]`, or the ephemeral ring when the section lists no key.
    pub fn from_config(config: &McpStateConfig) -> Result<Self, SealError> {
        let Some(active) = config.active_key.as_ref().filter(|_| !config.keys.is_empty()) else {
            return Self::ephemeral();
        };
        let mut keys = BTreeMap::new();
        for (kid, secret) in &config.keys {
            let mut master = [0_u8; KEY_LEN];
            let hex = secret.expose();
            let bytes = hex.as_bytes();
            if bytes.len() != KEY_LEN * 2 {
                return Err(SealError("a configured state key is not 64 hex characters"));
            }
            for (slot, pair) in master.iter_mut().zip(bytes.chunks(2)) {
                let text = std::str::from_utf8(pair).map_err(|_| SealError("a configured state key is not hex"))?;
                *slot = u8::from_str_radix(text, 16).map_err(|_| SealError("a configured state key is not hex"))?;
            }
            keys.insert(kid.clone(), purpose_keys(&master)?);
        }
        if !keys.contains_key(active) {
            return Err(SealError("the active state key is not in the ring"));
        }
        Ok(Self {
            keys,
            active: active.clone(),
            persistent: true,
            rng: SystemRandom::new(),
        })
    }

    /// A ring with one random key, valid for this process only.
    pub fn ephemeral() -> Result<Self, SealError> {
        let rng = SystemRandom::new();
        let mut master = [0_u8; KEY_LEN];
        rng.fill(&mut master).map_err(|_| SealError("no random source"))?;
        let mut keys = BTreeMap::new();
        keys.insert(EPHEMERAL_KID.to_string(), purpose_keys(&master)?);
        Ok(Self {
            keys,
            active: EPHEMERAL_KID.to_string(),
            persistent: false,
            rng,
        })
    }

    /// Whether the keys come from configuration and so outlive the process. Task handles are issued
    /// only by a persistent ring.
    pub const fn persistent(&self) -> bool {
        self.persistent
    }

    /// The id of the key that seals.
    pub fn active_kid(&self) -> &str {
        &self.active
    }

    /// Seals `plaintext` under the active key for `purpose`.
    pub fn seal(&self, purpose: Purpose, plaintext: &[u8]) -> Result<String, SealError> {
        let keys = self.keys.get(&self.active).ok_or(SealError("no active key"))?;
        let mut nonce_bytes = [0_u8; NONCE_LEN];
        self.rng
            .fill(&mut nonce_bytes)
            .map_err(|_| SealError("no random source"))?;
        let aad = aad(purpose, &self.active);
        let mut in_out = plaintext.to_vec();
        keys.get(purpose)
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(aad.as_bytes()),
                &mut in_out,
            )
            .map_err(|_| SealError("sealing failed"))?;
        let mut body = Vec::with_capacity(NONCE_LEN + in_out.len());
        body.extend_from_slice(&nonce_bytes);
        body.extend_from_slice(&in_out);
        Ok(format!(
            "{}.{}.{}",
            purpose.prefix(),
            self.active,
            URL_SAFE_NO_PAD.encode(body)
        ))
    }

    /// Opens a sealed string of `purpose`. Every failure is an [`OpenError`]; none says which part
    /// of the value was wrong beyond the coarse code.
    pub fn open(&self, purpose: Purpose, sealed: &str) -> Result<Vec<u8>, OpenError> {
        if sealed.len() > MAX_OPEN_LEN {
            return Err(OpenError::Malformed);
        }
        let mut parts = sealed.splitn(3, '.');
        let (Some(prefix), Some(kid), Some(body)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(OpenError::Malformed);
        };
        if prefix != purpose.prefix() {
            return Err(OpenError::Malformed);
        }
        let keys = self.keys.get(kid).ok_or(OpenError::UnknownKey)?;
        let raw = URL_SAFE_NO_PAD.decode(body).map_err(|_| OpenError::Malformed)?;
        if raw.len() < NONCE_LEN + TAG_LEN {
            return Err(OpenError::Malformed);
        }
        let (nonce_bytes, ciphertext) = raw.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce_bytes).map_err(|_| OpenError::Malformed)?;
        let aad = aad(purpose, kid);
        let mut in_out = ciphertext.to_vec();
        let plaintext = keys
            .get(purpose)
            .open_in_place(nonce, Aad::from(aad.as_bytes()), &mut in_out)
            .map_err(|_| OpenError::Invalid)?;
        Ok(plaintext.to_vec())
    }
}

fn aad(purpose: Purpose, kid: &str) -> String {
    format!("{}|{kid}", purpose.prefix())
}

/// Unix time in milliseconds; `0` when the clock is before the epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}

/// The first 12 hex characters of the SHA-256 of `value`: the digest the request log carries for a
/// sealed value. It identifies the same value across logs without being usable as it.
pub fn digest12(value: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(value.as_bytes());
    hash.iter().take(6).fold(String::with_capacity(12), |mut out, byte| {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use platform::config::Secret;

    fn config(pairs: &[(&str, &str)], active: &str) -> McpStateConfig {
        McpStateConfig {
            active_key: Some(active.to_string()),
            keys: pairs
                .iter()
                .map(|(kid, hex)| ((*kid).to_string(), Secret::new((*hex).to_string())))
                .collect(),
        }
    }

    const K1: &str = "0000000000000000000000000000000000000000000000000000000000000001";
    const K2: &str = "0000000000000000000000000000000000000000000000000000000000000002";

    fn ring() -> KeyRing {
        KeyRing::from_config(&config(&[("k1", K1), ("k2", K2)], "k2")).expect("ring")
    }

    #[test]
    fn round_trip_for_both_purposes() {
        let ring = ring();
        for purpose in [Purpose::RequestState, Purpose::TaskHandle] {
            let sealed = ring.seal(purpose, b"payload").expect("seal");
            assert!(sealed.starts_with(purpose.prefix()));
            assert!(sealed.contains(".k2."));
            assert_eq!(ring.open(purpose, &sealed).expect("open"), b"payload");
        }
    }

    #[test]
    fn every_flipped_character_is_refused() {
        let ring = ring();
        let sealed = ring.seal(Purpose::RequestState, b"payload").expect("seal");
        let body_start = sealed.rfind('.').expect("dot") + 1;
        for index in body_start..sealed.len() {
            let mut bytes = sealed.clone().into_bytes();
            bytes[index] = if bytes[index] == b'A' { b'B' } else { b'A' };
            let tampered = String::from_utf8(bytes).expect("utf8");
            assert!(ring.open(Purpose::RequestState, &tampered).is_err(), "index {index}");
        }
    }

    #[test]
    fn a_request_state_is_not_a_task_handle_and_back() {
        let ring = ring();
        let state = ring.seal(Purpose::RequestState, b"x").expect("seal");
        let handle = ring.seal(Purpose::TaskHandle, b"x").expect("seal");
        assert_eq!(ring.open(Purpose::TaskHandle, &state), Err(OpenError::Malformed));
        assert_eq!(ring.open(Purpose::RequestState, &handle), Err(OpenError::Malformed));
        // Even with the prefix forged, the purpose subkey differs.
        let forged = state.replacen("svs1", "svt1", 1);
        assert_eq!(ring.open(Purpose::TaskHandle, &forged), Err(OpenError::Invalid));
        let forged = handle.replacen("svt1", "svs1", 1);
        assert_eq!(ring.open(Purpose::RequestState, &forged), Err(OpenError::Invalid));
    }

    #[test]
    fn unknown_key_id_and_shapes_are_refused() {
        let ring = ring();
        let sealed = ring.seal(Purpose::RequestState, b"x").expect("seal");
        assert_eq!(
            ring.open(Purpose::RequestState, &sealed.replacen(".k2.", ".k9.", 1)),
            Err(OpenError::UnknownKey)
        );
        for bad in ["", "svs1", "svs1.k2", "svs1.k2.!!!", "svs1.k2.AAAA", "x.k2.AAAA"] {
            assert!(ring.open(Purpose::RequestState, bad).is_err(), "{bad}");
        }
        let long = format!("svs1.k2.{}", "A".repeat(MAX_OPEN_LEN));
        assert_eq!(ring.open(Purpose::RequestState, &long), Err(OpenError::Malformed));
    }

    #[test]
    fn rotation_old_key_opens_and_new_key_seals() {
        let old = KeyRing::from_config(&config(&[("k1", K1)], "k1")).expect("old ring");
        let sealed = old.seal(Purpose::TaskHandle, b"handle").expect("seal");
        assert!(sealed.contains(".k1."));
        let rotated = ring();
        assert_eq!(rotated.open(Purpose::TaskHandle, &sealed).expect("open"), b"handle");
        assert!(rotated.seal(Purpose::TaskHandle, b"n").expect("seal").contains(".k2."));
        let only_new = KeyRing::from_config(&config(&[("k2", K2)], "k2")).expect("new ring");
        assert_eq!(only_new.open(Purpose::TaskHandle, &sealed), Err(OpenError::UnknownKey));
    }

    #[test]
    fn ephemeral_ring_is_not_persistent_and_does_not_open_others() {
        let ephemeral = KeyRing::ephemeral().expect("ephemeral");
        assert!(!ephemeral.persistent());
        assert!(ring().persistent());
        let sealed = ephemeral.seal(Purpose::RequestState, b"x").expect("seal");
        assert!(ring().open(Purpose::RequestState, &sealed).is_err());
        let other = KeyRing::ephemeral().expect("ephemeral");
        assert_eq!(other.open(Purpose::RequestState, &sealed), Err(OpenError::Invalid));
    }

    #[test]
    fn a_config_without_keys_gives_the_ephemeral_ring() {
        let ring = KeyRing::from_config(&McpStateConfig::default()).expect("ring");
        assert!(!ring.persistent());
        assert_eq!(ring.active_kid(), EPHEMERAL_KID);
    }

    #[test]
    fn digest_is_twelve_hex_and_stable() {
        let digest = digest12("svs1.k2.abc");
        assert_eq!(digest.len(), 12);
        assert_eq!(digest, digest12("svs1.k2.abc"));
        assert_ne!(digest, digest12("svs1.k2.abd"));
    }
}
