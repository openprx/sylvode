//! `[mcp.state]` — the key ring that seals MCP `requestState` values and task handles.
//!
//! The section is optional. Without keys the MCP server seals `requestState` under an ephemeral
//! per-process key and issues no task handles (a handle must outlive the process). With keys,
//! `active_key` names the key that seals; every listed key still opens, so a key can be rotated in
//! before the old one is removed.
//!
//! A key is 32 random bytes written as 64 hex characters (`openssl rand -hex 32`). Key material is
//! a [`Secret`], so `Debug` output of the configuration never shows it, and no validation message
//! contains a value.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::forms::{MAX_SECRET_KEYS, SECRET_KEY_HEX_LEN, decode_key_hex, key_id_ok};
use super::raw::{Issues, is_placeholder};
use super::secret::Secret;

/// The validated `[mcp.state]` section.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct McpStateConfig {
    /// Id of the key that seals new values; `Some` exactly when `keys` is not empty.
    pub active_key: Option<String>,
    /// Key id to 64 lowercase hex characters, in id order.
    pub keys: BTreeMap<String, Secret>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct RawMcpState {
    active_key: Option<String>,
    keys: Option<BTreeMap<String, String>>,
}

impl RawMcpState {
    pub(super) fn validate(self, issues: &mut Issues) -> McpStateConfig {
        let raw_keys = self.keys.unwrap_or_default();
        if raw_keys.len() > MAX_SECRET_KEYS {
            issues.push(format!("mcp.state.keys lists more than {MAX_SECRET_KEYS} keys"));
        }
        let mut keys = BTreeMap::new();
        for (id, text) in raw_keys {
            if !key_id_ok(&id) {
                issues.push(format!(
                    "mcp.state.keys: the key id {id} must match ^[a-z0-9][a-z0-9_-]{{0,31}}$"
                ));
                continue;
            }
            let field = format!("mcp.state.keys.{id}");
            let text = text.trim();
            if is_placeholder(text) {
                issues.push(format!(
                    "{field} must be a concrete key, not a placeholder or an unexpanded ${{...}} template; \
                     generate one with `openssl rand -hex 32`"
                ));
                continue;
            }
            if decode_key_hex(text).is_none() {
                issues.push(format!(
                    "{field} must be exactly {SECRET_KEY_HEX_LEN} hex characters (32 bytes); generate one with \
                     `openssl rand -hex 32`"
                ));
                continue;
            }
            let material = text.to_ascii_lowercase();
            if let Some(other) = keys
                .iter()
                .find_map(|(other, kept): (&String, &Secret)| (kept.expose() == material.as_str()).then_some(other))
            {
                issues.push(format!(
                    "{field} has the same key material as mcp.state.keys.{other}; each key id needs its own key"
                ));
                continue;
            }
            keys.insert(id, Secret::new(material));
        }
        let active_key = match self.active_key.map(|id| id.trim().to_string()) {
            None if keys.is_empty() => None,
            None => {
                issues.push("mcp.state.active_key is required when mcp.state.keys is set");
                None
            }
            Some(id) if keys.contains_key(&id) => Some(id),
            Some(id) => {
                issues.push(format!(
                    "mcp.state.active_key names {id}, which is not in mcp.state.keys"
                ));
                None
            }
        };
        McpStateConfig { active_key, keys }
    }
}
