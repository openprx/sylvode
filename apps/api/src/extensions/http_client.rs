//! Controlled outbound HTTP client for Stage 2 plugins.
//!
//! Enforces exact-host egress grants, `PolicyResolver` + `no_proxy()` SSRF guards, no redirects,
//! bounded response size/timeout, host-side `{{secret:<key>}}` header interpolation, and
//! deterministic secret leak scrubbing.

use std::sync::Arc;
use std::time::Duration;

use platform::timestamp::Timestamp;
use reqwest::Method as HttpMethod;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::error::ApiError;
use crate::extensions::secrets::{
    PluginSecretKeyRing, PluginSecretValue, load_all_decrypted_secrets, load_decrypted_secret, record_secret_audit,
    scrub_secret_bytes, scrub_secrets, validate_secret_key,
};
use crate::outbound::{BlockedFn, Lookup, PolicyResolver, SystemLookup, is_blocked_ip};

/// Hard cap on outbound response body bytes (2 MiB).
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Hard cap on outbound request timeout (15 seconds).
pub const MAX_TIMEOUT_MS: u64 = 15_000;
/// Default outbound request timeout (10 seconds).
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// TCP/TLS connect timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Allowed HTTP methods for egress grants.
const ALLOWED_HTTP_METHODS: [&str; 6] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// A stored row from `installation_egress_grants`.
#[derive(Debug, Clone, Serialize, Deserialize, FromQueryResult)]
pub struct EgressGrantRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub installation_id: Uuid,
    pub host: String,
    pub allowed_methods: Vec<String>,
    pub path_prefixes: Vec<String>,
    pub approved_by: Option<Uuid>,
    pub approved_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
}

/// Request sent through the controlled plugin outbound HTTP client.
#[derive(Debug, Clone)]
pub struct PluginHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: Option<u64>,
    /// Explicit `(header_name, secret_key)` injections in addition to `{{secret:<key>}}` placeholders.
    pub secret_injections: Vec<(String, String)>,
}

/// Scrubbed outbound HTTP response returned to a plugin host caller.
#[derive(Debug, Clone)]
pub struct PluginHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Why an outbound plugin HTTP call was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum EgressError {
    #[error("invalid outbound URL: {0}")]
    InvalidUrl(String),
    #[error("only https URLs are permitted for plugin egress")]
    HttpsRequired,
    #[error("outbound URL host is forbidden: {0}")]
    ForbiddenHost(String),
    #[error("outbound host, method, or path is not covered by an active egress grant")]
    NotGranted,
    #[error("secret placeholder is invalid or not permitted here: {0}")]
    InvalidSecretPlaceholder(String),
    #[error("referenced plugin secret `{0}` is not configured for this installation")]
    MissingSecret(String),
    #[error("outbound redirects are not allowed for plugin egress")]
    RedirectBlocked,
    #[error("outbound response exceeded the 2 MiB limit")]
    ResponseTooLarge,
    #[error("outbound HTTP request failed: {0}")]
    Transport(String),
    #[error("internal egress error: {0}")]
    Internal(String),
}

/// Validates and normalizes an egress hostname via [`sv_package::is_valid_egress_host`].
///
/// Requires an exact lowercase public DNS name with no wildcards, IP literals, numeric/octal IP
/// aliases, `localhost`, `.local`, `.internal`, `.localdomain`, `.arpa`, or `.invalid`.
pub fn normalize_and_validate_egress_host(raw: &str) -> Result<String, ApiError> {
    let host = raw.trim().to_ascii_lowercase();
    if !sv_package::is_valid_egress_host(&host) {
        return Err(ApiError::BadRequest(
            "egress host must be a valid exact public DNS hostname (no wildcards, ports, IPs, localhost, .local, .internal, .localdomain, .arpa, or .invalid)".to_string(),
        ));
    }
    Ok(host)
}

/// Validates an egress grant's HTTP methods.
pub fn normalize_allowed_methods(methods: &[String]) -> Result<Vec<String>, ApiError> {
    if methods.is_empty() {
        return Ok(vec!["GET".to_string(), "POST".to_string()]);
    }
    let mut out = Vec::with_capacity(methods.len());
    for method in methods {
        let upper = method.trim().to_ascii_uppercase();
        if !ALLOWED_HTTP_METHODS.contains(&upper.as_str()) {
            return Err(ApiError::BadRequest(format!("unsupported HTTP method `{method}`")));
        }
        if !out.contains(&upper) {
            out.push(upper);
        }
    }
    Ok(out)
}

