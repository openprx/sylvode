//! Shared helpers for the end-to-end tests that drive the shipped binary.
//!
//! The binary reads no environment variables, so a test that starts it writes a real
//! configuration file and passes it with `--config`. Everything the child process is told
//! therefore travels the path a deployment uses; a test that configured the process some
//! other way would stop proving the shipped path works.

use axum::{
    Json,
    body::Body,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::convert::Infallible;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

#[allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::significant_drop_tightening,
    clippy::match_same_arms,
    clippy::unnested_or_patterns,
    clippy::format_push_string
)]
pub mod stand;

/// Sections `SylvodeConfig::load` requires from every file, whichever binary reads it.
///
/// The MCP server opens no database connection and signs no token, so neither value is
/// used here; they are present because one file serves three binaries and the loader
/// validates the whole file before any binary picks out its own section.
const SHARED_SECTIONS: &str = "\
[database]
url = \"postgres://sylvode:e2e-unused-password@127.0.0.1:5432/sylvode\"

[auth]
jwt_secret = \"e2e-jwt-secret-unused-by-the-mcp-server\"

[logging]
filter = \"error\"
format = \"text\"

";

/// The `[mcp]` section a test wants the child process to read.
///
/// Every field is spelled out at each call site rather than defaulted, so a test that
/// depends on, say, the absence of an inbound token says so where it is read.
pub struct McpSettings<'a> {
    pub api_url: &'a str,
    /// The identity `stdio` and the CLI subcommands act as. `None` writes no key at all,
    /// which is what an `http`/`sse` deployment looks like: it holds no identity of its own
    /// and serves every request as the caller that presented one.
    pub bot_token: Option<&'a str>,
    /// The configured workspace. `None` writes no key, which is valid for `http`/`sse`: a
    /// networked caller acts in the workspace of its own bot token.
    pub workspace_id: Option<&'a str>,
    /// `None` leaves the file's own default, `stdio`.
    pub transport: Option<&'a str>,
    /// `None` leaves the file's own default, `127.0.0.1:8090`.
    pub bind_addr: Option<&'a str>,
}

/// `[mcp]` lines that list the whole registry, for the tests that call registry tools by name.
/// The default of a deployment is `search`, where those names are refused.
#[allow(dead_code)]
pub const FULL_TOOLS: &str = "tool_mode = \"full\"\n";

/// A configuration file in a private temporary directory, deleted when the test drops it.
///
/// It has to outlive the child process that reads it, so tests keep it next to the child.
#[allow(dead_code)]
pub struct ConfigFile {
    dir: PathBuf,
    path: PathBuf,
}

#[allow(dead_code)]
impl ConfigFile {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConfigFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Writes a complete configuration file carrying `settings`.
#[allow(dead_code)]
pub fn write_config(settings: &McpSettings<'_>) -> Result<ConfigFile, Box<dyn Error>> {
    write_config_with_extra_mcp_keys(settings, "")
}

/// As [`write_config`], plus raw lines appended to the `[mcp]` table.
///
/// The escape hatch exists for keys [`McpSettings`] deliberately does not model — a retired
/// one, for instance, which a test needs to write precisely because the loader should refuse
/// it. Modelling those as fields would suggest they are still part of the schema.
pub fn write_config_with_extra_mcp_keys(
    settings: &McpSettings<'_>,
    extra_mcp_keys: &str,
) -> Result<ConfigFile, Box<dyn Error>> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let unique = format!(
        "sylvode-mcp-e2e-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let dir = std::env::temp_dir().join(unique);
    fs::create_dir_all(&dir)?;

    let mut source = String::from(SHARED_SECTIONS);
    writeln!(source, "[mcp]")?;
    writeln!(source, "api_url = \"{}\"", settings.api_url)?;
    if let Some(bot_token) = settings.bot_token {
        writeln!(source, "bot_token = \"{bot_token}\"")?;
    }
    if let Some(workspace_id) = settings.workspace_id {
        writeln!(source, "workspace_id = \"{workspace_id}\"")?;
    }
    if let Some(transport) = settings.transport {
        writeln!(source, "transport = \"{transport}\"")?;
    }
    if let Some(bind_addr) = settings.bind_addr {
        writeln!(source, "bind_addr = \"{bind_addr}\"")?;
    }
    source.push_str(extra_mcp_keys);

    let path = dir.join("sylvode.toml");
    fs::write(&path, source)?;
    Ok(ConfigFile { dir, path })
}

/// Stand-in for `GET /api/v1/bot/change-hints`: a bot token (`svb_`) gets `hello` and a stream
/// that stays open and silent; any other credential is refused the way the API does (`200` with a
/// `401` envelope).
// Axum handlers must be async fns even when nothing awaits.
#[allow(dead_code, clippy::unused_async)]
pub async fn held_change_hints(headers: HeaderMap) -> Response {
    let bot = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| sv_credential::BotToken::parse(token).is_ok());
    if !bot {
        return Json(json!({"code": 401, "message": "unauthorized"})).into_response();
    }
    let hello = tokio_stream::iter([Ok::<_, Infallible>(
        "event: hello\ndata: {\"bot_id\":\"b\",\"workspace_id\":\"w\"}\n\n",
    )]);
    let held = tokio_stream::StreamExt::chain(hello, tokio_stream::pending());
    let mut response = Response::new(Body::from_stream(held));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response
}

/// A successful auth/me envelope for tests without a workspace-specific fixture.
#[allow(dead_code)]
pub fn live_bot() -> Json<serde_json::Value> {
    let id = uuid::Uuid::nil();
    Json(json!({"code": 0, "data": {"bot": {"bot_id": id, "workspace_id": id}}}))
}

/// API for HTTP tests that only need a live identity. Data calls fail upstream.
#[allow(dead_code)]
pub async fn identity_api(token: &'static str) -> Result<String, Box<dyn Error>> {
    let app = axum::Router::new()
        .route(
            "/api/v1/auth/me",
            axum::routing::get(move |headers: HeaderMap| async move {
                if headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer "))
                    == Some(token)
                {
                    live_bot()
                } else {
                    Json(json!({"code": 401}))
                }
            }),
        )
        .fallback(|| async { axum::http::StatusCode::SERVICE_UNAVAILABLE });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{address}"))
}
