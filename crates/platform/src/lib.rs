pub mod app;
pub mod auth;
pub mod config;
pub mod error;
pub mod logging;
pub mod timestamp;

/// Prefix of workspace bot credentials, included in the raw token's hash.
pub const BOT_TOKEN_PREFIX: &str = "svb_";
