//! Process-wide settings of the multi round-trip and task features: `[mcp] input_required`, the
//! `[mcp.state]` key ring and `[server] public_url`.
//!
//! The binary installs them once at start ([`install`]); everything else reads [`current`]. A
//! process that never installed (the CLI, unit tests) gets the defaults: `input_required` on, an
//! ephemeral key ring (so no task handle is ever issued) and no public URL.

use crate::sealed::KeyRing;
use platform::config::McpRuntime;
use std::sync::{Arc, OnceLock};

/// What the features need from the configuration.
#[derive(Debug)]
pub struct Settings {
    /// `[mcp] input_required`: whether the server may answer `input_required`.
    pub input_required: bool,
    /// `[server] public_url`, the origin console links start with, without a trailing slash.
    pub public_url: Option<String>,
    /// The key ring; `None` only when the system has no random source, which disables sealing and
    /// with it every feature that needs it.
    pub ring: Option<KeyRing>,
}

impl Settings {
    /// The settings of a deployment.
    pub fn from_runtime(mcp: &McpRuntime) -> Result<Self, crate::sealed::SealError> {
        Ok(Self {
            input_required: mcp.input_required,
            public_url: mcp.public_url.clone(),
            ring: Some(KeyRing::from_config(&mcp.state)?),
        })
    }

    /// The defaults of a process that was not configured.
    pub fn defaults() -> Self {
        Self {
            input_required: true,
            public_url: None,
            ring: KeyRing::ephemeral().ok(),
        }
    }

    /// Whether task handles may be issued: the ring comes from configuration.
    pub fn tasks_enabled(&self) -> bool {
        self.ring.as_ref().is_some_and(KeyRing::persistent)
    }
}

static CURRENT: OnceLock<Arc<Settings>> = OnceLock::new();

/// Installs the settings of this process. The first call wins; a later one is ignored.
pub fn install(settings: Settings) {
    let _ = CURRENT.set(Arc::new(settings));
}

/// The installed settings, or the defaults.
pub fn current() -> Arc<Settings> {
    Arc::clone(CURRENT.get_or_init(|| Arc::new(Settings::defaults())))
}
