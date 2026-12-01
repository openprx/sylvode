//! A stand-in Sylvode API and a launcher for the shipped `mcp-server` binary, for the end-to-end
//! tests of the multi round-trip flows, the tasks extension and the listen streams.
//!
//! The stand-in speaks the few routes those flows touch, records every request, and keeps the state
//! a test flips (a draft's status, whether a secret is set, whether writes are held for approval).
//! It stands in for lane B's API: the 202 `approval_required` body, the draft view and the
//! `withdraw` route follow the shared contract.

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, Method, Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::error::Error;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};

pub const WS: &str = "3a9f5c42-81de-4e07-b6a1-5c2e90d47f38";
pub const PROJECT: &str = "7d1c2f0e-4b6a-4c55-9a3e-0f2d8b1a6c11";
pub const FORM: &str = "5b1e2d3c-1a2b-4c3d-8e4f-0a1b2c3d4e5f";
pub const RECORD: &str = "6c2f3e4d-2b3c-4d4e-9f50-1b2c3d4e5f60";
pub const ITEM: &str = "8e4a5f60-4d5e-4f60-8172-3d4e5f607182";
pub const DRAFT: &str = "9f5b6071-5e6f-4071-9283-4e5f60718293";
pub const BOT_A: &str = "a0000000-0000-4000-8000-00000000000a";
pub const BOT_B: &str = "b0000000-0000-4000-8000-00000000000b";
pub const KEY_HEX: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
pub const PUBLIC_URL: &str = "https://sv.example";
pub const META: &str = "io.modelcontextprotocol/protocolVersion";
pub const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";

/// The mutable state of the stand-in.
pub struct StandState {
    pub secret_set: bool,
    /// Answer `PUT /api/v1/issues/{id}` with `202 approval_required`.
    pub hold_writes: bool,
    /// What `GET /api/v1/drafts/{id}` returns as `data`.
    pub draft: Value,
    /// Records created (non-refused `POST .../records`).
    pub records: usize,
    /// What `GET /api/v1/ai/tasks/active` returns as `data`: an array of task views.
    pub active_tasks: Value,
    /// One sender per open change-hints stream.
    pub hints: Vec<tokio::sync::mpsc::UnboundedSender<String>>,
}

/// The stand-in: a request log and its state.
pub struct Stand {
    pub log: Mutex<Vec<String>>,
    pub state: Mutex<StandState>,
}

impl Stand {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::new(Vec::new()),
            state: Mutex::new(StandState {
                secret_set: false,
                hold_writes: false,
                draft: pending_draft(),
                records: 0,
                active_tasks: json!([]),
                hints: Vec::new(),
            }),
        })
    }

    /// How many requests started with `prefix` (`"DELETE /api/v1/issues/"`).
    pub fn count(&self, prefix: &str) -> usize {
        self.log.lock().iter().filter(|line| line.starts_with(prefix)).count()
    }

    pub fn set_draft(&self, draft: Value) {
        self.state.lock().draft = draft;
    }

    /// Sends one `event:` frame down every open change-hints stream.
    pub fn push_hint(&self, name: &str, data: &Value) {
        let frame = format!("event: {name}\ndata: {data}\n\n");
        self.state
            .lock()
            .hints
            .retain(|sender| sender.send(frame.clone()).is_ok());
    }
}

pub fn pending_draft() -> Value {
    json!({
        "id": DRAFT, "kind": "layout", "project_id": PROJECT, "status": "pending",
        "created_at": "2026-12-01T10:30:00Z", "review": null, "result": null,
        "author": {"kind": "bot", "id": BOT_A}
    })
}

fn envelope(data: &Value) -> Response {
    axum::Json(json!({"code": 0, "message": "ok", "data": data})).into_response()
}

fn refusal(code: u16, message: &str) -> Response {
    axum::Json(json!({"code": code, "message": message, "error_code": "refused"})).into_response()
}

fn bearer(headers: &HeaderMap) -> String {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_string()
}

