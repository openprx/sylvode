//! Where a request came from, for the handling of secret values (design 4.2 step 0c, 6.1).
//!
//! The outermost layer of the router runs every request inside [`scope`], which records whether
//! the request reached the trusted proxy over HTTPS, the client address, the user agent and a
//! request id for the audit rows. Writers read it through [`current`]; code that runs outside a
//! request (a worker job, a test) finds nothing and counts as plain HTTP.

use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, Request},
    middleware::Next,
    response::Response,
};
use uuid::Uuid;

use crate::{
    error::ApiError,
    security::{client_ip, request_is_tls},
};

/// What the audit rows and the transport rule need to know about the request.
#[derive(Clone, Debug)]
pub struct Origin {
    /// The request arrived over HTTPS as vouched for by a trusted proxy.
    pub tls: bool,
    pub client_ip: IpAddr,
    pub user_agent: Option<String>,
    pub request_id: Uuid,
}

tokio::task_local! {
    static ORIGIN: Origin;
}

/// The origin of the request the current task serves, if any.
#[must_use]
pub fn current() -> Option<Origin> {
    ORIGIN.try_with(Clone::clone).ok()
}

/// Router layer: runs the rest of the request with its [`Origin`] in scope.
pub async fn scope(request: Request, next: Next) -> Response {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    let trusted = &crate::config::runtime().trusted_proxies;
    let headers = request.headers();
    let origin = Origin {
        tls: request_is_tls(headers, peer, trusted),
        client_ip: client_ip(headers, peer, trusted),
        user_agent: headers
            .get(axum::http::header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        request_id: Uuid::new_v4(),
    };
    ORIGIN.scope(origin, next.run(request)).await
}

/// Refuses setting a secret value over plain HTTP unless `[forms.secrets] allow_plain_http` is on.
pub fn ensure_secure_for_value() -> Result<(), ApiError> {
    if crate::config::runtime().forms_secrets.allow_plain_http() || current().is_some_and(|origin| origin.tls) {
        return Ok(());
    }
    Err(ApiError::bad_request_coded(
        "secret_requires_tls",
        "secret values are only accepted over HTTPS",
    ))
}

/// Refuses a reveal over plain HTTP unless `[forms.secrets] allow_plain_http` is on.
pub fn ensure_secure_for_reveal() -> Result<(), ApiError> {
    if crate::config::runtime().forms_secrets.allow_plain_http() || current().is_some_and(|origin| origin.tls) {
        return Ok(());
    }
    Err(ApiError::bad_request_coded(
        "secret_requires_tls",
        "secret values are only revealed over HTTPS",
    ))
}