fn has_forbidden_path_traversal(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    path.split('/').any(|seg| seg == ".." || seg == ".")
        || path.contains('\\')
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
        || lower.contains("%25")
        || lower.contains("%00")
}

/// Validates an egress grant's path prefixes.
pub fn normalize_path_prefixes(prefixes: &[String]) -> Result<Vec<String>, ApiError> {
    if prefixes.is_empty() {
        return Ok(vec!["/".to_string()]);
    }
    let mut out = Vec::with_capacity(prefixes.len());
    for prefix in prefixes {
        let trimmed = prefix.trim();
        if !trimmed.starts_with('/')
            || trimmed.contains("..")
            || trimmed.contains('?')
            || trimmed.contains('#')
            || has_forbidden_path_traversal(trimmed)
        {
            return Err(ApiError::BadRequest(format!(
                "path_prefix `{prefix}` must start with `/` and contain no traversal or query"
            )));
        }
        if !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

/// Checks whether a parsed URL path matches a granted prefix without path traversal.
#[must_use]
pub fn path_matches_prefixes(path: &str, prefixes: &[String]) -> bool {
    if has_forbidden_path_traversal(path) {
        return false;
    }
    prefixes.iter().any(|prefix| {
        if prefix == "/" {
            true
        } else if prefix.ends_with('/') {
            path.starts_with(prefix.as_str())
        } else {
            path == prefix.as_str()
                || path
                    .strip_prefix(prefix.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        }
    })
}

/// Pure policy check verifying scheme, host, method, and path against active egress grants.
pub fn check_egress_policy(
    raw_url: &str,
    method: &str,
    grants: &[EgressGrantRow],
    allow_http_for_test: bool,
) -> Result<(reqwest::Url, HttpMethod, String), EgressError> {
    if raw_url.contains("{{secret:") {
        return Err(EgressError::InvalidSecretPlaceholder(
            "secret placeholders are only allowed inside HTTP headers, never in URLs".to_string(),
        ));
    }
    let url = reqwest::Url::parse(raw_url.trim()).map_err(|err| EgressError::InvalidUrl(err.to_string()))?;
    let scheme_ok = url.scheme() == "https" || (allow_http_for_test && url.scheme() == "http");
    if !scheme_ok {
        return Err(EgressError::HttpsRequired);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(EgressError::InvalidUrl(
            "embedded URL credentials are forbidden".to_string(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| EgressError::InvalidUrl("URL must contain a host".to_string()))?
        .to_ascii_lowercase();
    if !allow_http_for_test {
        if url.port().is_some_and(|p| p != 443) {
            return Err(EgressError::InvalidUrl(
                "non-standard HTTPS ports are forbidden for plugin egress".to_string(),
            ));
        }
        normalize_and_validate_egress_host(&host).map_err(|err| EgressError::ForbiddenHost(err.to_string()))?;
    }
    let method_upper = method.trim().to_ascii_uppercase();
    let parsed_method = HttpMethod::from_bytes(method_upper.as_bytes())
        .map_err(|_| EgressError::InvalidUrl(format!("invalid HTTP method `{method}`")))?;

    let matched = grants.iter().any(|grant| {
        grant.revoked_at.is_none()
            && grant.host.eq_ignore_ascii_case(&host)
            && grant
                .allowed_methods
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(&method_upper))
            && path_matches_prefixes(url.path(), &grant.path_prefixes)
    });
    if !matched {
        return Err(EgressError::NotGranted);
    }
    Ok((url, parsed_method, host))
}

/// Extracts every `{{secret:<key>}}` placeholder name referenced in a header value.
pub fn extract_secret_placeholders(value: &str) -> Result<Vec<String>, EgressError> {
    let mut keys = Vec::new();
    let mut cursor = value;
    while let Some(start) = cursor.find("{{secret:") {
        let after_prefix = cursor
            .get(start + "{{secret:".len()..)
            .ok_or_else(|| EgressError::InvalidSecretPlaceholder("unterminated placeholder".to_string()))?;
        let Some(end) = after_prefix.find("}}") else {
            return Err(EgressError::InvalidSecretPlaceholder(
                "unterminated {{secret:...}} placeholder".to_string(),
            ));
        };
        let key = after_prefix
            .get(..end)
            .ok_or_else(|| EgressError::InvalidSecretPlaceholder("empty secret key".to_string()))?;
        validate_secret_key(key).map_err(|_| EgressError::InvalidSecretPlaceholder(key.to_owned()))?;
        if !keys.iter().any(|existing| existing == key) {
            keys.push(key.to_owned());
        }
        cursor = after_prefix.get(end + 2..).unwrap_or("");
    }
    Ok(keys)
}

/// Lists active (or all) egress grants for an installation.
pub async fn list_egress_grants(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    include_revoked: bool,
) -> Result<Vec<EgressGrantRow>, ApiError> {
    let sql = if include_revoked {
        "SELECT id, workspace_id, installation_id, host, allowed_methods, path_prefixes,
                approved_by, approved_at, revoked_at
         FROM installation_egress_grants
         WHERE workspace_id = $1 AND installation_id = $2
         ORDER BY host ASC"
    } else {
        "SELECT id, workspace_id, installation_id, host, allowed_methods, path_prefixes,
                approved_by, approved_at, revoked_at
         FROM installation_egress_grants
         WHERE workspace_id = $1 AND installation_id = $2 AND revoked_at IS NULL
         ORDER BY host ASC"
    };
    let rows = EgressGrantRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        vec![workspace_id.into(), installation_id.into()],
    ))
    .all(db)
    .await?;
    Ok(rows)
}

/// Approves (or re-activates/updates) an exact-host egress grant for an installation.
pub async fn upsert_egress_grant(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    host: &str,
    allowed_methods: &[String],
    path_prefixes: &[String],
    approved_by: Option<Uuid>,
) -> Result<EgressGrantRow, ApiError> {
    let host = normalize_and_validate_egress_host(host)?;
    let methods = normalize_allowed_methods(allowed_methods)?;
    let prefixes = normalize_path_prefixes(path_prefixes)?;

    let row = EgressGrantRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO installation_egress_grants
         (workspace_id, installation_id, host, allowed_methods, path_prefixes, approved_by, approved_at, revoked_at)
         VALUES ($1, $2, $3, $4, $5, $6, now(), NULL)
         ON CONFLICT (installation_id, host) DO UPDATE SET
           allowed_methods = EXCLUDED.allowed_methods,
           path_prefixes = EXCLUDED.path_prefixes,
           approved_by = EXCLUDED.approved_by,
           approved_at = now(),
           revoked_at = NULL
         WHERE installation_egress_grants.workspace_id = EXCLUDED.workspace_id
         RETURNING id, workspace_id, installation_id, host, allowed_methods, path_prefixes,
                   approved_by, approved_at, revoked_at",
        vec![
            workspace_id.into(),
            installation_id.into(),
            host.into(),
            methods.into(),
            prefixes.into(),
            approved_by.into(),
        ],
    ))
    .one(db)
    .await?
    .ok_or(ApiError::Internal)?;
    Ok(row)
}

/// Soft-revokes an egress grant by host (sets `revoked_at = now()`).
pub async fn revoke_egress_grant(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    installation_id: Uuid,
    host: &str,
) -> Result<bool, ApiError> {
    let host = host.trim().to_ascii_lowercase();
    let res = db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE installation_egress_grants
             SET revoked_at = now()
             WHERE workspace_id = $1 AND installation_id = $2 AND host = $3 AND revoked_at IS NULL",
            vec![workspace_id.into(), installation_id.into(), host.into()],
        ))
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Controlled outbound HTTP client bound to `PolicyResolver` + `no_proxy()` + `redirect(Policy::none())`.
pub struct PluginHttpClient {
    lookup: Arc<dyn Lookup>,
    blocked: BlockedFn,
    allow_http_for_test: bool,
}