fn form_document() -> Value {
    json!({
        "id": FORM, "project_id": PROJECT,
        "schema": {"fields": [
            {"key": "company", "type": "text", "label": "Company", "required": true},
            {"key": "api_key", "type": "secret", "label": "API key"}
        ]}
    })
}

async fn handle(State(stand): State<Arc<Stand>>, request: Request<Body>) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let headers = request.headers().clone();
    let body = to_bytes(request.into_body(), 1 << 20).await.unwrap_or_default();
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    stand.log.lock().push(format!("{method} {path}"));
    let token = bearer(&headers);
    route(&stand, &method, &path, &token, &payload)
}

#[allow(clippy::too_many_lines)]
fn route(stand: &Stand, method: &Method, path: &str, token: &str, payload: &Value) -> Response {
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), segments.as_slice()) {
        ("GET", ["api", "v1", "auth", "me"]) => {
            let bot = if token == sv_credential::test_support::shaped(72) {
                BOT_B
            } else {
                BOT_A
            };
            envelope(&json!({"bot": {"bot_id": bot, "workspace_id": WS}, "user": {"id": WS}}))
        }
        ("GET", ["api", "v1", "bot", "change-hints"]) => {
            // Only a bot token has a hint stream; a user token is a valid credential without push.
            if sv_credential::BotToken::parse(token).is_ok() {
                hints_stream(stand)
            } else {
                StatusCode::FORBIDDEN.into_response()
            }
        }
        ("GET", ["api", "v1", "projects", _, "agent-policy"]) => envelope(&json!({})),
        ("GET", ["api", "v1", "comments", id]) => envelope(&json!({"id": id, "project_id": PROJECT})),
        ("GET", ["api", "v1", "issues", id]) => envelope(&json!({"id": id, "project_id": PROJECT})),
        ("PUT", ["api", "v2", "flow", "objects", id, "inheritance"]) => {
            if stand.state.lock().hold_writes {
                return held_response();
            }
            envelope(&json!({"object_id": id, "applied": true}))
        }
        ("DELETE", ["api", "v1", "issues", _]) => envelope(&json!({"deleted": true})),
        ("PUT", ["api", "v1", "issues", id]) => {
            if stand.state.lock().hold_writes {
                return held_response();
            }
            envelope(&json!({"id": id, "updated": true}))
        }
        ("GET", ["api", "v1", "forms", _]) => envelope(&form_document()),
        ("POST", ["api", "v1", "forms", _, "records"]) => {
            let company = payload.pointer("/values/company").and_then(Value::as_str);
            if company.is_none() {
                return refusal(400, "validation failed: company (required)");
            }
            stand.state.lock().records += 1;
            envelope(&json!({"id": RECORD, "project_id": PROJECT, "form_id": FORM, "values": {"company": company}}))
        }
        ("GET", ["api", "v1", "form-records", _]) => {
            let set = stand.state.lock().secret_set;
            envelope(&json!({
                "id": RECORD, "project_id": PROJECT, "form_id": FORM, "values": {"company": "Acme"},
                "secrets": {"api_key": {"set": set, "updated_at": null, "updated_by": null, "unavailable": false}}
            }))
        }
        ("GET", ["api", "v1", "drafts", _]) => envelope(&stand.state.lock().draft.clone()),
        ("POST", ["api", "v1", "drafts", _, "withdraw"]) => {
            let mut state = stand.state.lock();
            let status = state
                .draft
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            match status.as_str() {
                "pending" => {
                    state.draft["status"] = json!("cancelled");
                    envelope(&json!({"status": "cancelled"}))
                }
                "cancelled" => envelope(&json!({"status": "cancelled"})),
                other => refusal(409, &format!("draft_not_pending: {other}")),
            }
        }
        ("POST", ["api", "v1", "layouts", "drafts"]) | ("POST", ["api", "v1", "drafts"]) => {
            stand.state.lock().draft = pending_draft();
            envelope(&json!({"id": DRAFT, "status": "pending"}))
        }
        ("GET", ["api", "v1", "ai", "tasks", "active"]) => envelope(&stand.state.lock().active_tasks.clone()),
        _ => envelope(&json!({"items": [], "total": 0})),
    }
}

