//! Workspace bot credentials. Construction validates exactly the bytes used for authentication.
use sha2::{Digest, Sha256};
use std::fmt::{self, Write};

pub const BOT_TOKEN_PREFIX: &str = "svb_";
pub const BOT_TOKEN_HEX_LEN: usize = 64;

#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize), serde(try_from = "String"))]
pub struct BotToken(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotTokenError {
    Missing,
    Placeholder,
    Malformed,
}

impl fmt::Display for BotTokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "missing bot token",
            Self::Placeholder => "placeholder bot token",
            Self::Malformed => "invalid bot token",
        })
    }
}

impl std::error::Error for BotTokenError {}

impl BotToken {
    pub fn parse(raw: &str) -> Result<Self, BotTokenError> {
        if raw.is_empty() {
            return Err(BotTokenError::Missing);
        }
        if ["replace_with", "replace-with", "${", "change-me-in-production"]
            .iter()
            .any(|marker| raw.contains(marker))
        {
            return Err(BotTokenError::Placeholder);
        }
        let hex = raw.strip_prefix(BOT_TOKEN_PREFIX).ok_or(BotTokenError::Malformed)?;
        if hex.len() != BOT_TOKEN_HEX_LEN || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(BotTokenError::Malformed);
        }
        Ok(Self(raw.to_owned()))
    }

    /// Wire input is classified without changing the value subsequently parsed.
    pub fn classify(raw: &str) -> Result<Option<Self>, BotTokenError> {
        if raw
            .trim_start()
            .get(..BOT_TOKEN_PREFIX.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(BOT_TOKEN_PREFIX))
        {
            Self::parse(raw).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn from_random_bytes(bytes: &[u8; 32]) -> Self {
        let mut raw = String::with_capacity(BOT_TOKEN_PREFIX.len() + BOT_TOKEN_HEX_LEN);
        raw.push_str(BOT_TOKEN_PREFIX);
        for byte in bytes {
            let _ = write!(raw, "{byte:02x}");
        }
        Self(raw)
    }

    pub fn lookup_hash_hex(&self) -> String {
        format!("{:x}", Sha256::digest(self.0.as_bytes()))
    }

    pub fn cache_key(&self) -> [u8; 32] {
        Sha256::digest(self.0.as_bytes()).into()
    }

    pub fn display_prefix(&self) -> &str {
        self.0.get(..8).unwrap_or(BOT_TOKEN_PREFIX)
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BotToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("svb_<redacted>")
    }
}

impl fmt::Debug for BotToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(feature = "serde")]
impl TryFrom<String> for BotToken {
    type Error = BotTokenError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::parse(raw.trim())
    }
}

/// Parser diagnostics can quote input even in the message (e.g. an invalid enum value).
#[cfg(feature = "toml")]
pub fn redacted_toml_error(source: &str, error: &toml::de::Error) -> String {
    let reason = match error.message() {
        "missing bot token" | "placeholder bot token" | "invalid bot token" => error.message(),
        msg if msg.starts_with("unknown field") => "unknown field",
        msg if msg.starts_with("missing field") => "missing field",
        _ => "invalid configuration value or TOML syntax",
    };
    let Some(before) = error.span().and_then(|span| source.get(..span.start)) else {
        return reason.to_owned();
    };
    let line = before.bytes().filter(|b| *b == b'\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(1, |tail| tail.chars().count() + 1);
    let source_line = source.lines().nth(line - 1).unwrap_or_default();
    let key = error
        .message()
        .strip_prefix("unknown field `")
        .and_then(|s| s.split_once('`').map(|(key, _)| key))
        .or_else(|| source_line.split_once('=').map(|(lhs, _)| lhs.trim()));
    // Only a bare field identifier may be shown. Quoted keys can contain arbitrary source text.
    key.filter(|key| {
        !key.is_empty()
            && key.len() <= 48
            && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            && !key.contains(BOT_TOKEN_PREFIX)
    })
    .map_or_else(
        || format!("{reason} at line {line}, column {col}"),
        |key| format!("{reason} `{key}` at line {line}, column {col}"),
    )
}

#[cfg(feature = "test-support")]
pub mod test_support {
    // Static strings can also be used by const fixtures and HTTP mock routing tables.
    const SIZE: usize = super::BOT_TOKEN_PREFIX.len() + super::BOT_TOKEN_HEX_LEN;
    #[allow(
        clippy::indexing_slicing,
        reason = "constant fixture table; all bounds are checked at compile time"
    )]
    const TOKENS: &[[u8; SIZE]; 256] = &{
        let mut tokens = [[0; SIZE]; 256];
        let digits = b"0123456789abcdef";
        let mut seed = 0;
        while seed < tokens.len() {
            let mut token = [0; SIZE];
            let (prefix, hex) = token.split_at_mut(super::BOT_TOKEN_PREFIX.len());
            prefix.copy_from_slice(super::BOT_TOKEN_PREFIX.as_bytes());
            let mut i = 0;
            while i < hex.len() {
                hex[i] = digits[seed / 16];
                hex[i + 1] = digits[seed % 16];
                i += 2;
            }
            tokens[seed] = token;
            seed += 1;
        }
        tokens
    };

    #[allow(clippy::indexing_slicing, clippy::panic)]
    pub const fn shaped(seed: u8) -> &'static str {
        match std::str::from_utf8(&TOKENS[seed as usize]) {
            Ok(raw) => raw,
            Err(_) => panic!("non-ASCII fixture"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_only_canonical_tokens() {
        let valid = format!("svb_{}", "ab".repeat(32));
        for (raw, error) in [
            (valid.clone(), None),
            (String::new(), Some(BotTokenError::Missing)),
            ("replace_with_bot_token".into(), Some(BotTokenError::Placeholder)),
            (format!(" {valid}"), Some(BotTokenError::Malformed)),
            (format!("{valid} "), Some(BotTokenError::Malformed)),
            (valid.to_uppercase(), Some(BotTokenError::Malformed)),
            (valid.replace("ab", "AB"), Some(BotTokenError::Malformed)),
            (valid.replace("ab", "zg"), Some(BotTokenError::Malformed)),
            (format!("{valid}0"), Some(BotTokenError::Malformed)),
            ("svb_a".into(), Some(BotTokenError::Malformed)),
        ] {
            assert_eq!(BotToken::parse(&raw).err(), error);
        }
    }
}
