//! `SylvodeClient` request methods that surface a structured, typed failure instead of the
//! formatted `String` every `apps/mcp-server/src/tools/*.rs` handler consumes.
//!
//! Lives under `cli_app`, not `client`, on purpose. `apps/mcp-server/src/main.rs` (the
//! `mcp-server` binary) declares its own private `mod client;`/`mod server;`/`mod tools;`
//! tree rather than depending on the `mcp_server` library crate, so anything added to
//! `client/mod.rs` is physically compiled twice: once for the `mcp_server` library (which
//! `cli_app` and the `sylvode` binary use) and once again for the `mcp-server` binary's own
//! private copy, which declares no `mod cli_app;` at all. A `pub` item in a `bin` crate gets
//! no "part of the public API" exemption from the dead-code lint the way a `lib` crate's does
//! (a binary has no downstream consumer), so anything under `client/` that only `cli_app`
//! calls would report as dead code in that duplicate copy — the repository's "zero dead code"/"zero
//! warnings" rule with no honest way to silence it locally (`#[allow(dead_code)]` is banned by
//! the same rule). Placing the structured-error surface here instead means the `mcp-server`
//! binary's private module tree, which never declares `cli_app`, never compiles this file at
//! all, so it never sees these items as unreachable in the first place.
//!
//! `SylvodeClient::client`/`base_url`/`operation_headers`/`authorization` are `pub(crate)`
//! (`client/mod.rs`) so this module can build requests the exact same way
//! `SylvodeClient::send` does, without a second private copy of that wiring. The `{code,...}`
//! envelope classification itself (`envelope_outcome` below) is a second, independent copy of
//! what `client::check_response_envelope` already does, for the same reason: sharing that
//! classification would mean sharing a type whose `error_code`/`details` fields only this
//! module's copy ever reads, which is exactly the "field never read" duplicate-compilation
//! trap this module's own doc comment above describes for whole items. Two small, independent
//! implementations of the same `{code,message,error_code,details}` shape is the honest
//! trade-off; both are exercised by this crate's own tests.