/// The `202 approval_required` answer of a held write.
fn held_response() -> Response {
    (
        StatusCode::ACCEPTED,
        axum::Json(json!({
            "code": 0, "message": "approval_required",
            "data": {"approval": {
                "draft_id": DRAFT, "status": "pending", "expires_at": "2099-01-01T00:00:00Z",
                "review_path": format!("/workspace/{WS}/projects/{PROJECT}/settings/drafts?draft={DRAFT}")
            }}
        })),
    )
        .into_response()
}

fn hints_stream(stand: &Stand) -> Response {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    stand.state.lock().hints.push(sender);
    let hello = tokio_stream::iter([Ok::<_, Infallible>(format!(
        "event: hello\ndata: {{\"bot_id\":\"{BOT_A}\",\"workspace_id\":\"{WS}\"}}\n\n"
    ))]);
    let events = tokio_stream::StreamExt::map(
        tokio_stream::wrappers::UnboundedReceiverStream::new(receiver),
        Ok::<_, Infallible>,
    );
    let stream = tokio_stream::StreamExt::chain(hello, events);
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response
}

/// Starts the stand-in on a free port and returns its base URL.
pub async fn spawn(stand: Arc<Stand>) -> Result<String, Box<dyn Error>> {
    let router = Router::new().fallback(handle).with_state(stand);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(format!("http://{address}"))
}

/// One `[mcp]` configuration of the shipped server.
pub struct Options<'a> {
    pub input_required: bool,
    /// Write the `[mcp.state]` key ring (tasks on) or not.
    pub key_ring: bool,
    /// `full` lists the registry; `search` is the deployment default.
    pub tool_mode: &'a str,
    /// Extra lines appended to `[mcp]`.
    pub extra: &'a str,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            input_required: true,
            key_ring: true,
            tool_mode: "full",
            extra: "",
        }
    }
}

