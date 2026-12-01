//! The client side of the API's change-hint stream (`GET /api/v1/bot/change-hints`).
//!
//! The stream is Server-Sent Events. This module opens it with the caller's credential, waits for
//! `hello` and then hands out the events one at a time. It carries ids and event names only; the
//! listen hub decides what a hint means. Nothing here logs a token, an id or a payload.

use super::SylvodeClient;
use reqwest::{Client, StatusCode, header};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::Duration;
use uuid::Uuid;

/// Path of the stream on the API.
pub const HINTS_PATH: &str = "/api/v1/bot/change-hints";

/// How long the first open of a hub (request, status, `hello`) may take: it sits on the path of
/// the listen acknowledgment, which the spec wants within 5 s.
pub const FIRST_OPEN_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a reconnect inside a running hub may take; no client waits on it.
pub const RECONNECT_OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest SSE line or event payload accepted; a longer one ends the stream.
const MAX_EVENT_BYTES: usize = 16 * 1024;

/// No byte from the upstream for this long (the API sends a keep-alive every 15 s) is a drop.
const UPSTREAM_IDLE: Duration = Duration::from_secs(45);

/// Why the stream could not be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintOpenError {
    /// The API does not accept the credential (`401`).
    Unauthorized,
    /// The credential is not a bot token that may read (`403`): there is no push for it.
    NotABot,
    /// The API holds too many streams for this bot or process (`429`).
    TooMany,
    /// Anything else: the API is down, shutting down, slow or answered something unexpected.
    Unavailable,
}

/// One event of the stream, reduced to what the listen hub acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintEvent {
    /// A task of this bot changed; `None` when the hint named no valid id (anything may have
    /// changed).
    Task(Option<Uuid>),
    /// The bot's inbox changed.
    Inbox,
    /// A work item or its comments changed; `None` when the hint named no valid id.
    Issue(Option<Uuid>),
    /// An artefact draft changed; `None` when the hint named no valid id.
    Draft(Option<Uuid>),
    /// The tool surface may differ now (agent policy, project type).
    Tools,
    /// The bot's project access changed.
    AccessChanged,
    /// The credential is revoked, deactivated or expired; the stream ends.
    Revoked,
    /// The API dropped hints for this stream (back-pressure, lost listener); anything may have
    /// changed. The stream ends.
    Lagged,
    /// The API is shutting down; the stream ends.
    Shutdown,
    /// An event this client does not know; ignored.
    Unknown,
}

/// Why reading the stream failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintReadError {
    /// The connection broke.
    Transport,
    /// A line or an event was longer than [`MAX_EVENT_BYTES`].
    Oversized,
}

/// An open change-hint stream, past `hello`.
pub struct HintStream {
    response: reqwest::Response,
    parser: SseParser,
    ready: VecDeque<Frame>,
}

impl HintStream {
    /// The next event, `Ok(None)` when the API ended the stream cleanly. Cancel safe: dropping
    /// the future loses no event.
    pub async fn next_event(&mut self) -> Result<Option<HintEvent>, HintReadError> {
        loop {
            if let Some(frame) = self.ready.pop_front() {
                return Ok(Some(frame.event()));
            }
            // Keep-alive comments also prove the connection is live.
            match tokio::time::timeout(UPSTREAM_IDLE, self.response.chunk()).await {
                Ok(Ok(Some(chunk))) => self.parser.push(&chunk, &mut self.ready)?,
                Ok(Ok(None)) => return Ok(None),
                Ok(Err(_)) | Err(_) => return Err(HintReadError::Transport),
            }
        }
    }
}

/// The client used for streams: no total timeout (a stream lives as long as it lives), a bounded
/// connect time and no redirects, so the credential is never sent anywhere else.
fn stream_client() -> Option<&'static Client> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        })
        .as_ref()
}

const fn classify_code(code: i64) -> HintOpenError {
    match code {
        401 => HintOpenError::Unauthorized,
        403 => HintOpenError::NotABot,
        429 => HintOpenError::TooMany,
        _ => HintOpenError::Unavailable,
    }
}

impl SylvodeClient {
    /// Opens the change-hint stream of this client's credential and waits for `hello`.
    ///
    /// The API answers `200` with the usual envelope for errors that occur before the stream
    /// starts, and a real status for limits and shutdown; both are mapped the same way.
    pub async fn open_change_hints(&self, open_timeout: Duration) -> Result<HintStream, HintOpenError> {
        let authorization = self.authorization().map_err(|_| HintOpenError::Unauthorized)?;
        let client = stream_client().ok_or(HintOpenError::Unavailable)?;
        let url = format!("{}{HINTS_PATH}", self.base_url);
        let request = self
            .operation_headers(client.get(url))
            .header(header::AUTHORIZATION, authorization)
            .header(header::ACCEPT, "text/event-stream");
        let opened = tokio::time::timeout(open_timeout, async {
            let response = request.send().await.map_err(|_| HintOpenError::Unavailable)?;
            Self::await_hello(response).await
        })
        .await
        .map_err(|_| HintOpenError::Unavailable)?;
        if matches!(opened, Err(HintOpenError::Unauthorized)) {
            self.evict_identity().await;
        }
        opened
    }