use crate::client::{SylvodeClient, rejected_request_error};
use reqwest::RequestBuilder;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// What kind of JSON value a malformed response body turned out to be, for the same
/// diagnostic `client::check_response_envelope` reports.
const fn describe_json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "an empty body",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Detects an HTTP `202 Accepted` held-write response (`approval_required` or `data.approval.draft_id`)
/// so callers never mistake a held write for an applied success.
pub(crate) fn approval_required_error(status: reqwest::StatusCode, payload: &Value) -> Option<StructuredApiError> {
    if status != reqwest::StatusCode::ACCEPTED {
        return None;
    }
    let approval = payload.pointer("/data/approval").and_then(Value::as_object);
    let draft_id = approval
        .and_then(|obj| obj.get("draft_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let is_approval = payload.get("message").and_then(Value::as_str) == Some("approval_required") || draft_id.is_some();
    if !is_approval {
        return None;
    }
    let approval_status = approval
        .and_then(|obj| obj.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("pending")
        .to_owned();
    let expires_at = approval
        .and_then(|obj| obj.get("expires_at"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let review_path = approval
        .and_then(|obj| obj.get("review_path"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let message = draft_id.as_deref().map_or_else(
        || format!("NOT APPLIED YET: write held for approval (status {approval_status})"),
        |id| format!("NOT APPLIED YET: write held for approval (draft {id}, status {approval_status})"),
    );
    Some(StructuredApiError {
        code: Some(202),
        message,
        error_code: Some("approval_required".to_owned()),
        details: Some(serde_json::json!({
            "draft_id": draft_id,
            "status": approval_status,
            "expires_at": expires_at,
            "review_path": review_path,
            "raw": payload,
        })),
        local_input: false,
    })
}

/// This module's own copy of `client::check_response_envelope`'s classification, returning the
/// full `{code,message,error_code,details}` shape instead of a formatted string. See this
/// module's doc comment for why it is not shared.
fn envelope_outcome(payload: &Value, path: &str) -> Result<(), StructuredApiError> {
    let Some(envelope) = payload.as_object() else {
        return Err(StructuredApiError::transport(format!(
            "Malformed response from {path}: expected a {{code, message, data}} envelope, got {}",
            describe_json_kind(payload)
        )));
    };
    match envelope.get("code").and_then(Value::as_i64) {
        Some(0) => Ok(()),
        Some(code) => {
            let message = envelope
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown API error")
                .to_string();
            let error_code = envelope.get("error_code").and_then(Value::as_str).map(str::to_string);
            let details = envelope.get("details").cloned();
            Err(StructuredApiError {
                code: Some(code),
                message,
                error_code,
                details,
                local_input: false,
            })
        }
        None => Err(StructuredApiError::transport(format!(
            "Malformed response from {path}: the {{code, message, data}} envelope carries no integer `code`"
        ))),
    }
}

/// The message for a request that got no response at all (DNS, connect, TLS or timeout).
///
/// `reqwest`'s own `Display` stops at "error sending request for url (...)", which hides the one
/// thing an operator needs: *why* nothing answered. The source chain carries it ("Connection
/// refused", "dns error", "operation timed out"), so it is spelled out here. It travels under the
/// CLI-local code `network_error` (see `CliError::network`).
fn unreachable_message(base_url: &str, error: &reqwest::Error) -> String {
    let mut causes: Vec<String> = Vec::new();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !text.is_empty() && !causes.iter().any(|seen| seen.contains(&text)) {
            causes.push(text);
        }
        source = cause.source();
    }
    let kind = if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "the connection failed"
    } else {
        "the request could not be sent"
    };
    let detail = if causes.is_empty() {
        error.to_string()
    } else {
        causes.join(": ")
    };
    format!(
        "network failure: no response from the API at {base_url}; {kind} ({detail}). This is a temporary \
         failure, not a server drain: retry once the API is reachable"
    )
}

/// Structured API-call failure.
///
/// Additive next to the String-returning `get`/`post`/`put` `apps/mcp-server/src/tools/*.rs`
/// keeps using. `code` is `None` when the failure never reached a business decision at all
/// (transport failure, a non-2xx status from something in front of the API, a non-JSON body,
/// or a payload that is not the `{code,...}` envelope shape) — the same bucket
/// `cli_app::error::CliError::network` reports. `error_code` and `details` are only ever
/// populated from a real `{code,...}` envelope and mirror `apps/api/src/error.rs`'s
/// `ApiErrorKind::stable_code()`/`ApiError::Typed`'s `details` verbatim; an endpoint that has
/// not migrated to `ApiError::typed` yet answers with `error_code: None`, which callers must
/// treat as "no stable discriminant available", not as success.
#[derive(Debug, Clone)]
pub struct StructuredApiError {
    pub code: Option<i64>,
    pub message: String,
    pub error_code: Option<String>,
    pub details: Option<Value>,
    /// The request was never sent because of a local problem — no bot token configured, a
    /// package file that cannot be opened — which `cli_app::error::CliError` reports as a
    /// usage error (exit 2, "未发请求") rather than as a network failure.
    pub local_input: bool,
}

impl StructuredApiError {
    /// No response from the API (see `CliError::network`).
    const fn transport(message: String) -> Self {
        Self {
            code: None,
            message,
            error_code: None,
            details: None,
            local_input: false,
        }
    }

    /// A local problem that stopped the request before anything was sent.
    const fn local(message: String) -> Self {
        Self {
            code: None,
            message,
            error_code: None,
            details: None,
            local_input: true,
        }
    }
}

impl SylvodeClient {
    /// Same request/response handling as `SylvodeClient::send` (`client/mod.rs`), but surfaces
    /// [`StructuredApiError`] instead of collapsing it to a formatted string — see that type's
    /// doc comment. Used only by `cli_app`'s `sylvode` dispatch today; every other call site
    /// keeps going through `SylvodeClient::get`/`post`/`put`.
    async fn send_structured<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
        path: &str,
    ) -> Result<T, StructuredApiError> {
        let resp = self
            .operation_headers(request)
            .header(
                "Authorization",
                self.authorization().map_err(StructuredApiError::local)?,
            )
            .send()
            .await
            .map_err(|e| StructuredApiError::transport(unreachable_message(&self.base_url, &e)))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| StructuredApiError::transport(format!("Failed to read response body from {path}: {e}")))?;

        if !status.is_success() {
            return Err(StructuredApiError::transport(rejected_request_error(
                status, path, &body,
            )));
        }

        let payload: Value = if body.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&body).map_err(|e| {
                StructuredApiError::transport(format!("Failed to deserialize response from {path}: {e}"))
            })?
        };

        if let Some(approval_error) = approval_required_error(status, &payload) {
            return Err(approval_error);
        }

        envelope_outcome(&payload, path)?;
        serde_json::from_value(payload)
            .map_err(|e| StructuredApiError::transport(format!("Failed to deserialize response from {path}: {e}")))
    }

    pub async fn get_structured<T: DeserializeOwned>(&self, path: &str) -> Result<T, StructuredApiError> {
        let url = format!("{}{path}", self.base_url);
        self.send_structured(self.client.get(&url), path).await
    }

    pub async fn post_structured<T: DeserializeOwned, B: Serialize + Sync>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, StructuredApiError> {
        let url = format!("{}{path}", self.base_url);
        self.send_structured(self.client.post(&url).json(body), path).await
    }

    pub async fn post_package_file_structured<T: DeserializeOwned>(
        &self,
        path: &str,
        package_path: &std::path::Path,
        idempotency_key: &str,
    ) -> Result<T, StructuredApiError> {
        let file = tokio::fs::File::open(package_path).await.map_err(|error| {
            StructuredApiError::local(format!("Failed to open {}: {error}", package_path.display()))
        })?;
        let length = file
            .metadata()
            .await
            .map_err(|error| StructuredApiError::local(format!("Failed to stat {}: {error}", package_path.display())))?
            .len();
        let stream = tokio_util::io::ReaderStream::new(file);
        let body = reqwest::Body::wrap_stream(stream);
        let file_name = package_path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("flow-package.zip");
        let part = reqwest::multipart::Part::stream_with_length(body, length)
            .file_name(file_name.to_string())
            .mime_str("application/vnd.sylvode.flow-package+zip;version=1")
            .map_err(|error| StructuredApiError::local(format!("Failed to build package upload: {error}")))?;
        let form = reqwest::multipart::Form::new().part("package", part);
        let url = format!("{}{path}", self.base_url);
        self.send_structured(
            self.client
                .post(&url)
                .header("Idempotency-Key", idempotency_key)
                .multipart(form),
            path,
        )
        .await
    }

    pub async fn put_structured<T: DeserializeOwned, B: Serialize + Sync>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, StructuredApiError> {
        let url = format!("{}{path}", self.base_url);
        self.send_structured(self.client.put(&url).json(body), path).await
    }

    pub async fn delete_structured_with_idempotency<T: DeserializeOwned>(
        &self,
        path: &str,
        idempotency_key: &str,
    ) -> Result<T, StructuredApiError> {
        let url = format!("{}{path}", self.base_url);
        self.send_structured(
            self.client.delete(&url).header("Idempotency-Key", idempotency_key),
            path,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use crate::cli_app::error::{CliError, exit};
    use crate::cli_app::render::failure_envelope;
    use axum::{Json, Router, http::StatusCode, routing::post};
    use serde_json::{Value, json};

    #[tokio::test]
    async fn approval_required_http_202_becomes_structured_cli_error() -> Result<(), Box<dyn std::error::Error>> {
        let draft_id = "11111111-1111-4111-8111-111111111111";
        let router = Router::new().route(
            "/api/v2/flow/objects",
            post(move || async move {
                (
                    StatusCode::ACCEPTED,
                    Json(json!({
                        "code": 0,
                        "message": "approval_required",
                        "data": {
                            "approval": {
                                "draft_id": draft_id,
                                "status": "pending",
                                "expires_at": "2026-12-31T00:00:00Z",
                                "review_path": "/workspace/ws/projects/p/settings/drafts?draft=11111111-1111-4111-8111-111111111111"
                            }
                        }
                    })),
                )
            }),
        );
        let base_url = crate::client::test_api::spawn(router).await?;
        let client = crate::client::test_api::client(base_url)?;

        let err = client
            .post_structured::<Value, _>("/api/v2/flow/objects", &json!({"title": "held"}))
            .await
            .expect_err("HTTP 202 approval_required must not return Ok");
        let cli_err = CliError::from_structured(err);

        assert_eq!(cli_err.code, "approval_required");
        assert_eq!(cli_err.exit, exit::APPROVAL_REQUIRED);
        assert_eq!(cli_err.exit, crate::cli::APPROVAL_REQUIRED_EXIT);
        assert!(!cli_err.recoverable);
        assert!(cli_err.message.contains(draft_id), "{}", cli_err.message);

        let rendered: Value = serde_json::from_str(&failure_envelope("objects.create", &cli_err, "req-1"))?;
        assert_eq!(rendered["ok"], json!(false));
        assert_eq!(rendered["approval_required"], json!(true));
        assert_eq!(rendered["draft_id"], json!(draft_id));
        assert_eq!(rendered["status"], json!("pending"));
        assert_eq!(rendered["error"]["code"], json!("approval_required"));
        Ok(())
    }
}