/// The shipped `mcp-server` serving HTTP against a stand-in API, with its log captured.
pub struct Mcp {
    child: Child,
    pub base: String,
    pub http: reqwest::Client,
    log_path: PathBuf,
    dir: PathBuf,
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Mcp {
    pub async fn start(api_url: &str, options: &Options<'_>) -> Result<Self, Box<dyn Error>> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sylvode-mcp-mrtr-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir)?;
        let bind = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            listener.local_addr()?.to_string()
        };
        let mut source = format!(
            "[database]\nurl = \"postgres://sylvode:e2e-unused-password@127.0.0.1:5432/sylvode\"\n\n\
             [auth]\njwt_secret = \"e2e-jwt-secret-unused-by-the-mcp-server\"\n\n\
             [logging]\nfilter = \"info\"\nformat = \"text\"\n\n\
             [server]\npublic_url = \"{PUBLIC_URL}\"\n\n\
             [mcp]\napi_url = \"{api_url}\"\ntransport = \"http\"\nbind_addr = \"{bind}\"\ntool_mode = \"{}\"\n\
             input_required = {}\n{}\n",
            options.tool_mode, options.input_required, options.extra
        );
        if options.key_ring {
            source.push_str(&format!(
                "[mcp.state]\nactive_key = \"k1\"\nkeys = {{ k1 = \"{KEY_HEX}\" }}\n"
            ));
        }
        let config = dir.join("sylvode.toml");
        std::fs::write(&config, source)?;
        let log_path = dir.join("server.log");
        let log = std::fs::File::create(&log_path)?;
        let child = Command::new(env!("CARGO_BIN_EXE_mcp-server"))
            .args(["serve", "--config"])
            .arg(&config)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .kill_on_drop(true)
            .spawn()?;
        let server = Self {
            child,
            base: format!("http://{bind}"),
            http: reqwest::Client::new(),
            log_path,
            dir,
        };
        for _ in 0..200 {
            if server
                .http
                .get(format!("{}/health", server.base))
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                return Ok(server);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err("server never became ready".into())
    }

    /// The captured server log so far, without terminal colour codes.
    pub fn log(&self) -> String {
        let raw = std::fs::read_to_string(&self.log_path).unwrap_or_default();
        let mut clean = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(character) = chars.next() {
            if character == '\u{1b}' {
                for skipped in chars.by_ref() {
                    if skipped.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                clean.push(character);
            }
        }
        clean
    }

    pub fn url(&self) -> String {
        format!("{}/mcp/rpc", self.base)
    }

    /// A modern request: `_meta` with the protocol version and `caps`, the `Mcp-*` headers set.
    pub async fn modern(
        &self,
        token: &str,
        method: &str,
        mut params: Value,
        caps: &Value,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        if let Some(fields) = params.as_object_mut() {
            fields.insert("_meta".to_string(), json!({META: "2026-07-28", META_CAPS: caps}));
        }
        let name = params
            .get("name")
            .or_else(|| params.get("taskId"))
            .or_else(|| params.get("uri"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut request = self
            .http
            .post(self.url())
            .bearer_auth(token)
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", method)
            .json(&body);
        if let Some(name) = name
            && matches!(
                method,
                "tools/call" | "resources/read" | "tasks/get" | "tasks/update" | "tasks/cancel"
            )
        {
            request = request.header("Mcp-Name", name);
        }
        let response = request.send().await?;
        let status = response.status();
        let answer: Value = response.json().await?;
        Ok((status, answer))
    }

    /// A modern `subscriptions/listen` request; the raw response, so the caller reads the event
    /// stream (or the error body) itself.
    pub async fn listen(
        &self,
        token: &str,
        notifications: Value,
        caps: &Value,
    ) -> Result<reqwest::Response, Box<dyn Error>> {
        let body = json!({
            "jsonrpc": "2.0", "id": 7, "method": "subscriptions/listen",
            "params": {"notifications": notifications, "_meta": {META: "2026-07-28", META_CAPS: caps}}
        });
        Ok(self
            .http
            .post(self.url())
            .bearer_auth(token)
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "subscriptions/listen")
            .json(&body)
            .send()
            .await?)
    }

    /// A legacy request (no `_meta`).
    pub async fn legacy(&self, token: &str, method: &str, params: Value) -> Result<Value, Box<dyn Error>> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        Ok(self
            .http
            .post(self.url())
            .bearer_auth(token)
            .json(&body)
            .send()
            .await?
            .json()
            .await?)
    }

    /// `tools/call` in the modern era; the JSON-RPC answer.
    pub async fn call(
        &self,
        token: &str,
        caps: &Value,
        name: &str,
        arguments: &Value,
        extra: Value,
    ) -> Result<Value, Box<dyn Error>> {
        let mut params = json!({"name": name, "arguments": arguments});
        if let (Some(fields), Some(more)) = (params.as_object_mut(), extra.as_object()) {
            for (key, value) in more {
                fields.insert(key.clone(), value.clone());
            }
        }
        Ok(self.modern(token, "tools/call", params, caps).await?.1)
    }

    pub fn stop(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// Every capability a full client declares.
pub fn full_caps() -> Value {
    json!({"elicitation": {"form": {}, "url": {}}, "extensions": {"io.modelcontextprotocol/tasks": {}}})
}

/// Reads the next SSE event (`data:` payload) within `limit`; `None` when none arrives in time or the
/// stream ends. Comment lines are skipped.
pub async fn next_event(
    response: &mut reqwest::Response,
    buffer: &mut String,
    limit: Duration,
) -> Result<Option<Value>, Box<dyn Error>> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if let Some(end) = buffer.find("\n\n") {
            let block: String = buffer.drain(..end + 2).collect();
            let data: Vec<&str> = block.lines().filter_map(|line| line.strip_prefix("data:")).collect();
            if data.is_empty() {
                continue;
            }
            return Ok(Some(serde_json::from_str(data.join("\n").trim())?));
        }
        let Ok(chunk) = tokio::time::timeout_at(deadline, response.chunk()).await else {
            return Ok(None);
        };
        match chunk? {
            Some(chunk) => buffer.push_str(&String::from_utf8_lossy(&chunk)),
            None => return Ok(None),
        }
    }
}