    async fn await_hello(mut response: reqwest::Response) -> Result<HintStream, HintOpenError> {
        let status = response.status();
        if !status.is_success() {
            return Err(match status {
                StatusCode::UNAUTHORIZED => HintOpenError::Unauthorized,
                StatusCode::FORBIDDEN => HintOpenError::NotABot,
                StatusCode::TOO_MANY_REQUESTS => HintOpenError::TooMany,
                _ => HintOpenError::Unavailable,
            });
        }
        let is_stream = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        if !is_stream {
            // The envelope of an error before the stream starts; anything else is not ours.
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| HintOpenError::Unavailable)? {
                if chunk.len() > MAX_EVENT_BYTES.saturating_sub(body.len()) {
                    return Err(HintOpenError::Unavailable);
                }
                body.extend_from_slice(&chunk);
            }
            let code = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|envelope| envelope.get("code").and_then(Value::as_i64));
            return Err(code.map_or(HintOpenError::Unavailable, classify_code));
        }
        let mut parser = SseParser::default();
        let mut ready: VecDeque<Frame> = VecDeque::new();
        loop {
            if let Some(frame) = ready.pop_front() {
                return match frame.name.as_str() {
                    "hello" => Ok(HintStream {
                        response,
                        parser,
                        ready,
                    }),
                    "revoked" => Err(HintOpenError::Unauthorized),
                    _ => Err(HintOpenError::Unavailable),
                };
            }
            match response.chunk().await {
                Ok(Some(chunk)) => parser
                    .push(&chunk, &mut ready)
                    .map_err(|_| HintOpenError::Unavailable)?,
                Ok(None) | Err(_) => return Err(HintOpenError::Unavailable),
            }
        }
    }
}

/// One dispatched SSE event.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Frame {
    name: String,
    /// The `id` of a `task`, `issue` or `draft` payload, when it is a UUID. No other field is kept.
    id: Option<Uuid>,
}

impl Frame {
    fn event(&self) -> HintEvent {
        match self.name.as_str() {
            "task" => HintEvent::Task(self.id),
            "inbox" => HintEvent::Inbox,
            "issue" => HintEvent::Issue(self.id),
            "draft" => HintEvent::Draft(self.id),
            "tools" => HintEvent::Tools,
            "access_changed" => HintEvent::AccessChanged,
            "revoked" => HintEvent::Revoked,
            "lagged" => HintEvent::Lagged,
            "shutdown" => HintEvent::Shutdown,
            _ => HintEvent::Unknown,
        }
    }
}

/// An incremental SSE line parser. Only `event:` and `data:` are read; of a payload only the
/// `id` of a `task` or `issue` event survives, because the hub acts on event names and those ids.
#[derive(Default)]
struct SseParser {
    line: Vec<u8>,
    name: Option<String>,
    /// The `data:` lines of the current event, joined by a newline, bounded by [`MAX_EVENT_BYTES`].
    data: Vec<u8>,
    /// Whether a line of the current event has been seen (so an empty line dispatches).
    open: bool,
}

impl SseParser {
    fn push(&mut self, bytes: &[u8], out: &mut VecDeque<Frame>) -> Result<(), HintReadError> {
        for &byte in bytes {
            if byte == b'\n' {
                self.finish_line(out);
            } else {
                if self.line.len() >= MAX_EVENT_BYTES {
                    return Err(HintReadError::Oversized);
                }
                self.line.push(byte);
            }
        }
        Ok(())
    }

    fn finish_line(&mut self, out: &mut VecDeque<Frame>) {
        let raw = std::mem::take(&mut self.line);
        let line = raw.strip_suffix(b"\r").unwrap_or(&raw);
        if line.is_empty() {
            if self.open {
                let name = self.name.take().unwrap_or_else(|| "message".to_string());
                let id = if matches!(name.as_str(), "task" | "issue" | "draft") {
                    payload_id(&self.data)
                } else {
                    None
                };
                out.push_back(Frame { name, id });
            }
            self.open = false;
            self.name = None;
            self.data.clear();
            return;
        }
        if line.first() == Some(&b':') {
            return;
        }
        self.open = true;
        if let Some(value) = line.strip_prefix(b"event:") {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            self.name = std::str::from_utf8(value).ok().map(str::to_string);
        } else if let Some(value) = line.strip_prefix(b"data:") {
            let value = value.strip_prefix(b" ").unwrap_or(value);
            // Past the bound the payload is dropped: the id is then unknown, which the hub treats
            // as "anything may have changed".
            if self.data.len() + value.len() < MAX_EVENT_BYTES {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data.extend_from_slice(value);
            }
        }
    }
}