impl Default for PluginHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHttpClient {
    /// Production client using the system resolver and strict private/loopback IP blocking.
    #[must_use]
    pub fn new() -> Self {
        Self {
            lookup: Arc::new(SystemLookup),
            blocked: is_blocked_ip,
            allow_http_for_test: false,
        }
    }

    /// Test constructor allowing scripted DNS lookups or loopback test listeners.
    #[cfg(test)]
    #[must_use]
    pub fn with_test_policy(lookup: Arc<dyn Lookup>, blocked: BlockedFn, allow_http_for_test: bool) -> Self {
        Self {
            lookup,
            blocked,
            allow_http_for_test,
        }
    }

    fn build_reqwest_client(&self, timeout: Duration) -> Result<reqwest::Client, EgressError> {
        let resolver = PolicyResolver::strict_with(Arc::clone(&self.lookup), self.blocked);
        reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(resolver))
            .no_proxy()
            .build()
            .map_err(|err| EgressError::Internal(err.to_string()))
    }

    /// Executes an outbound request on behalf of `(workspace_id, installation_id)`:
    /// 1. Verifies active `installation_egress_grants` (HTTPS, exact host, method, path prefix).
    /// 2. Interpolates `{{secret:<key>}}` placeholders in request headers strictly on the host side
    ///    and appends `'injected'` to `installation_secret_audit`.
    /// 3. Connects via `PolicyResolver` + `no_proxy()` + `redirect(Policy::none())`.
    /// 4. Enforces response size <= 2 MiB and scrubs all active installation secrets from response
    ///    headers, response body, and error messages.
    pub async fn send(
        &self,
        db: &impl ConnectionTrait,
        ring: Option<&PluginSecretKeyRing>,
        workspace_id: Uuid,
        installation_id: Uuid,
        actor_id: Option<Uuid>,
        req: PluginHttpRequest,
    ) -> Result<PluginHttpResponse, EgressError> {
        let grants = list_egress_grants(db, workspace_id, installation_id, false)
            .await
            .map_err(|err| EgressError::Internal(err.to_string()))?;
        let (url, method, host) = check_egress_policy(&req.url, &req.method, &grants, self.allow_http_for_test)?;

        // Reject secret placeholders in raw request bodies; secrets may only be injected into headers.
        if let Some(body) = req.body.as_deref()
            && body.windows(b"{{secret:".len()).any(|w| w == b"{{secret:")
        {
            return Err(EgressError::InvalidSecretPlaceholder(
                "secret placeholders are only allowed inside HTTP headers, never in request bodies".to_string(),
            ));
        }
        let mut all_headers = req.headers;
        for (header_name, secret_key) in req.secret_injections {
            validate_secret_key(&secret_key).map_err(|_| EgressError::InvalidSecretPlaceholder(secret_key.clone()))?;
            all_headers.push((header_name, format!("{{{{secret:{secret_key}}}}}")));
        }

        let mut injected_values: Vec<PluginSecretValue> = Vec::new();
        let mut header_map = HeaderMap::new();
        for (name, mut value) in all_headers {
            let placeholders = extract_secret_placeholders(&value)?;
            if !placeholders.is_empty() {
                let ring =
                    ring.ok_or_else(|| EgressError::Internal("plugin secret key ring is not configured".to_string()))?;
                for key in placeholders {
                    let secret = load_decrypted_secret(db, ring, workspace_id, installation_id, &key)
                        .await
                        .map_err(|err| EgressError::Internal(err.to_string()))?
                        .ok_or_else(|| EgressError::MissingSecret(key.clone()))?;
                    let token = format!("{{{{secret:{key}}}}}");
                    value = value.replace(&token, secret.expose());
                    record_secret_audit(
                        db,
                        workspace_id,
                        installation_id,
                        &key,
                        "injected",
                        actor_id,
                        json!({
                            "host": host,
                            "method": method.as_str(),
                            "header": name,
                        }),
                    )
                    .await
                    .map_err(|err| EgressError::Internal(err.to_string()))?;
                    injected_values.push(secret);
                }
            }
            let hname = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| EgressError::InvalidUrl(format!("invalid header name `{name}`")))?;
            let hval = HeaderValue::from_str(&value)
                .map_err(|_| EgressError::InvalidUrl(format!("invalid header value for `{name}`")))?;
            header_map.append(hname, hval);
        }

        // Load all active installation secrets so responses and error strings are scrubbed thoroughly.
        let mut scrub_pool = injected_values;
        if let Some(ring) = ring
            && let Ok(all_secrets) = load_all_decrypted_secrets(db, ring, workspace_id, installation_id).await
        {
            scrub_pool.extend(all_secrets);
        }
        let scrub_refs: Vec<&str> = scrub_pool.iter().map(PluginSecretValue::expose).collect();

        let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).clamp(500, MAX_TIMEOUT_MS));
        let client = self.build_reqwest_client(timeout)?;

        let mut builder = client.request(method, url).headers(header_map);
        if let Some(body) = req.body {
            builder = builder.body(body);
        }
        let mut response = builder.send().await.map_err(|err| {
            let clean = scrub_secrets(&err.without_url().to_string(), &scrub_refs);
            EgressError::Transport(clean)
        })?;

        let status = response.status();
        if status.is_redirection() {
            return Err(EgressError::RedirectBlocked);
        }

        let mut resp_headers = Vec::with_capacity(response.headers().len());
        for (name, val) in response.headers() {
            let val_str = String::from_utf8_lossy(val.as_bytes());
            resp_headers.push((name.as_str().to_owned(), scrub_secrets(&val_str, &scrub_refs)));
        }

        let mut body_bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|err| {
            let clean = scrub_secrets(&err.without_url().to_string(), &scrub_refs);
            EgressError::Transport(clean)
        })? {
            if body_bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(EgressError::ResponseTooLarge);
            }
            body_bytes.extend_from_slice(&chunk);
        }

        let scrubbed_body = scrub_secret_bytes(&body_bytes, &scrub_refs);

        Ok(PluginHttpResponse {
            status: status.as_u16(),
            headers: resp_headers,
            body: scrubbed_body,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::future::Future;
    use std::net::{IpAddr, Ipv4Addr};
    use std::pin::Pin;
    use std::sync::Arc;

    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::Redirect;
    use axum::routing::get;
    use platform::timestamp::Timestamp;
    use uuid::Uuid;

    use super::{
        EgressError, EgressGrantRow, PluginHttpClient, check_egress_policy, extract_secret_placeholders,
        normalize_and_validate_egress_host, path_matches_prefixes,
    };
    use crate::outbound::{Lookup, is_blocked_ip};

    struct StaticLookup(Vec<IpAddr>);

    impl Lookup for StaticLookup {
        fn lookup<'a>(
            &'a self,
            _host: &'a str,
        ) -> Pin<Box<dyn Future<Output = std::io::Result<Vec<IpAddr>>> + Send + 'a>> {
            let ips = self.0.clone();
            Box::pin(async move { Ok(ips) })
        }
    }

    fn sample_grant(host: &str, revoked: bool) -> EgressGrantRow {
        EgressGrantRow {
            id: Uuid::new_v4(),
            workspace_id: Uuid::new_v4(),
            installation_id: Uuid::new_v4(),
            host: host.to_owned(),
            allowed_methods: vec!["GET".to_owned(), "POST".to_owned()],
            path_prefixes: vec!["/v1/charges".to_owned(), "/v1/payment_intents".to_owned()],
            approved_by: None,
            approved_at: Timestamp::now(),
            revoked_at: revoked.then(Timestamp::now),
        }
    }

    #[test]
    fn egress_host_validation_rejects_wildcards_ips_and_local() {
        assert_eq!(
            normalize_and_validate_egress_host("API.Stripe.COM").expect("valid host"),
            "api.stripe.com"
        );
        assert!(normalize_and_validate_egress_host("*.stripe.com").is_err());
        assert!(normalize_and_validate_egress_host("127.0.0.1").is_err());
        assert!(normalize_and_validate_egress_host("169.254.169.254").is_err());
        assert!(normalize_and_validate_egress_host("localhost").is_err());
        assert!(normalize_and_validate_egress_host("db.internal").is_err());
        assert!(normalize_and_validate_egress_host("svc.local").is_err());
        assert!(normalize_and_validate_egress_host("box.localdomain").is_err());
        assert!(normalize_and_validate_egress_host("router.home.arpa").is_err());
        assert!(normalize_and_validate_egress_host("0177.0.0.1").is_err());
        assert!(normalize_and_validate_egress_host("bad.invalid").is_err());
    }

    #[test]
    fn egress_policy_enforces_https_exact_host_method_and_prefix() {
        let grants = vec![
            sample_grant("api.stripe.com", false),
            sample_grant("revoked.example.com", true),
        ];

        // Valid exact host + method + path prefix
        assert!(check_egress_policy("https://api.stripe.com/v1/payment_intents/pi_1", "POST", &grants, false).is_ok());

        // Plain HTTP rejected
        assert!(matches!(
            check_egress_policy("http://api.stripe.com/v1/payment_intents", "POST", &grants, false),
            Err(EgressError::HttpsRequired)
        ));

        // Unapproved host or subdomain rejected
        assert!(matches!(
            check_egress_policy("https://sub.api.stripe.com/v1/payment_intents", "POST", &grants, false),
            Err(EgressError::NotGranted)
        ));

        // Revoked grant rejected
        assert!(matches!(
            check_egress_policy("https://revoked.example.com/v1/charges", "GET", &grants, false),
            Err(EgressError::NotGranted)
        ));

        // Unapproved HTTP method rejected
        assert!(matches!(
            check_egress_policy("https://api.stripe.com/v1/payment_intents", "DELETE", &grants, false),
            Err(EgressError::NotGranted)
        ));

        // Unapproved path or traversal rejected
        assert!(matches!(
            check_egress_policy("https://api.stripe.com/v1/customers", "GET", &grants, false),
            Err(EgressError::NotGranted)
        ));
        assert!(!path_matches_prefixes(
            "/v1/charges/../customers",
            &["/v1/charges".to_string()]
        ));
        assert!(!path_matches_prefixes(
            "/v1/charges%2e%2e/secret",
            &["/v1/charges".to_string()]
        ));
        assert!(!path_matches_prefixes(
            "/v1/charges/.%2e/customers",
            &["/v1/charges".to_string()]
        ));
        assert!(!path_matches_prefixes(
            "/v1/charges/%2e./customers",
            &["/v1/charges".to_string()]
        ));
        assert!(!path_matches_prefixes(
            "/v1/charges/%252e%252e/customers",
            &["/v1/charges".to_string()]
        ));
        assert!(!path_matches_prefixes(
            "/v1/charges/%5c../customers",
            &["/v1/charges".to_string()]
        ));
        assert!(!path_matches_prefixes(
            "/v1/charges\\../customers",
            &["/v1/charges".to_string()]
        ));

        // Non-443 HTTPS port rejected in production policy
        assert!(matches!(
            check_egress_policy("https://api.stripe.com:8443/v1/charges", "GET", &grants, false),
            Err(EgressError::InvalidUrl(_))
        ));
        assert!(check_egress_policy("https://api.stripe.com:443/v1/charges", "GET", &grants, false).is_ok());

        // Secret placeholders in URLs rejected
        assert!(matches!(
            check_egress_policy(
                "https://api.stripe.com/v1/charges?k={{secret:api_key}}",
                "GET",
                &grants,
                false
            ),
            Err(EgressError::InvalidSecretPlaceholder(_))
        ));
    }

    #[test]
    fn secret_placeholder_extraction_validates_syntax() {
        let keys = extract_secret_placeholders("Bearer {{secret:stripe_api_key}}").expect("valid");
        assert_eq!(keys, vec!["stripe_api_key".to_string()]);
        assert!(extract_secret_placeholders("Bearer {{secret:BAD_KEY}}").is_err());
        assert!(extract_secret_placeholders("Bearer {{secret:unterminated").is_err());
    }

    #[tokio::test]
    async fn policy_resolver_blocks_ssrf_and_redirects_to_unapproved_hosts() {
        // 1. SSRF: host resolving to private/metadata IP is refused by PolicyResolver.
        let ssrf_client = PluginHttpClient::with_test_policy(
            Arc::new(StaticLookup(vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))])),
            is_blocked_ip,
            true,
        );
        let reqwest_client = ssrf_client
            .build_reqwest_client(std::time::Duration::from_secs(2))
            .expect("client builds");
        let err = reqwest_client
            .get("http://api.stripe.com/latest/meta-data/")
            .send()
            .await
            .expect_err("metadata IP must be refused by PolicyResolver");
        assert!(
            err.to_string().contains("blocked") || err.is_connect(),
            "unexpected error: {err}"
        );

        // 2. Redirects: local server returning 302 to evil host is NOT followed (redirect policy is none).
        let app = Router::new().route(
            "/v1/redirect",
            get(|| async { (StatusCode::FOUND, Redirect::temporary("https://evil.example.net/steal")) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let allow_loopback: crate::outbound::BlockedFn = |_| false;
        let test_client = PluginHttpClient::with_test_policy(
            Arc::new(StaticLookup(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])),
            allow_loopback,
            true,
        );
        let http = test_client
            .build_reqwest_client(std::time::Duration::from_secs(2))
            .expect("client builds");
        let resp = http
            .get(format!("http://approved.example.com:{}/v1/redirect", addr.port()))
            .send()
            .await
            .expect("redirect response received without following");
        assert!(resp.status().is_redirection());
        server.abort();
    }
}