/// The UUID in the `id` field of an event payload, if there is one.
fn payload_id(data: &[u8]) -> Option<Uuid> {
    serde_json::from_slice::<Value>(data)
        .ok()?
        .get("id")?
        .as_str()
        .and_then(|raw| Uuid::parse_str(raw).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(chunks: &[&[u8]]) -> Result<Vec<String>, HintReadError> {
        let mut parser = SseParser::default();
        let mut out = VecDeque::new();
        for chunk in chunks {
            parser.push(chunk, &mut out)?;
        }
        Ok(out.into_iter().map(|frame| frame.name).collect())
    }

    #[test]
    fn events_are_dispatched_on_the_empty_line_whatever_the_chunking() {
        let whole = feed(&[b"event: hello\ndata: {}\n\nevent: tools\ndata: {}\n\n"]);
        assert_eq!(whole, Ok(vec!["hello".to_string(), "tools".to_string()]));
        let split = feed(&[b"eve", b"nt: to", b"ols\nda", b"ta: {}\n", b"\n"]);
        assert_eq!(split, Ok(vec!["tools".to_string()]));
    }

    #[test]
    fn comments_and_carriage_returns_are_handled() {
        let events = feed(&[b": keep-alive\n\nevent: task\r\ndata: {\"id\":\"x\"}\r\n\r\n:\n\n"]);
        assert_eq!(events, Ok(vec!["task".to_string()]));
    }

    #[test]
    fn an_event_without_a_name_is_a_message_and_unknown_to_the_hub() {
        let events = feed(&[b"data: x\n\n"]);
        assert_eq!(events, Ok(vec!["message".to_string()]));
        let frame = Frame {
            name: "message".to_string(),
            id: None,
        };
        assert_eq!(frame.event(), HintEvent::Unknown);
    }

    #[test]
    fn a_line_longer_than_the_bound_ends_the_stream() {
        let long = vec![b'a'; MAX_EVENT_BYTES + 1];
        assert_eq!(feed(&[&long]), Err(HintReadError::Oversized));
        let fits = vec![b'a'; MAX_EVENT_BYTES];
        assert!(feed(&[&fits, b"\n"]).is_ok());
    }

    #[test]
    fn every_documented_event_maps() {
        let cases = [
            ("task", HintEvent::Task(None)),
            ("inbox", HintEvent::Inbox),
            ("issue", HintEvent::Issue(None)),
            ("draft", HintEvent::Draft(None)),
            ("tools", HintEvent::Tools),
            ("access_changed", HintEvent::AccessChanged),
            ("revoked", HintEvent::Revoked),
            ("lagged", HintEvent::Lagged),
            ("shutdown", HintEvent::Shutdown),
            ("surprise", HintEvent::Unknown),
        ];
        for (name, event) in cases {
            let frame = Frame {
                name: name.to_string(),
                id: None,
            };
            assert_eq!(frame.event(), event, "{name}");
        }
    }

    #[tokio::test]
    async fn mcp1_error_envelope_accepts_the_limit_and_rejects_one_more_byte() -> Result<(), Box<dyn std::error::Error>>
    {
        use axum::{Router, routing::get};
        for (size, expected) in [
            (MAX_EVENT_BYTES, HintOpenError::TooMany),
            (MAX_EVENT_BYTES + 1, HintOpenError::Unavailable),
        ] {
            let mut body = String::from(r#"{"code":429}"#);
            body.extend(std::iter::repeat_n(' ', size - body.len()));
            let router = Router::new().route(HINTS_PATH, get(move || std::future::ready(body.clone())));
            let client = crate::client::test_api::client(crate::client::test_api::spawn(router).await?)?;
            assert_eq!(client.open_change_hints(FIRST_OPEN_TIMEOUT).await.err(), Some(expected));
        }
        Ok(())
    }

    #[test]
    fn envelope_codes_map_like_statuses() {
        assert_eq!(classify_code(401), HintOpenError::Unauthorized);
        assert_eq!(classify_code(403), HintOpenError::NotABot);
        assert_eq!(classify_code(429), HintOpenError::TooMany);
        assert_eq!(classify_code(500), HintOpenError::Unavailable);
    }
}
