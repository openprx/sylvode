//! Enterprise SSO (OIDC PKCE/JWKS + SAML 2.0 XML-DSig X.509 SPKI verification with Exclusive
//! XML C14N and XSW/replay protection) and workspace-scoped instant deprovision.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use axum::{
    Extension, Json,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose};
use hashlink::LruCache;
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation, decode, decode_header,
    jwk::{JwkSet, KeyAlgorithm, PublicKeyUse},
};
use parking_lot::Mutex;
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, UnparsedPublicKey};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha384, Sha512};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;
use xml::reader::{EventReader, ParserConfig, XmlEvent};

use crate::{
    error::ApiError,
    locks::{self, WriterScope, WsMode},
    middleware::bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
    oauth::{
        grants::{Actor, RevokeReason, revoke_user_workspace_grants},
        rate::{self, RateBucket, RateError, RateKey},
    },
    outbound::{PolicyResolver, SystemLookup, is_blocked_ip},
    response::ApiResponse,
    routes::auth::issue_sso_console_session,
};

/// Maximum JWKS HTTP response payload size (512 KiB).
const MAX_JWKS_BYTES: usize = 512 * 1024;
/// Maximum OIDC token endpoint HTTP response payload size (128 KiB).
const MAX_OIDC_TOKEN_RESPONSE_BYTES: usize = 128 * 1024;
/// Maximum SAML response size (256 KiB).
const MAX_SAML_BYTES: usize = 256 * 1024;
/// Maximum XML element nesting depth for SAML responses.
const MAX_SAML_XML_DEPTH: usize = 64;
/// Maximum XML element count for SAML responses.
const MAX_SAML_XML_NODES: usize = 4096;
/// Clock skew tolerance for SAML `NotBefore` / `NotOnOrAfter` checks (seconds).
const SAML_CLOCK_SKEW_SECS: i64 = 60;
/// Single-use SSO auth state lifetime (10 minutes).
const SSO_STATE_TTL_SECS: i64 = 600;
/// Bounded JWKS cache size and TTL.
const JWKS_CACHE_CAPACITY: usize = 128;
const JWKS_CACHE_TTL: Duration = Duration::from_mins(5);
const JWKS_CACHE_MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// XML namespaces for SAML 2.0 and XML-DSig.
const SAMLP_NS: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
const SAML_NS: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const XMLDSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
const EXC_C14N_ALG: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const ENVELOPED_SIG_TRANSFORM: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";

/// The peer address axum recorded for the connection, when present.
type Peer = Option<Extension<ConnectInfo<SocketAddr>>>;

#[derive(Clone)]
struct CachedJwks {
    fetched_at: Instant,
    jwks: JwkSet,
}

static JWKS_CACHE: LazyLock<Mutex<LruCache<String, CachedJwks>>> =
    LazyLock::new(|| Mutex::new(LruCache::new(JWKS_CACHE_CAPACITY)));

// ---------------------------------------------------------------------------
// Validation & Escaping Helpers
// ---------------------------------------------------------------------------

/// Validates that an SSO endpoint URL is strictly `https://` and does not target loopback,
/// private/link-local/metadata IPs, or `.local` / `.internal` hosts.
pub fn validate_sso_https_url(raw: &str, field_name: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(ApiError::BadRequest(format!(
            "{field_name} must be a valid HTTPS URL (1-2048 characters)"
        )));
    }
    let parsed = Url::parse(trimmed).map_err(|_| ApiError::BadRequest(format!("{field_name} is not a valid URL")))?;
    if parsed.scheme() != "https" {
        return Err(ApiError::BadRequest(format!("{field_name} must use the https scheme")));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ApiError::BadRequest(format!("{field_name} must not embed credentials")));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ApiError::BadRequest(format!("{field_name} must include a host")))?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(ApiError::BadRequest(format!("{field_name} must include a host")));
    }
    // Reject loopback, .local, .internal, and single-label hosts.
    if host == "localhost"
        || host
            .rsplit_once('.')
            .is_some_and(|(_, tld)| matches!(tld, "localhost" | "local" | "internal"))
    {
        return Err(ApiError::BadRequest(format!("{field_name} host `{host}` is forbidden")));
    }
    // Reject literal IP addresses that are loopback, private, link-local, or cloud metadata.
    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err(ApiError::BadRequest(format!(
                "{field_name} must not target a private, loopback, or metadata IP address"
            )));
        }
    } else if !host.contains('.') {
        return Err(ApiError::BadRequest(format!(
            "{field_name} must use a public fully-qualified domain name"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validates an OIDC `redirect_uri` callback URL (must be HTTPS without credentials/fragment;
/// local `http://localhost` / `http://127.0.0.1` is permitted only when `allow_insecure_cookies`
/// is enabled for local development).
fn validate_oidc_redirect_uri(raw: &str, allow_insecure_dev: bool) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(ApiError::BadRequest(
            "redirect_uri must be a valid callback URL".to_string(),
        ));
    }
    let parsed =
        Url::parse(trimmed).map_err(|_| ApiError::BadRequest("redirect_uri is not a valid URL".to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return Err(ApiError::BadRequest(
            "redirect_uri must not include credentials or fragments".to_string(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ApiError::BadRequest("redirect_uri must include a host".to_string()))?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    match parsed.scheme() {
        "https" => Ok(parsed.to_string()),
        "http" if allow_insecure_dev && matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]") => {
            Ok(parsed.to_string())
        }
        _ => Err(ApiError::BadRequest(
            "redirect_uri must use the https scheme".to_string(),
        )),
    }
}

/// Validates an SSO provider slug (`^[a-z0-9][a-z0-9-]{1,62}$`).
pub fn validate_sso_slug(raw: &str) -> Result<String, ApiError> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.len() < 2
        || slug.len() > 63
        || slug.starts_with('-')
        || slug.ends_with('-')
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(ApiError::BadRequest(
            "slug must be 2-63 lowercase alphanumeric characters or hyphens".to_string(),
        ));
    }
    Ok(slug)
}

/// Validates and normalizes `allowed_domains` (lowercase public DNS domains, deduplicated).
pub fn normalize_allowed_domains(domains: &[String]) -> Result<Vec<String>, ApiError> {
    let mut set = BTreeSet::new();
    for raw in domains {
        let domain = raw.trim().trim_start_matches('@').to_ascii_lowercase();
        if domain.is_empty()
            || domain.len() > 253
            || !domain.contains('.')
            || domain.starts_with('.')
            || domain.ends_with('.')
            || !domain
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        {
            return Err(ApiError::BadRequest(format!("invalid allowed email domain: `{raw}`")));
        }
        set.insert(domain);
    }
    Ok(set.into_iter().collect())
}

/// Validates a relative post-login `redirect_to` path (prevents WHATWG open redirects, including
/// `\t`, ASCII control characters, backslashes, and scheme/host transitions).
pub fn validate_redirect_to(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(ApiError::BadRequest(
            "redirect_to must not contain ASCII control characters".to_string(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 512 || !trimmed.starts_with('/') || trimmed.starts_with("//") || trimmed.contains('\\') {
        return Err(ApiError::BadRequest(
            "redirect_to must be a relative path starting with `/`".to_string(),
        ));
    }
    let base = Url::parse("https://sylvode.invalid").map_err(|_| ApiError::Internal)?;
    let resolved = base
        .join(trimmed)
        .map_err(|_| ApiError::BadRequest("redirect_to must be a valid relative path".to_string()))?;
    if resolved.scheme() != "https"
        || resolved.host_str() != Some("sylvode.invalid")
        || !resolved.path().starts_with('/')
    {
        return Err(ApiError::BadRequest(
            "redirect_to must stay within the same origin".to_string(),
        ));
    }
    Ok(Some(trimmed.to_string()))
}

/// Escapes XML special characters for safe interpolation in XML text and attribute values.
#[must_use]
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn validate_protocol(raw: &str) -> Result<&'static str, ApiError> {
    match raw.trim() {
        "oidc" => Ok("oidc"),
        "saml" => Ok("saml"),
        other => Err(ApiError::BadRequest(format!(
            "protocol must be `oidc` or `saml`, got `{other}`"
        ))),
    }
}

fn extract_email_domain(email: &str) -> String {
    email
        .rsplit_once('@')
        .map(|(_, d)| d.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

fn check_email_allowed_domain(email: &str, allowed_domains: &[String]) -> Result<(), ApiError> {
    if allowed_domains.is_empty() {
        return Err(ApiError::Forbidden(
            "SSO provider must configure at least one allowed email domain".to_string(),
        ));
    }
    let domain = extract_email_domain(email);
    if !domain.is_empty() && allowed_domains.iter().any(|allowed| allowed == &domain) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            "email domain is not permitted by this SSO provider".to_string(),
        ))
    }
}

fn random_base64url(bytes_len: usize) -> Result<String, ApiError> {
    let rng = SystemRandom::new();
    let mut buf = vec![0u8; bytes_len];
    rng.fill(&mut buf).map_err(|_| ApiError::Internal)?;
    Ok(general_purpose::URL_SAFE_NO_PAD.encode(&buf))
}

/// Computes SHA-256 hex digest of a PKCE code verifier for database storage.
#[must_use]
pub fn hash_pkce_verifier(verifier: &str) -> String {
    hex::encode(Sha256::digest(verifier.as_bytes()))
}

/// Verifies a PKCE verifier against its stored hex SHA-256 hash in constant time.
pub fn verify_pkce_verifier(verifier: &str, expected_hash_hex: &str) -> Result<(), ApiError> {
    let expected = hex::decode(expected_hash_hex.trim())
        .map_err(|_| ApiError::Unauthorized("invalid SSO authentication state".to_string()))?;
    let actual = Sha256::digest(verifier.as_bytes());
    if expected.len() == actual.len() && bool::from(expected.as_slice().ct_eq(actual.as_slice())) {
        Ok(())
    } else {
        Err(ApiError::Unauthorized("PKCE verifier mismatch".to_string()))
    }
}

/// Enforces DB-backed fixed-window rate limiting on public SSO endpoints.
async fn enforce_sso_rate_limit(
    db: &DatabaseConnection,
    headers: &HeaderMap,
    peer: &Peer,
    action: &str,
    limit: u32,
) -> Result<Option<Response>, ApiError> {
    let ip = rate::client_address(headers, peer.as_ref().map(|Extension(info)| info.0));
    let key = RateKey::from_text(&format!("sso:{action}:{ip}"));
    match rate::enforce_with_limit(db, RateBucket::Authorize, &key, limit).await {
        Ok(()) => Ok(None),
        Err(RateError::Limited(limited)) => Ok(Some(rate::too_many_requests(limited))),
        Err(RateError::Store(err)) => {
            tracing::warn!(action, error = %err, "SSO rate counter unavailable");
            Err(ApiError::Internal)
        }
    }
}

/// Streams an upstream HTTP response into memory while enforcing a hard byte cap before buffering.
async fn read_bounded_body(
    mut response: reqwest::Response,
    max_bytes: usize,
    too_large_msg: &str,
) -> Result<Vec<u8>, ApiError> {
    if let Some(content_len) = response.content_length()
        && usize::try_from(content_len).is_ok_and(|n| n > max_bytes)
    {
        return Err(ApiError::Unauthorized(too_large_msg.to_string()));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ApiError::Unauthorized("failed to read upstream SSO response body".to_string()))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ApiError::Unauthorized(too_large_msg.to_string()));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn build_outbound_sso_client() -> Result<reqwest::Client, ApiError> {
    let resolver = Arc::new(PolicyResolver::strict_with(Arc::new(SystemLookup), is_blocked_ip));
    reqwest::Client::builder()
        .dns_resolver(resolver)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| ApiError::Internal)
}

// ---------------------------------------------------------------------------
// OIDC ID Token Verification (PKCE + JWKS) & Code Exchange
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct OidcIdTokenClaims {
    sub: String,
    #[allow(dead_code)]
    iss: String,
    #[allow(dead_code)]
    exp: usize,
    nonce: Option<String>,
    email: Option<String>,
    email_verified: Option<bool>,
    name: Option<String>,
    preferred_username: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OidcTokenEndpointResponse {
    id_token: Option<String>,
}

/// Verified identity extracted from an OIDC ID token or a SAML 2.0 assertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSsoIdentity {
    pub external_subject: String,
    pub email: String,
    pub display_name: String,
    /// Unique SAML `Assertion/@ID` (populated for SAML assertions for replay prevention).
    pub assertion_id: Option<String>,
    /// SAML `Conditions/@NotOnOrAfter` timestamp (populated for replay-table expiry).
    pub assertion_expires_at: Option<Timestamp>,
}

const fn is_allowed_oidc_alg(alg: Algorithm) -> bool {
    matches!(
        alg,
        Algorithm::RS256 | Algorithm::RS384 | Algorithm::RS512 | Algorithm::ES256 | Algorithm::ES384 | Algorithm::EdDSA
    )
}

const fn jwk_alg_matches_header(kalg: KeyAlgorithm, alg: Algorithm) -> bool {
    matches!(
        (kalg, alg),
        (KeyAlgorithm::RS256, Algorithm::RS256)
            | (KeyAlgorithm::RS384, Algorithm::RS384)
            | (KeyAlgorithm::RS512, Algorithm::RS512)
            | (KeyAlgorithm::ES256, Algorithm::ES256)
            | (KeyAlgorithm::ES384, Algorithm::ES384)
            | (KeyAlgorithm::EdDSA, Algorithm::EdDSA)
    )
}

/// Verifies an OIDC ID token JWT against a JWKS document.
///
/// Enforces asymmetric-only signatures, JWK `use == sig` and `alg` binding, exact `iss`,
/// `aud == client_id`, `nonce`, `exp`, `nbf`, `email_verified == true`, and non-empty
/// `allowed_domains`.
pub fn verify_oidc_id_token_with_jwks(
    id_token: &str,
    jwks: &JwkSet,
    issuer_url: &str,
    client_id: &str,
    expected_nonce: &str,
    allowed_domains: &[String],
) -> Result<VerifiedSsoIdentity, ApiError> {
    let header =
        decode_header(id_token).map_err(|_| ApiError::Unauthorized("malformed OIDC ID token header".to_string()))?;
    if !is_allowed_oidc_alg(header.alg) {
        return Err(ApiError::Unauthorized(
            "OIDC ID token algorithm is not permitted".to_string(),
        ));
    }

    let jwk = if let Some(kid) = header.kid.as_deref() {
        jwks.find(kid)
            .ok_or_else(|| ApiError::Unauthorized("matching JWKS signing key not found".to_string()))?
    } else if jwks.keys.len() == 1 {
        jwks.keys
            .first()
            .ok_or_else(|| ApiError::Unauthorized("JWKS contains no keys".to_string()))?
    } else {
        return Err(ApiError::Unauthorized(
            "OIDC ID token missing kid for multi-key JWKS".to_string(),
        ));
    };

    if let Some(ref key_use) = jwk.common.public_key_use
        && *key_use != PublicKeyUse::Signature
    {
        return Err(ApiError::Unauthorized(
            "JWKS key is not designated for signature verification".to_string(),
        ));
    }
    if let Some(key_alg) = jwk.common.key_algorithm
        && !jwk_alg_matches_header(key_alg, header.alg)
    {
        return Err(ApiError::Unauthorized(
            "JWKS key algorithm does not match OIDC ID token header".to_string(),
        ));
    }

    let decoding_key =
        DecodingKey::from_jwk(jwk).map_err(|_| ApiError::Unauthorized("invalid JWKS public key".to_string()))?;

    let mut validation = Validation::new(header.alg);
    validation.validate_exp = true;
    validation.validate_nbf = true;
    validation.leeway = 60;
    validation.set_issuer(&[issuer_url]);
    validation.set_audience(&[client_id]);
    validation.set_required_spec_claims(&["exp", "sub", "iss", "aud"]);

    let data = decode::<OidcIdTokenClaims>(id_token, &decoding_key, &validation)
        .map_err(|_| ApiError::Unauthorized("OIDC ID token verification failed".to_string()))?;
    let claims = data.claims;

    let token_nonce = claims
        .nonce
        .as_deref()
        .ok_or_else(|| ApiError::Unauthorized("OIDC ID token missing nonce".to_string()))?;
    if !bool::from(token_nonce.as_bytes().ct_eq(expected_nonce.as_bytes())) {
        return Err(ApiError::Unauthorized("OIDC ID token nonce mismatch".to_string()));
    }

    if claims.email_verified != Some(true) {
        return Err(ApiError::Unauthorized("OIDC account email is not verified".to_string()));
    }

    let external_subject = claims.sub.trim().to_string();
    if external_subject.is_empty() {
        return Err(ApiError::Unauthorized("OIDC ID token missing subject".to_string()));
    }

    let email = claims
        .email
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.contains('@'))
        .ok_or_else(|| ApiError::Unauthorized("OIDC ID token missing valid email claim".to_string()))?;

    check_email_allowed_domain(&email, allowed_domains)?;

    let display_name = claims
        .name
        .or(claims.preferred_username)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            email
                .split_once('@')
                .map_or_else(|| email.clone(), |(local, _)| local.to_string())
        });

    Ok(VerifiedSsoIdentity {
        external_subject,
        email,
        display_name,
        assertion_id: None,
        assertion_expires_at: None,
    })
}

async fn fetch_jwks_uncached(validated_uri: &str) -> Result<JwkSet, ApiError> {
    let client = build_outbound_sso_client()?;
    let response = client
        .get(validated_uri)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| ApiError::Unauthorized("failed to fetch provider JWKS".to_string()))?;
    if !response.status().is_success() {
        return Err(ApiError::Unauthorized(
            "provider JWKS endpoint returned non-success status".to_string(),
        ));
    }
    let body = read_bounded_body(response, MAX_JWKS_BYTES, "provider JWKS exceeds size limit").await?;
    serde_json::from_slice::<JwkSet>(&body)
        .map_err(|_| ApiError::Unauthorized("provider JWKS document is invalid".to_string()))
}

async fn fetch_jwks(jwks_uri: &str, force_refresh: bool) -> Result<JwkSet, ApiError> {
    let validated = validate_sso_https_url(jwks_uri, "jwks_uri")?;
    {
        let mut cache = JWKS_CACHE.lock();
        if let Some(entry) = cache.get(&validated) {
            let age = entry.fetched_at.elapsed();
            if age < JWKS_CACHE_TTL && (!force_refresh || age < JWKS_CACHE_MIN_REFRESH_INTERVAL) {
                return Ok(entry.jwks.clone());
            }
        }
    }
    let jwks = fetch_jwks_uncached(&validated).await?;
    {
        let mut cache = JWKS_CACHE.lock();
        cache.insert(
            validated,
            CachedJwks {
                fetched_at: Instant::now(),
                jwks: jwks.clone(),
            },
        );
    }
    Ok(jwks)
}

async fn exchange_oidc_authorization_code(
    token_endpoint: &str,
    client_id: &str,
    code: &str,
    pkce_verifier: &str,
    redirect_uri: Option<&str>,
) -> Result<String, ApiError> {
    let validated = validate_sso_https_url(token_endpoint, "token_endpoint")?;
    let client = build_outbound_sso_client()?;
    let mut form_params: Vec<(&str, &str)> = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", client_id),
        ("code_verifier", pkce_verifier),
    ];
    if let Some(uri) = redirect_uri.filter(|s| !s.is_empty()) {
        form_params.push(("redirect_uri", uri));
    }
    let response = client
        .post(&validated)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&form_params)
        .send()
        .await
        .map_err(|_| ApiError::Unauthorized("failed to exchange OIDC authorization code".to_string()))?;
    if !response.status().is_success() {
        return Err(ApiError::Unauthorized(
            "OIDC token endpoint rejected authorization code".to_string(),
        ));
    }
    let body = read_bounded_body(
        response,
        MAX_OIDC_TOKEN_RESPONSE_BYTES,
        "OIDC token response exceeds size limit",
    )
    .await?;
    let parsed = serde_json::from_slice::<OidcTokenEndpointResponse>(&body)
        .map_err(|_| ApiError::Unauthorized("OIDC token endpoint returned invalid JSON".to_string()))?;
    parsed
        .id_token
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("OIDC token response missing id_token".to_string()))
}

// ---------------------------------------------------------------------------
// SAML 2.0 X.509 SPKI, DOM Tree, Exclusive XML C14N & XML-DSig Verification
// ---------------------------------------------------------------------------

/// Extracted `SubjectPublicKeyInfo` from an X.509 PEM certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum X509PublicKey {
    /// PKCS#1 `RSAPublicKey` DER bytes (for `ring::signature::RSA_PKCS1_*`).
    RsaPkcs1(Vec<u8>),
    /// Uncompressed NIST P-256 EC point bytes (65 bytes `0x04 || X || Y`).
    EcP256(Vec<u8>),
    /// Uncompressed NIST P-384 EC point bytes (97 bytes `0x04 || X || Y`).
    EcP384(Vec<u8>),
}

/// Minimal ASN.1 DER TLV reader (no `unsafe`, bounds-checked).
fn der_read_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), ApiError> {
    let (&tag, rest) = input
        .split_first()
        .ok_or_else(|| ApiError::BadRequest("invalid X.509 DER certificate".to_string()))?;
    let (&len_byte, rest) = rest
        .split_first()
        .ok_or_else(|| ApiError::BadRequest("invalid X.509 DER length".to_string()))?;
    let (len, rest) = if len_byte & 0x80 == 0 {
        (usize::from(len_byte), rest)
    } else {
        let count = usize::from(len_byte & 0x7f);
        if count == 0 || count > 4 {
            return Err(ApiError::BadRequest(
                "unsupported X.509 DER length encoding".to_string(),
            ));
        }
        let len_bytes = rest
            .get(..count)
            .ok_or_else(|| ApiError::BadRequest("truncated X.509 DER length".to_string()))?;
        let after = rest
            .get(count..)
            .ok_or_else(|| ApiError::BadRequest("truncated X.509 DER body".to_string()))?;
        let mut len = 0usize;
        for &b in len_bytes {
            len = (len << 8) | usize::from(b);
        }
        (len, after)
    };
    let value = rest
        .get(..len)
        .ok_or_else(|| ApiError::BadRequest("truncated X.509 DER value".to_string()))?;
    let tail = rest
        .get(len..)
        .ok_or_else(|| ApiError::BadRequest("truncated X.509 DER tail".to_string()))?;
    Ok((tag, value, tail))
}

/// OID `1.2.840.113549.1.1.1` (`rsaEncryption`).
const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
/// OID `1.2.840.10045.2.1` (`id-ecPublicKey`).
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// OID `1.2.840.10045.3.1.7` (`prime256v1` / P-256).
const OID_PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
/// OID `1.3.132.0.34` (`secp384r1` / P-384).
const OID_SECP384R1: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];

/// Parses an X.509 PEM certificate and extracts its `SubjectPublicKeyInfo` key material.
pub fn parse_x509_cert_pem_spki(cert_pem: &str) -> Result<X509PublicKey, ApiError> {
    let mut b64 = String::new();
    let mut in_block = false;
    for line in cert_pem.lines() {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            in_block = true;
            continue;
        }
        if trimmed == "-----END CERTIFICATE-----" {
            break;
        }
        if in_block {
            b64.push_str(trimmed);
        }
    }
    if b64.is_empty() {
        return Err(ApiError::BadRequest(
            "saml_idp_cert_pem must contain a valid PEM-encoded X.509 certificate".to_string(),
        ));
    }
    let der = general_purpose::STANDARD
        .decode(&b64)
        .map_err(|_| ApiError::BadRequest("saml_idp_cert_pem contains invalid base64".to_string()))?;

    // Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }
    let (cert_tag, cert_body, _) = der_read_tlv(&der)?;
    if cert_tag != 0x30 {
        return Err(ApiError::BadRequest(
            "invalid X.509 certificate outer SEQUENCE".to_string(),
        ));
    }
    // TBSCertificate ::= SEQUENCE
    let (tbs_tag, mut cursor, _) = der_read_tlv(cert_body)?;
    if tbs_tag != 0x30 {
        return Err(ApiError::BadRequest(
            "invalid X.509 TBSCertificate SEQUENCE".to_string(),
        ));
    }
    // Optional explicit [0] version
    if cursor.first() == Some(&0xa0) {
        let (_, _, next) = der_read_tlv(cursor)?;
        cursor = next;
    }
    // Skip serialNumber, signature, issuer, validity, subject (5 elements)
    for _ in 0..5 {
        let (_, _, next) = der_read_tlv(cursor)?;
        cursor = next;
    }
    // subjectPublicKeyInfo ::= SEQUENCE { algorithm AlgorithmIdentifier, subjectPublicKey BIT STRING }
    let (spki_tag, spki_body, _) = der_read_tlv(cursor)?;
    if spki_tag != 0x30 {
        return Err(ApiError::BadRequest("invalid X.509 SubjectPublicKeyInfo".to_string()));
    }
    let (alg_tag, alg_body, after_alg) = der_read_tlv(spki_body)?;
    if alg_tag != 0x30 {
        return Err(ApiError::BadRequest(
            "invalid X.509 SPKI algorithm identifier".to_string(),
        ));
    }
    let (oid_tag, alg_oid, alg_params) = der_read_tlv(alg_body)?;
    if oid_tag != 0x06 {
        return Err(ApiError::BadRequest("invalid X.509 SPKI algorithm OID".to_string()));
    }
    let (bit_tag, bit_body, _) = der_read_tlv(after_alg)?;
    if bit_tag != 0x03 {
        return Err(ApiError::BadRequest("invalid X.509 SPKI BIT STRING".to_string()));
    }
    let (&unused_bits, key_bytes) = bit_body
        .split_first()
        .ok_or_else(|| ApiError::BadRequest("empty X.509 SPKI BIT STRING".to_string()))?;
    if unused_bits != 0 || key_bytes.is_empty() {
        return Err(ApiError::BadRequest("malformed X.509 SPKI key bits".to_string()));
    }

    if alg_oid == OID_RSA_ENCRYPTION {
        Ok(X509PublicKey::RsaPkcs1(key_bytes.to_vec()))
    } else if alg_oid == OID_EC_PUBLIC_KEY {
        let (curve_tag, curve_oid, _) = der_read_tlv(alg_params)?;
        if curve_tag != 0x06 {
            return Err(ApiError::BadRequest(
                "invalid EC curve OID in X.509 certificate".to_string(),
            ));
        }
        if curve_oid == OID_PRIME256V1 {
            Ok(X509PublicKey::EcP256(key_bytes.to_vec()))
        } else if curve_oid == OID_SECP384R1 {
            Ok(X509PublicKey::EcP384(key_bytes.to_vec()))
        } else {
            Err(ApiError::BadRequest(
                "unsupported EC curve in X.509 certificate (P-256 and P-384 are supported)".to_string(),
            ))
        }
    } else {
        Err(ApiError::BadRequest(
            "unsupported X.509 public key algorithm (RSA and ECDSA P-256/P-384 are supported)".to_string(),
        ))
    }
}

#[derive(Debug, Clone)]
struct XmlAttr {
    prefix: Option<String>,
    local_name: String,
    namespace: Option<String>,
    value: String,
}

#[derive(Debug, Clone)]
struct XmlNode {
    prefix: Option<String>,
    local_name: String,
    namespace: Option<String>,
    /// All in-scope namespace mappings (excluding built-in `xml` and `xmlns`).
    in_scope_ns: BTreeMap<String, String>,
    attrs: Vec<XmlAttr>,
    children: Vec<XmlChild>,
}

#[derive(Debug, Clone)]
enum XmlChild {
    Element(XmlNode),
    Text(String),
}

impl XmlNode {
    fn qname(&self) -> String {
        match self.prefix.as_deref() {
            Some(p) if !p.is_empty() => format!("{p}:{}", self.local_name),
            _ => self.local_name.clone(),
        }
    }

    fn attr(&self, local_name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.local_name == local_name && a.namespace.is_none())
            .map(|a| a.value.as_str())
    }

    fn child_elements(&self) -> impl Iterator<Item = &Self> {
        self.children.iter().filter_map(|c| match c {
            XmlChild::Element(el) => Some(el),
            XmlChild::Text(_) => None,
        })
    }

    fn direct_children_named<'a>(&'a self, local_name: &'a str, expected_ns: Option<&'a str>) -> Vec<&'a Self> {
        self.child_elements()
            .filter(|el| {
                el.local_name == local_name && expected_ns.is_none_or(|ns| el.namespace.as_deref() == Some(ns))
            })
            .collect()
    }

    fn text_content(&self) -> String {
        let mut out = String::new();
        for child in &self.children {
            if let XmlChild::Text(t) = child {
                out.push_str(t);
            }
        }
        out
    }
}

fn parse_xml_dom(xml_string: &str) -> Result<XmlNode, ApiError> {
    let config = ParserConfig::new()
        .whitespace_to_characters(true)
        .cdata_to_characters(true)
        .ignore_comments(true);
    let parser = EventReader::new_with_config(xml_string.as_bytes(), config);

    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;
    let mut node_count = 0usize;

    for event in parser {
        let event = event.map_err(|_| ApiError::Unauthorized("malformed SAML XML".to_string()))?;
        match event {
            XmlEvent::StartElement {
                name,
                attributes,
                namespace,
            } => {
                node_count += 1;
                if node_count > MAX_SAML_XML_NODES || stack.len() >= MAX_SAML_XML_DEPTH {
                    return Err(ApiError::Unauthorized("SAML XML exceeds complexity limits".to_string()));
                }
                let mut in_scope_ns = BTreeMap::new();
                for (prefix, uri) in &namespace.0 {
                    if prefix != "xml" && prefix != "xmlns" {
                        in_scope_ns.insert(prefix.clone(), uri.clone());
                    }
                }
                let attrs = attributes
                    .into_iter()
                    .map(|a| XmlAttr {
                        prefix: a.name.prefix,
                        local_name: a.name.local_name,
                        namespace: a.name.namespace,
                        value: a.value,
                    })
                    .collect();
                stack.push(XmlNode {
                    prefix: name.prefix,
                    local_name: name.local_name,
                    namespace: name.namespace,
                    in_scope_ns,
                    attrs,
                    children: Vec::new(),
                });
            }
            XmlEvent::Characters(text) => {
                if let Some(top) = stack.last_mut() {
                    top.children.push(XmlChild::Text(text));
                } else if !text.trim().is_empty() {
                    return Err(ApiError::Unauthorized(
                        "unexpected text outside SAML root element".to_string(),
                    ));
                }
            }
            XmlEvent::EndElement { .. } => {
                let Some(finished) = stack.pop() else {
                    return Err(ApiError::Unauthorized("unbalanced SAML XML".to_string()));
                };
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlChild::Element(finished));
                } else if root.is_some() {
                    return Err(ApiError::Unauthorized(
                        "SAML XML must contain a single root element".to_string(),
                    ));
                } else {
                    root = Some(finished);
                }
            }
            XmlEvent::ProcessingInstruction { .. } => {
                return Err(ApiError::Unauthorized(
                    "XML processing instructions are forbidden in SAML responses".to_string(),
                ));
            }
            XmlEvent::StartDocument { .. }
            | XmlEvent::EndDocument
            | XmlEvent::Comment(_)
            | XmlEvent::CData(_)
            | XmlEvent::Whitespace(_) => {}
        }
    }

    if !stack.is_empty() {
        return Err(ApiError::Unauthorized("truncated SAML XML".to_string()));
    }
    root.ok_or_else(|| ApiError::Unauthorized("empty SAML XML document".to_string()))
}

fn c14n_escape_attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
    out
}

fn c14n_escape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
    out
}

fn serialize_exc_c14n_node(
    node: &XmlNode,
    rendered_ns: &BTreeMap<String, String>,
    inclusive_prefixes: &BTreeSet<String>,
    skip_direct_signature: bool,
    out: &mut String,
) {
    let mut visibly_utilized: BTreeSet<String> = BTreeSet::new();
    visibly_utilized.insert(node.prefix.clone().unwrap_or_default());
    for attr in &node.attrs {
        if let Some(ref p) = attr.prefix
            && !p.is_empty()
        {
            visibly_utilized.insert(p.clone());
        }
    }
    for prefix in inclusive_prefixes {
        if node.in_scope_ns.contains_key(prefix) {
            visibly_utilized.insert(prefix.clone());
        }
    }

    let mut next_rendered = rendered_ns.clone();
    let mut ns_to_emit: Vec<(String, String)> = Vec::new();
    for prefix in &visibly_utilized {
        let uri = node.in_scope_ns.get(prefix).map_or("", String::as_str);
        let prev = rendered_ns.get(prefix).map_or("", String::as_str);
        if uri != prev {
            if prefix.is_empty() && uri.is_empty() && !rendered_ns.contains_key("") {
                continue;
            }
            ns_to_emit.push((prefix.clone(), uri.to_string()));
            next_rendered.insert(prefix.clone(), uri.to_string());
        }
    }

    let qname = node.qname();
    out.push('<');
    out.push_str(&qname);

    for (prefix, uri) in &ns_to_emit {
        if prefix.is_empty() {
            out.push_str(" xmlns=\"");
        } else {
            out.push_str(" xmlns:");
            out.push_str(prefix);
            out.push_str("=\"");
        }
        out.push_str(&c14n_escape_attr(uri));
        out.push('"');
    }

    let mut sorted_attrs: Vec<&XmlAttr> = node.attrs.iter().collect();
    sorted_attrs.sort_by(|a, b| {
        a.namespace
            .as_deref()
            .unwrap_or("")
            .cmp(b.namespace.as_deref().unwrap_or(""))
            .then_with(|| a.local_name.cmp(&b.local_name))
    });
    for attr in sorted_attrs {
        out.push(' ');
        if let Some(ref p) = attr.prefix
            && !p.is_empty()
        {
            out.push_str(p);
            out.push(':');
        }
        out.push_str(&attr.local_name);
        out.push_str("=\"");
        out.push_str(&c14n_escape_attr(&attr.value));
        out.push('"');
    }
    out.push('>');

    for child in &node.children {
        match child {
            XmlChild::Text(t) => out.push_str(&c14n_escape_text(t)),
            XmlChild::Element(el) => {
                if skip_direct_signature && el.local_name == "Signature" && el.namespace.as_deref() == Some(XMLDSIG_NS)
                {
                    continue;
                }
                serialize_exc_c14n_node(el, &next_rendered, inclusive_prefixes, false, out);
            }
        }
    }

    out.push_str("</");
    out.push_str(&qname);
    out.push('>');
}

/// Exclusive XML Canonicalization (`http://www.w3.org/2001/10/xml-exc-c14n#`) of an XML snippet.
pub fn canonicalize_xml_exclusive(xml: &str) -> Result<String, ApiError> {
    let root = parse_xml_dom(xml)?;
    let mut out = String::with_capacity(xml.len());
    serialize_exc_c14n_node(&root, &BTreeMap::new(), &BTreeSet::new(), false, &mut out);
    Ok(out)
}

fn collect_inclusive_prefixes(parent: &XmlNode) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for el in parent.child_elements() {
        if el.local_name == "InclusiveNamespaces"
            && let Some(list) = el.attr("PrefixList")
        {
            for item in list.split_whitespace() {
                if item == "#default" {
                    set.insert(String::new());
                } else {
                    set.insert(item.to_string());
                }
            }
        }
    }
    set
}

struct DocumentAudit {
    ids: HashSet<String>,
    signature_count: usize,
    assertion_count: usize,
}

fn audit_saml_document(node: &XmlNode, audit: &mut DocumentAudit) -> Result<(), ApiError> {
    for attr in &node.attrs {
        if attr.local_name == "ID" && attr.namespace.is_none() {
            let val = attr.value.trim();
            if val.is_empty() {
                return Err(ApiError::Unauthorized(
                    "SAML element has empty ID attribute".to_string(),
                ));
            }
            if !audit.ids.insert(val.to_string()) {
                return Err(ApiError::Unauthorized(
                    "SAML response contains duplicate ID attribute".to_string(),
                ));
            }
        }
    }
    if node.local_name == "Signature" {
        audit.signature_count += 1;
    }
    if node.local_name == "Assertion" {
        audit.assertion_count += 1;
    }
    for child in node.child_elements() {
        audit_saml_document(child, audit)?;
    }
    Ok(())
}

fn verify_saml_digest(digest_alg: &str, payload: &[u8], expected_b64: &str) -> Result<(), ApiError> {
    let expected = general_purpose::STANDARD
        .decode(expected_b64.split_whitespace().collect::<String>())
        .map_err(|_| ApiError::Unauthorized("invalid SAML DigestValue encoding".to_string()))?;
    let actual: Vec<u8> = match digest_alg {
        "http://www.w3.org/2001/04/xmlenc#sha256" => Sha256::digest(payload).to_vec(),
        "http://www.w3.org/2001/04/xmldsig-more#sha384" => Sha384::digest(payload).to_vec(),
        "http://www.w3.org/2001/04/xmlenc#sha512" => Sha512::digest(payload).to_vec(),
        _ => {
            return Err(ApiError::Unauthorized(
                "unsupported SAML XML-DSig digest algorithm (SHA-256/384/512 required)".to_string(),
            ));
        }
    };
    if expected.len() == actual.len() && bool::from(expected.as_slice().ct_eq(actual.as_slice())) {
        Ok(())
    } else {
        Err(ApiError::Unauthorized(
            "SAML XML digest verification failed".to_string(),
        ))
    }
}

fn verify_saml_signature_bytes(
    spki: &X509PublicKey,
    sig_alg: &str,
    signed_info_bytes: &[u8],
    sig_b64: &str,
) -> Result<(), ApiError> {
    let sig_bytes = general_purpose::STANDARD
        .decode(sig_b64.split_whitespace().collect::<String>())
        .map_err(|_| ApiError::Unauthorized("invalid SAML SignatureValue encoding".to_string()))?;

    match (spki, sig_alg) {
        (X509PublicKey::RsaPkcs1(key), "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256") => {
            UnparsedPublicKey::new(&signature::RSA_PKCS1_2048_8192_SHA256, key)
                .verify(signed_info_bytes, &sig_bytes)
                .map_err(|_| ApiError::Unauthorized("SAML RSA-SHA256 signature verification failed".to_string()))
        }
        (X509PublicKey::RsaPkcs1(key), "http://www.w3.org/2001/04/xmldsig-more#rsa-sha384") => {
            UnparsedPublicKey::new(&signature::RSA_PKCS1_2048_8192_SHA384, key)
                .verify(signed_info_bytes, &sig_bytes)
                .map_err(|_| ApiError::Unauthorized("SAML RSA-SHA384 signature verification failed".to_string()))
        }
        (X509PublicKey::RsaPkcs1(key), "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512") => {
            UnparsedPublicKey::new(&signature::RSA_PKCS1_2048_8192_SHA512, key)
                .verify(signed_info_bytes, &sig_bytes)
                .map_err(|_| ApiError::Unauthorized("SAML RSA-SHA512 signature verification failed".to_string()))
        }
        (X509PublicKey::EcP256(key), "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256") => {
            let fixed_ok = UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, key)
                .verify(signed_info_bytes, &sig_bytes)
                .is_ok();
            let asn1_ok = !fixed_ok
                && UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, key)
                    .verify(signed_info_bytes, &sig_bytes)
                    .is_ok();
            if fixed_ok || asn1_ok {
                Ok(())
            } else {
                Err(ApiError::Unauthorized(
                    "SAML ECDSA-SHA256 signature verification failed".to_string(),
                ))
            }
        }
        (X509PublicKey::EcP384(key), "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha384") => {
            let fixed_ok = UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_FIXED, key)
                .verify(signed_info_bytes, &sig_bytes)
                .is_ok();
            let asn1_ok = !fixed_ok
                && UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_ASN1, key)
                    .verify(signed_info_bytes, &sig_bytes)
                    .is_ok();
            if fixed_ok || asn1_ok {
                Ok(())
            } else {
                Err(ApiError::Unauthorized(
                    "SAML ECDSA-SHA384 signature verification failed".to_string(),
                ))
            }
        }
        _ => Err(ApiError::Unauthorized(
            "SAML signature algorithm does not match configured IdP X.509 certificate".to_string(),
        )),
    }
}

/// Verifies a SAML 2.0 XML Response (raw XML or base64-encoded XML) against the configured `IdP`
/// X.509 certificate.
///
/// Uses a strict DOM tree + Exclusive XML C14N (`xml-exc-c14n`), enforcing single `<Signature>`
/// and `<Assertion>`, unique `ID`s, enveloped `#<id>` digest + signature, signed-subtree-only
/// claim extraction, mandatory `NotOnOrAfter`, mandatory `Audience` when configured,
/// `InResponseTo`, and non-empty `allowed_domains`.
#[allow(clippy::too_many_arguments)]
pub fn verify_saml_response(
    raw_saml_response: &str,
    cert_pem: &str,
    expected_issuer: &str,
    expected_audience: Option<&str>,
    expected_in_response_to: Option<&str>,
    allowed_domains: &[String],
    attribute_map: &Value,
    now_epoch_secs: i64,
) -> Result<VerifiedSsoIdentity, ApiError> {
    let trimmed = raw_saml_response.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SAML_BYTES * 2 {
        return Err(ApiError::Unauthorized("empty or oversized SAML response".to_string()));
    }

    let xml_string = if trimmed.starts_with('<') {
        if trimmed.len() > MAX_SAML_BYTES {
            return Err(ApiError::Unauthorized("SAML response exceeds size limit".to_string()));
        }
        trimmed.to_string()
    } else {
        let decoded = general_purpose::STANDARD
            .decode(trimmed.split_whitespace().collect::<String>())
            .map_err(|_| ApiError::Unauthorized("invalid base64 SAML response".to_string()))?;
        if decoded.len() > MAX_SAML_BYTES {
            return Err(ApiError::Unauthorized("SAML response exceeds size limit".to_string()));
        }
        String::from_utf8(decoded)
            .map_err(|_| ApiError::Unauthorized("SAML response is not valid UTF-8".to_string()))?
    };

    // XXE & DTD defense: reject any document containing DOCTYPE or ENTITY declarations.
    let upper_prefix = xml_string.to_ascii_uppercase();
    if upper_prefix.contains("<!DOCTYPE") || upper_prefix.contains("<!ENTITY") {
        return Err(ApiError::Unauthorized(
            "SAML response with DTD/ENTITY declarations is forbidden".to_string(),
        ));
    }

    let spki = parse_x509_cert_pem_spki(cert_pem)
        .map_err(|_| ApiError::Unauthorized("invalid IdP X.509 certificate configuration".to_string()))?;

    let root = parse_xml_dom(&xml_string)?;
    if root.local_name != "Response" || root.namespace.as_deref() != Some(SAMLP_NS) {
        return Err(ApiError::Unauthorized(
            "SAML document root must be samlp:Response".to_string(),
        ));
    }
    let response_id = root
        .attr("ID")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("SAML Response missing ID attribute".to_string()))?;

    // Global document structural audit: unique IDs, exactly one Signature, exactly one Assertion.
    let mut audit = DocumentAudit {
        ids: HashSet::new(),
        signature_count: 0,
        assertion_count: 0,
    };
    audit_saml_document(&root, &mut audit)?;
    if audit.signature_count != 1 {
        return Err(ApiError::Unauthorized(
            "SAML response must contain exactly one XML Signature".to_string(),
        ));
    }
    if audit.assertion_count != 1 {
        return Err(ApiError::Unauthorized(
            "SAML response must contain exactly one Assertion".to_string(),
        ));
    }

    // Require direct-child samlp:Status/samlp:StatusCode with :Success.
    let statuses = root.direct_children_named("Status", Some(SAMLP_NS));
    if statuses.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML response must contain exactly one Status element".to_string(),
        ));
    }
    let status_codes = statuses
        .first()
        .map(|s| s.direct_children_named("StatusCode", Some(SAMLP_NS)))
        .unwrap_or_default();
    let status_val = status_codes
        .first()
        .and_then(|sc| sc.attr("Value"))
        .ok_or_else(|| ApiError::Unauthorized("SAML response missing StatusCode Value".to_string()))?;
    if !status_val.ends_with(":Success") {
        return Err(ApiError::Unauthorized(format!(
            "SAML status is not Success: {status_val}"
        )));
    }

    // The single Assertion MUST be a direct child of samlp:Response (never hidden in Extensions).
    let assertions = root.direct_children_named("Assertion", Some(SAML_NS));
    let Some(&assertion) = assertions.first() else {
        return Err(ApiError::Unauthorized(
            "SAML Assertion must be a direct child of Response".to_string(),
        ));
    };
    let assertion_id = assertion
        .attr("ID")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("SAML Assertion missing ID attribute".to_string()))?;

    // Locate the single ds:Signature: it must be a direct child of either Response or Assertion.
    let resp_sigs = root.direct_children_named("Signature", Some(XMLDSIG_NS));
    let assert_sigs = assertion.direct_children_named("Signature", Some(XMLDSIG_NS));
    let (sig_node, signed_element, response_is_signed) = match (resp_sigs.first(), assert_sigs.first()) {
        (Some(&sig), None) => (sig, &root, true),
        (None, Some(&sig)) => (sig, assertion, false),
        _ => {
            return Err(ApiError::Unauthorized(
                "SAML Signature must be a direct child of Response or Assertion".to_string(),
            ));
        }
    };

    let signed_infos = sig_node.direct_children_named("SignedInfo", Some(XMLDSIG_NS));
    if signed_infos.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML Signature must contain exactly one SignedInfo".to_string(),
        ));
    }
    let signed_info = signed_infos
        .first()
        .copied()
        .ok_or_else(|| ApiError::Unauthorized("missing SignedInfo".to_string()))?;

    let sig_values = sig_node.direct_children_named("SignatureValue", Some(XMLDSIG_NS));
    if sig_values.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML Signature must contain exactly one SignatureValue".to_string(),
        ));
    }
    let signature_value = sig_values.first().map(|el| el.text_content()).unwrap_or_default();

    // CanonicalizationMethod (if present must be xml-exc-c14n#).
    let c14n_methods = signed_info.direct_children_named("CanonicalizationMethod", Some(XMLDSIG_NS));
    if c14n_methods.len() > 1 {
        return Err(ApiError::Unauthorized(
            "multiple CanonicalizationMethod elements are forbidden".to_string(),
        ));
    }
    let signed_info_prefixes = if let Some(&cm) = c14n_methods.first() {
        let alg = cm.attr("Algorithm").unwrap_or_default();
        if alg != EXC_C14N_ALG {
            return Err(ApiError::Unauthorized(
                "unsupported SAML CanonicalizationMethod (xml-exc-c14n# required)".to_string(),
            ));
        }
        collect_inclusive_prefixes(cm)
    } else {
        BTreeSet::new()
    };

    // SignatureMethod
    let sig_methods = signed_info.direct_children_named("SignatureMethod", Some(XMLDSIG_NS));
    if sig_methods.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML SignedInfo must contain exactly one SignatureMethod".to_string(),
        ));
    }
    let sig_alg = sig_methods
        .first()
        .and_then(|el| el.attr("Algorithm"))
        .ok_or_else(|| ApiError::Unauthorized("SAML SignatureMethod missing Algorithm".to_string()))?;

    // Exactly one Reference with a non-empty `#<id>` URI matching `signed_element/@ID`.
    let references = signed_info.direct_children_named("Reference", Some(XMLDSIG_NS));
    if references.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML SignedInfo must contain exactly one Reference".to_string(),
        ));
    }
    let reference = references
        .first()
        .copied()
        .ok_or_else(|| ApiError::Unauthorized("missing Reference".to_string()))?;
    let ref_uri = reference
        .attr("URI")
        .map(str::trim)
        .ok_or_else(|| ApiError::Unauthorized("SAML Reference missing URI attribute".to_string()))?;
    let ref_id = ref_uri
        .strip_prefix('#')
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("SAML Reference URI must be a non-empty #<id> fragment".to_string()))?;

    let expected_signed_id = if response_is_signed { response_id } else { assertion_id };
    if ref_id != expected_signed_id {
        return Err(ApiError::Unauthorized(
            "SAML Reference URI does not match the signed parent element ID".to_string(),
        ));
    }

    // Validate Reference Transforms (allow only enveloped-signature + xml-exc-c14n#).
    let mut ref_prefixes = BTreeSet::new();
    let transforms_groups = reference.direct_children_named("Transforms", Some(XMLDSIG_NS));
    if transforms_groups.len() > 1 {
        return Err(ApiError::Unauthorized(
            "multiple Transforms elements are forbidden".to_string(),
        ));
    }
    if let Some(&transforms_group) = transforms_groups.first() {
        let mut saw_enveloped = false;
        for tr in transforms_group.direct_children_named("Transform", Some(XMLDSIG_NS)) {
            let alg = tr.attr("Algorithm").unwrap_or_default();
            match alg {
                ENVELOPED_SIG_TRANSFORM => saw_enveloped = true,
                EXC_C14N_ALG => {
                    ref_prefixes.extend(collect_inclusive_prefixes(tr));
                }
                _ => {
                    return Err(ApiError::Unauthorized(
                        "unsupported SAML Reference Transform algorithm".to_string(),
                    ));
                }
            }
        }
        if !saw_enveloped {
            return Err(ApiError::Unauthorized(
                "SAML Reference Transforms must include enveloped-signature".to_string(),
            ));
        }
    }

    let digest_methods = reference.direct_children_named("DigestMethod", Some(XMLDSIG_NS));
    let digest_values = reference.direct_children_named("DigestValue", Some(XMLDSIG_NS));
    if digest_methods.len() != 1 || digest_values.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML Reference must contain exactly one DigestMethod and DigestValue".to_string(),
        ));
    }
    let digest_alg = digest_methods
        .first()
        .and_then(|el| el.attr("Algorithm"))
        .ok_or_else(|| ApiError::Unauthorized("SAML DigestMethod missing Algorithm".to_string()))?;
    let digest_value = digest_values.first().map(|el| el.text_content()).unwrap_or_default();

    // Verify enveloped digest over the canonicalized signed element (with direct Signature omitted)
    // and verify the XML-DSig signature over canonicalized SignedInfo.
    let mut canonical_target = String::new();
    serialize_exc_c14n_node(
        signed_element,
        &BTreeMap::new(),
        &ref_prefixes,
        true,
        &mut canonical_target,
    );
    verify_saml_digest(digest_alg, canonical_target.as_bytes(), &digest_value)?;

    let mut canonical_signed_info = String::new();
    serialize_exc_c14n_node(
        signed_info,
        &BTreeMap::new(),
        &signed_info_prefixes,
        false,
        &mut canonical_signed_info,
    );
    verify_saml_signature_bytes(&spki, sig_alg, canonical_signed_info.as_bytes(), &signature_value)?;

    // -----------------------------------------------------------------------
    // Claim extraction STRICTLY from inside the cryptographically verified Assertion!
    // -----------------------------------------------------------------------

    // 1. Issuer (direct child of verified Assertion)
    let issuers = assertion.direct_children_named("Issuer", Some(SAML_NS));
    if issuers.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML Assertion must contain exactly one Issuer".to_string(),
        ));
    }
    let actual_issuer = issuers.first().map(|el| el.text_content()).unwrap_or_default();
    if actual_issuer.trim() != expected_issuer {
        return Err(ApiError::Unauthorized("SAML Issuer mismatch".to_string()));
    }

    // 2. Subject -> NameID and SubjectConfirmationData (InResponseTo & NotOnOrAfter)
    let subjects = assertion.direct_children_named("Subject", Some(SAML_NS));
    if subjects.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML Assertion must contain exactly one Subject".to_string(),
        ));
    }
    let subject = subjects
        .first()
        .copied()
        .ok_or_else(|| ApiError::Unauthorized("missing Subject".to_string()))?;
    let name_ids = subject.direct_children_named("NameID", Some(SAML_NS));
    if name_ids.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML Subject must contain exactly one NameID".to_string(),
        ));
    }
    let external_subject = name_ids
        .first()
        .map(|el| el.text_content().trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("SAML Assertion missing NameID".to_string()))?;

    let mut scd_in_response_to: Option<String> = None;
    for sc in subject.direct_children_named("SubjectConfirmation", Some(SAML_NS)) {
        for scd in sc.direct_children_named("SubjectConfirmationData", Some(SAML_NS)) {
            if let Some(irt) = scd.attr("InResponseTo").map(str::trim).filter(|s| !s.is_empty()) {
                if scd_in_response_to.as_deref().is_some_and(|prev| prev != irt) {
                    return Err(ApiError::Unauthorized(
                        "conflicting SAML SubjectConfirmationData InResponseTo".to_string(),
                    ));
                }
                scd_in_response_to = Some(irt.to_string());
            }
            if let Some(noa) = scd.attr("NotOnOrAfter") {
                let ts = Timestamp::parse_rfc3339(noa)
                    .map_err(|_| ApiError::Unauthorized("invalid SubjectConfirmationData NotOnOrAfter".to_string()))?;
                if now_epoch_secs - SAML_CLOCK_SKEW_SECS >= ts.unix_timestamp() {
                    return Err(ApiError::Unauthorized(
                        "SAML SubjectConfirmationData has expired".to_string(),
                    ));
                }
            }
        }
    }

    if let Some(expected_irt) = expected_in_response_to.filter(|s| !s.is_empty()) {
        let resp_irt = root.attr("InResponseTo").map(str::trim).filter(|s| !s.is_empty());
        if let Some(r_irt) = resp_irt
            && r_irt != expected_irt
        {
            return Err(ApiError::Unauthorized(
                "SAML Response InResponseTo mismatch".to_string(),
            ));
        }
        if let Some(ref s_irt) = scd_in_response_to
            && s_irt != expected_irt
        {
            return Err(ApiError::Unauthorized(
                "SAML SubjectConfirmationData InResponseTo mismatch".to_string(),
            ));
        }
        // Require InResponseTo to be cryptographically covered by the verified signature!
        let signed_irt_ok = if response_is_signed {
            resp_irt == Some(expected_irt) || scd_in_response_to.as_deref() == Some(expected_irt)
        } else {
            scd_in_response_to.as_deref() == Some(expected_irt)
        };
        if !signed_irt_ok {
            return Err(ApiError::Unauthorized(
                "SAML signed element missing matching InResponseTo".to_string(),
            ));
        }
    }

    // 3. Conditions (required, mandatory NotOnOrAfter, fail-closed Audience)
    let conditions_list = assertion.direct_children_named("Conditions", Some(SAML_NS));
    if conditions_list.len() != 1 {
        return Err(ApiError::Unauthorized(
            "SAML Assertion must contain exactly one Conditions element".to_string(),
        ));
    }
    let conditions = conditions_list
        .first()
        .copied()
        .ok_or_else(|| ApiError::Unauthorized("missing Conditions".to_string()))?;

    if let Some(nb) = conditions.attr("NotBefore") {
        let ts = Timestamp::parse_rfc3339(nb)
            .map_err(|_| ApiError::Unauthorized("invalid SAML NotBefore timestamp".to_string()))?;
        if now_epoch_secs + SAML_CLOCK_SKEW_SECS < ts.unix_timestamp() {
            return Err(ApiError::Unauthorized("SAML assertion is not yet valid".to_string()));
        }
    }
    let noa_str = conditions
        .attr("NotOnOrAfter")
        .ok_or_else(|| ApiError::Unauthorized("SAML Conditions missing mandatory NotOnOrAfter".to_string()))?;
    let noa_ts = Timestamp::parse_rfc3339(noa_str)
        .map_err(|_| ApiError::Unauthorized("invalid SAML NotOnOrAfter timestamp".to_string()))?;
    if now_epoch_secs - SAML_CLOCK_SKEW_SECS >= noa_ts.unix_timestamp() {
        return Err(ApiError::Unauthorized("SAML assertion has expired".to_string()));
    }

    let mut audiences: Vec<String> = Vec::new();
    for ar in conditions.direct_children_named("AudienceRestriction", Some(SAML_NS)) {
        for aud in ar.direct_children_named("Audience", Some(SAML_NS)) {
            let text = aud.text_content().trim().to_string();
            if !text.is_empty() {
                audiences.push(text);
            }
        }
    }
    if let Some(expected_aud) = expected_audience.filter(|s| !s.is_empty())
        && (audiences.is_empty() || !audiences.iter().any(|a| a == expected_aud))
    {
        return Err(ApiError::Unauthorized(
            "SAML Audience missing or mismatched".to_string(),
        ));
    }

    // 4. AttributeStatement (strictly direct children of verified Assertion)
    let mut attributes: HashMap<String, String> = HashMap::new();
    for stmt in assertion.direct_children_named("AttributeStatement", Some(SAML_NS)) {
        for attr_el in stmt.direct_children_named("Attribute", Some(SAML_NS)) {
            let Some(attr_name) = attr_el.attr("Name").map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            for val_el in attr_el.direct_children_named("AttributeValue", Some(SAML_NS)) {
                let text = val_el.text_content().trim().to_string();
                if !text.is_empty() {
                    attributes.entry(attr_name.to_string()).or_insert(text);
                }
            }
        }
    }

    let email_attr_key = attribute_map.get("email").and_then(Value::as_str).unwrap_or("email");
    let email = attributes
        .get(email_attr_key)
        .or_else(|| attributes.get("email"))
        .or_else(|| attributes.get("mail"))
        .or_else(|| attributes.get("http://schemas.xmlsoap.org/ws/2005/05/identity/claims/emailaddress"))
        .cloned()
        .or_else(|| external_subject.contains('@').then(|| external_subject.clone()))
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.contains('@'))
        .ok_or_else(|| ApiError::Unauthorized("SAML assertion missing email attribute".to_string()))?;

    check_email_allowed_domain(&email, allowed_domains)?;

    let name_attr_key = attribute_map
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("displayName");
    let display_name = attributes
        .get(name_attr_key)
        .or_else(|| attributes.get("displayName"))
        .or_else(|| attributes.get("name"))
        .or_else(|| attributes.get("http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            email
                .split_once('@')
                .map_or_else(|| email.clone(), |(local, _)| local.to_string())
        });

    Ok(VerifiedSsoIdentity {
        external_subject,
        email,
        display_name,
        assertion_id: Some(assertion_id.to_string()),
        assertion_expires_at: Some(noa_ts),
    })
}

// ---------------------------------------------------------------------------
// Enforce-SSO Check for Password Logins
// ---------------------------------------------------------------------------

/// Enforces `workspace_sso_providers.enforce_sso = true` on password login attempts.
///
/// Global instance administrators (`role == "admin"`) and workspace `owner`s retain break-glass
/// password access; all other accounts matching a verified SSO domain or an active linked SSO
/// identity on an enabled enforcing provider are rejected with `403 Forbidden`.
pub async fn check_password_login_allowed(
    db: &impl ConnectionTrait,
    user_id: Uuid,
    user_email: &str,
    user_global_role: &str,
) -> Result<(), ApiError> {
    if user_global_role == "admin" {
        return Ok(());
    }
    let domain = extract_email_domain(user_email);
    let enforced_by_verified_domain = if domain.is_empty() {
        false
    } else {
        db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 \
             FROM sso_verified_domains vd \
             JOIN workspace_sso_providers p ON p.id = vd.provider_id \
             WHERE vd.domain = $1 \
               AND p.enabled = true \
               AND p.enforce_sso = true \
               AND NOT EXISTS ( \
                   SELECT 1 FROM workspace_members wm \
                   WHERE wm.workspace_id = p.workspace_id \
                     AND wm.user_id = $2 \
                     AND wm.role = 'owner' \
               ) \
             LIMIT 1",
            vec![domain.into(), user_id.into()],
        ))
        .await?
        .is_some()
    };

    if enforced_by_verified_domain {
        return Err(ApiError::Forbidden(
            "SSO is enforced for your email domain; please sign in using your workspace SSO provider".to_string(),
        ));
    }

    let enforced_by_linked_identity = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 \
             FROM sso_identities si \
             JOIN workspace_sso_providers p ON p.id = si.provider_id \
             JOIN workspace_members wm ON wm.workspace_id = p.workspace_id AND wm.user_id = si.user_id \
             WHERE si.user_id = $1 \
               AND p.enabled = true \
               AND p.enforce_sso = true \
               AND wm.role <> 'owner' \
             LIMIT 1",
            vec![user_id.into()],
        ))
        .await?
        .is_some();

    if enforced_by_linked_identity {
        return Err(ApiError::Forbidden(
            "SSO is enforced for your account; please sign in using your workspace SSO provider".to_string(),
        ));
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// DTOs & Row Types
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct SsoProviderResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub protocol: String,
    pub slug: String,
    pub display_name: String,
    pub enabled: bool,
    pub enforce_sso: bool,
    pub issuer_url: String,
    pub client_id: Option<String>,
    pub jwks_uri: Option<String>,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub saml_idp_entity_id: Option<String>,
    pub saml_sso_url: Option<String>,
    pub saml_idp_cert_pem: Option<String>,
    pub allowed_domains: Vec<String>,
    pub verified_domains: Vec<String>,
    pub attribute_map: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, FromQueryResult)]
struct SsoProviderRow {
    id: Uuid,
    workspace_id: Uuid,
    protocol: String,
    slug: String,
    display_name: String,
    enabled: bool,
    enforce_sso: bool,
    issuer_url: String,
    client_id: Option<String>,
    jwks_uri: Option<String>,
    authorization_endpoint: Option<String>,
    token_endpoint: Option<String>,
    saml_idp_entity_id: Option<String>,
    saml_sso_url: Option<String>,
    saml_idp_cert_pem: Option<String>,
    allowed_domains: Vec<String>,
    attribute_map: Value,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl SsoProviderRow {
    fn into_response(self, verified_domains: Vec<String>) -> SsoProviderResponse {
        SsoProviderResponse {
            id: self.id,
            workspace_id: self.workspace_id,
            protocol: self.protocol,
            slug: self.slug,
            display_name: self.display_name,
            enabled: self.enabled,
            enforce_sso: self.enforce_sso,
            issuer_url: self.issuer_url,
            client_id: self.client_id,
            jwks_uri: self.jwks_uri,
            authorization_endpoint: self.authorization_endpoint,
            token_endpoint: self.token_endpoint,
            saml_idp_entity_id: self.saml_idp_entity_id,
            saml_sso_url: self.saml_sso_url,
            saml_idp_cert_pem: self.saml_idp_cert_pem,
            allowed_domains: self.allowed_domains,
            verified_domains,
            attribute_map: self.attribute_map,
            created_at: self.created_at.to_rfc3339(),
            updated_at: self.updated_at.to_rfc3339(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSsoProviderRequest {
    pub protocol: String,
    pub slug: String,
    pub display_name: String,
    pub enabled: Option<bool>,
    pub enforce_sso: Option<bool>,
    pub issuer_url: String,
    pub client_id: Option<String>,
    pub jwks_uri: Option<String>,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub saml_idp_entity_id: Option<String>,
    pub saml_sso_url: Option<String>,
    pub saml_idp_cert_pem: Option<String>,
    pub allowed_domains: Option<Vec<String>>,
    /// Instance administrators only: mark `allowed_domains` as globally verified for this provider.
    pub verify_domains: Option<bool>,
    pub attribute_map: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateSsoProviderRequest {
    pub display_name: Option<String>,
    pub enabled: Option<bool>,
    pub enforce_sso: Option<bool>,
    pub issuer_url: Option<String>,
    pub client_id: Option<String>,
    pub jwks_uri: Option<String>,
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub saml_idp_entity_id: Option<String>,
    pub saml_sso_url: Option<String>,
    pub saml_idp_cert_pem: Option<String>,
    pub allowed_domains: Option<Vec<String>>,
    /// Instance administrators only: mark `allowed_domains` as globally verified for this provider.
    pub verify_domains: Option<bool>,
    pub attribute_map: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartSsoLoginRequest {
    pub redirect_to: Option<String>,
    pub redirect_uri: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StartSsoLoginResponse {
    pub state: String,
    pub authorization_url: String,
    pub protocol: String,
    pub code_challenge_method: Option<&'static str>,
    pub expires_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SsoCallbackRequest {
    pub state: String,
    pub code: Option<String>,
    pub saml_response: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PublicSsoProvider {
    pub id: Uuid,
    pub slug: String,
    pub display_name: String,
    pub protocol: String,
    pub enforce_sso: bool,
}

#[derive(Debug, Serialize)]
pub struct DeprovisionResponse {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub sessions_revoked: u64,
    pub oauth_grants_revoked: usize,
    pub sso_identities_removed: u64,
    pub membership_removed: bool,
    pub session_version: i64,
    pub global_sessions_revoked: bool,
}

async fn require_workspace_admin_read(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    workspace_id: Uuid,
) -> Result<Uuid, ApiError> {
    if let Some(bot_ctx) = bot {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }
    let (actor_id, role, is_bot) = require_workspace_access_from_auth(state, claims, bot, workspace_id).await?;
    if !matches!(role.as_str(), "owner" | "admin") || (is_bot && bot.is_none()) {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }
    Ok(actor_id)
}

async fn load_verified_domains_for_provider(
    db: &impl ConnectionTrait,
    provider_id: Uuid,
) -> Result<Vec<String>, ApiError> {
    #[derive(FromQueryResult)]
    struct DomainRow {
        domain: String,
    }
    let rows = DomainRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT domain FROM sso_verified_domains WHERE provider_id = $1 ORDER BY domain ASC",
        vec![provider_id.into()],
    ))
    .all(db)
    .await?;
    Ok(rows.into_iter().map(|r| r.domain).collect())
}

async fn load_verified_domains_for_workspace(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
) -> Result<HashMap<Uuid, Vec<String>>, ApiError> {
    #[derive(FromQueryResult)]
    struct ProviderDomainRow {
        provider_id: Uuid,
        domain: String,
    }
    let rows = ProviderDomainRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT provider_id, domain FROM sso_verified_domains WHERE workspace_id = $1 ORDER BY domain ASC",
        vec![workspace_id.into()],
    ))
    .all(db)
    .await?;
    let mut map: HashMap<Uuid, Vec<String>> = HashMap::new();
    for r in rows {
        map.entry(r.provider_id).or_default().push(r.domain);
    }
    Ok(map)
}

async fn sync_verified_domains(
    tx: &impl ConnectionTrait,
    workspace_id: Uuid,
    provider_id: Uuid,
    actor_id: Uuid,
    allowed_domains: &[String],
    verify_domains: Option<bool>,
    is_instance_admin: bool,
) -> Result<Vec<String>, ApiError> {
    if verify_domains == Some(true) {
        if !is_instance_admin {
            return Err(ApiError::forbidden(
                "only an instance administrator may verify SSO domains",
            ));
        }
        for domain in allowed_domains {
            let conflict = tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT provider_id FROM sso_verified_domains WHERE domain = $1 AND provider_id <> $2",
                    vec![domain.clone().into(), provider_id.into()],
                ))
                .await?;
            if conflict.is_some() {
                return Err(ApiError::Conflict(format!(
                    "domain `{domain}` is already verified by another SSO provider"
                )));
            }
        }
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM sso_verified_domains WHERE provider_id = $1 AND NOT (domain = ANY($2))",
            vec![provider_id.into(), allowed_domains.to_vec().into()],
        ))
        .await?;
        for domain in allowed_domains {
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO sso_verified_domains (domain, workspace_id, provider_id, verified_by, verified_at) \
                 VALUES ($1, $2, $3, $4, now()) \
                 ON CONFLICT (domain) DO UPDATE SET \
                     workspace_id = EXCLUDED.workspace_id, \
                     provider_id = EXCLUDED.provider_id, \
                     verified_by = EXCLUDED.verified_by, \
                     verified_at = now()",
                vec![
                    domain.clone().into(),
                    workspace_id.into(),
                    provider_id.into(),
                    actor_id.into(),
                ],
            ))
            .await?;
        }
    } else if verify_domains == Some(false) {
        if !is_instance_admin {
            return Err(ApiError::forbidden(
                "only an instance administrator may modify verified SSO domains",
            ));
        }
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM sso_verified_domains WHERE provider_id = $1",
            vec![provider_id.into()],
        ))
        .await?;
    } else {
        // Keep existing verified domains pruned to the active allowed_domains set.
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM sso_verified_domains WHERE provider_id = $1 AND NOT (domain = ANY($2))",
            vec![provider_id.into(), allowed_domains.to_vec().into()],
        ))
        .await?;
    }
    load_verified_domains_for_provider(tx, provider_id).await
}

async fn is_caller_instance_admin(
    tx: &impl ConnectionTrait,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
) -> Result<(Uuid, bool), ApiError> {
    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    if bot.is_some() {
        return Ok((actor_id, false));
    }
    let role = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role FROM users WHERE id = $1 AND entity_type = 'human' AND is_active",
            vec![actor_id.into()],
        ))
        .await?
        .and_then(|r| r.try_get::<String>("", "role").ok());
    Ok((actor_id, role.as_deref() == Some("admin")))
}

#[allow(clippy::too_many_arguments)]
fn validate_provider_fields(
    protocol: &str,
    display_name: &str,
    issuer_url: &str,
    client_id: Option<&str>,
    jwks_uri: Option<&str>,
    authorization_endpoint: Option<&str>,
    token_endpoint: Option<&str>,
    saml_idp_entity_id: Option<&str>,
    saml_sso_url: Option<&str>,
    saml_idp_cert_pem: Option<&str>,
    allowed_domains: &[String],
    attribute_map: &Value,
) -> Result<(), ApiError> {
    let name = display_name.trim();
    if name.is_empty() || name.len() > 120 {
        return Err(ApiError::BadRequest(
            "display_name must be 1-120 characters".to_string(),
        ));
    }
    if allowed_domains.is_empty() {
        return Err(ApiError::BadRequest(
            "SSO provider must configure at least one allowed email domain".to_string(),
        ));
    }
    if !attribute_map.is_object() {
        return Err(ApiError::BadRequest("attribute_map must be a JSON object".to_string()));
    }
    validate_sso_https_url(issuer_url, "issuer_url")?;
    if let Some(u) = jwks_uri.map(str::trim).filter(|s| !s.is_empty()) {
        validate_sso_https_url(u, "jwks_uri")?;
    }
    if let Some(u) = authorization_endpoint.map(str::trim).filter(|s| !s.is_empty()) {
        validate_sso_https_url(u, "authorization_endpoint")?;
    }
    if let Some(u) = token_endpoint.map(str::trim).filter(|s| !s.is_empty()) {
        validate_sso_https_url(u, "token_endpoint")?;
    }
    if let Some(u) = saml_sso_url.map(str::trim).filter(|s| !s.is_empty()) {
        validate_sso_https_url(u, "saml_sso_url")?;
    }

    match protocol {
        "oidc" => {
            if client_id.is_none_or(|s| s.trim().is_empty()) {
                return Err(ApiError::BadRequest(
                    "OIDC provider requires a non-empty client_id".to_string(),
                ));
            }
            if jwks_uri.is_none_or(|s| s.trim().is_empty()) {
                return Err(ApiError::BadRequest(
                    "OIDC provider requires an HTTPS jwks_uri".to_string(),
                ));
            }
        }
        "saml" => {
            if saml_idp_entity_id.is_none_or(|s| s.trim().is_empty()) {
                return Err(ApiError::BadRequest(
                    "SAML provider requires saml_idp_entity_id".to_string(),
                ));
            }
            if saml_sso_url.is_none_or(|s| s.trim().is_empty()) {
                return Err(ApiError::BadRequest(
                    "SAML provider requires an HTTPS saml_sso_url".to_string(),
                ));
            }
            let cert = saml_idp_cert_pem
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError::BadRequest("SAML provider requires saml_idp_cert_pem".to_string()))?;
            parse_x509_cert_pem_spki(cert)?;
        }
        _ => {
            return Err(ApiError::BadRequest("unsupported SSO protocol".to_string()));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Admin CRUD & Workspace-Scoped Instant Deprovision Handlers
// ---------------------------------------------------------------------------

/// `GET /api/v1/workspaces/{workspace_id}/sso/providers`
pub async fn list_sso_providers(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_admin_read(&state, &claims, bot.as_ref(), workspace_id).await?;

    let rows = SsoProviderRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, protocol, slug, display_name, enabled, enforce_sso, \
                issuer_url, client_id, jwks_uri, authorization_endpoint, token_endpoint, \
                saml_idp_entity_id, saml_sso_url, saml_idp_cert_pem, allowed_domains, \
                attribute_map, created_at, updated_at \
         FROM workspace_sso_providers \
         WHERE workspace_id = $1 \
         ORDER BY created_at ASC",
        vec![workspace_id.into()],
    ))
    .all(&state.db)
    .await?;

    let mut verified_by_provider = load_verified_domains_for_workspace(&state.db, workspace_id).await?;
    let items: Vec<SsoProviderResponse> = rows
        .into_iter()
        .map(|row| {
            let verified = verified_by_provider.remove(&row.id).unwrap_or_default();
            row.into_response(verified)
        })
        .collect();
    Ok(ApiResponse::success(json!({ "items": items })))
}

/// `POST /api/v1/workspaces/{workspace_id}/sso/providers`
pub async fn create_sso_provider(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<CreateSsoProviderRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let protocol = validate_protocol(&req.protocol)?;
    let slug = validate_sso_slug(&req.slug)?;
    let display_name = req.display_name.trim().to_string();
    let allowed_domains = normalize_allowed_domains(req.allowed_domains.as_deref().unwrap_or(&[]))?;
    let attribute_map = req.attribute_map.unwrap_or_else(|| json!({}));

    validate_provider_fields(
        protocol,
        &display_name,
        &req.issuer_url,
        req.client_id.as_deref(),
        req.jwks_uri.as_deref(),
        req.authorization_endpoint.as_deref(),
        req.token_endpoint.as_deref(),
        req.saml_idp_entity_id.as_deref(),
        req.saml_sso_url.as_deref(),
        req.saml_idp_cert_pem.as_deref(),
        &allowed_domains,
        &attribute_map,
    )?;

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let (actor_id, is_instance_admin) = is_caller_instance_admin(locks.tx(), &claims, bot.as_ref()).await?;

    let exists = locks
        .tx()
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_sso_providers WHERE workspace_id = $1 AND slug = $2",
            vec![workspace_id.into(), slug.clone().into()],
        ))
        .await?
        .is_some();
    if exists {
        return Err(ApiError::Conflict(format!(
            "SSO provider with slug `{slug}` already exists in this workspace"
        )));
    }

    let row = SsoProviderRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_sso_providers (\
             workspace_id, protocol, slug, display_name, enabled, enforce_sso, issuer_url, \
             client_id, jwks_uri, authorization_endpoint, token_endpoint, \
             saml_idp_entity_id, saml_sso_url, saml_idp_cert_pem, allowed_domains, attribute_map\
         ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16) \
         RETURNING id, workspace_id, protocol, slug, display_name, enabled, enforce_sso, \
                   issuer_url, client_id, jwks_uri, authorization_endpoint, token_endpoint, \
                   saml_idp_entity_id, saml_sso_url, saml_idp_cert_pem, allowed_domains, \
                   attribute_map, created_at, updated_at",
        vec![
            workspace_id.into(),
            protocol.to_string().into(),
            slug.into(),
            display_name.into(),
            req.enabled.unwrap_or(true).into(),
            req.enforce_sso.unwrap_or(false).into(),
            req.issuer_url.trim().to_string().into(),
            req.client_id.map(|s| s.trim().to_string()).into(),
            req.jwks_uri.map(|s| s.trim().to_string()).into(),
            req.authorization_endpoint.map(|s| s.trim().to_string()).into(),
            req.token_endpoint.map(|s| s.trim().to_string()).into(),
            req.saml_idp_entity_id.map(|s| s.trim().to_string()).into(),
            req.saml_sso_url.map(|s| s.trim().to_string()).into(),
            req.saml_idp_cert_pem.map(|s| s.trim().to_string()).into(),
            allowed_domains.clone().into(),
            attribute_map.into(),
        ],
    ))
    .one(locks.tx())
    .await?
    .ok_or(ApiError::Internal)?;

    let verified_domains = sync_verified_domains(
        locks.tx(),
        workspace_id,
        row.id,
        actor_id,
        &allowed_domains,
        req.verify_domains,
        is_instance_admin,
    )
    .await?;

    locks.commit().await?;
    Ok(ApiResponse::success(row.into_response(verified_domains)))
}

/// `PATCH /api/v1/workspaces/{workspace_id}/sso/providers/{provider_id}`
pub async fn update_sso_provider(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, provider_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateSsoProviderRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let (actor_id, is_instance_admin) = is_caller_instance_admin(locks.tx(), &claims, bot.as_ref()).await?;

    let current = locks::lock_sso_provider_in_workspace(locks.tx(), workspace_id, provider_id)
        .await?
        .ok_or_else(|| ApiError::not_found("SSO provider not found"))?;

    let display_name = req.display_name.map_or(current.display_name, |s| s.trim().to_string());
    let enabled = req.enabled.unwrap_or(current.enabled);
    let enforce_sso = req.enforce_sso.unwrap_or(current.enforce_sso);
    let issuer_url = req.issuer_url.map_or(current.issuer_url, |s| s.trim().to_string());
    let client_id = req.client_id.map(|s| s.trim().to_string()).or(current.client_id);
    let jwks_uri = req.jwks_uri.map(|s| s.trim().to_string()).or(current.jwks_uri);
    let authorization_endpoint = req
        .authorization_endpoint
        .map(|s| s.trim().to_string())
        .or(current.authorization_endpoint);
    let token_endpoint = req
        .token_endpoint
        .map(|s| s.trim().to_string())
        .or(current.token_endpoint);
    let saml_idp_entity_id = req
        .saml_idp_entity_id
        .map(|s| s.trim().to_string())
        .or(current.saml_idp_entity_id);
    let saml_sso_url = req.saml_sso_url.map(|s| s.trim().to_string()).or(current.saml_sso_url);
    let saml_idp_cert_pem = req
        .saml_idp_cert_pem
        .map(|s| s.trim().to_string())
        .or(current.saml_idp_cert_pem);
    let allowed_domains = match req.allowed_domains {
        Some(list) => normalize_allowed_domains(&list)?,
        None => current.allowed_domains,
    };
    let attribute_map = req.attribute_map.unwrap_or(current.attribute_map);

    validate_provider_fields(
        &current.protocol,
        &display_name,
        &issuer_url,
        client_id.as_deref(),
        jwks_uri.as_deref(),
        authorization_endpoint.as_deref(),
        token_endpoint.as_deref(),
        saml_idp_entity_id.as_deref(),
        saml_sso_url.as_deref(),
        saml_idp_cert_pem.as_deref(),
        &allowed_domains,
        &attribute_map,
    )?;

    let updated = SsoProviderRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE workspace_sso_providers \
         SET display_name = $3, enabled = $4, enforce_sso = $5, issuer_url = $6, \
             client_id = $7, jwks_uri = $8, authorization_endpoint = $9, token_endpoint = $10, \
             saml_idp_entity_id = $11, saml_sso_url = $12, saml_idp_cert_pem = $13, \
             allowed_domains = $14, attribute_map = $15, updated_at = now() \
         WHERE workspace_id = $1 AND id = $2 \
         RETURNING id, workspace_id, protocol, slug, display_name, enabled, enforce_sso, \
                   issuer_url, client_id, jwks_uri, authorization_endpoint, token_endpoint, \
                   saml_idp_entity_id, saml_sso_url, saml_idp_cert_pem, allowed_domains, \
                   attribute_map, created_at, updated_at",
        vec![
            workspace_id.into(),
            provider_id.into(),
            display_name.into(),
            enabled.into(),
            enforce_sso.into(),
            issuer_url.into(),
            client_id.into(),
            jwks_uri.into(),
            authorization_endpoint.into(),
            token_endpoint.into(),
            saml_idp_entity_id.into(),
            saml_sso_url.into(),
            saml_idp_cert_pem.into(),
            allowed_domains.clone().into(),
            attribute_map.into(),
        ],
    ))
    .one(locks.tx())
    .await?
    .ok_or(ApiError::Internal)?;

    let verified_domains = sync_verified_domains(
        locks.tx(),
        workspace_id,
        provider_id,
        actor_id,
        &allowed_domains,
        req.verify_domains,
        is_instance_admin,
    )
    .await?;

    locks.commit().await?;
    Ok(ApiResponse::success(updated.into_response(verified_domains)))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/sso/providers/{provider_id}`
pub async fn delete_sso_provider(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, provider_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let deleted = locks
        .tx()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM workspace_sso_providers WHERE workspace_id = $1 AND id = $2",
            vec![workspace_id.into(), provider_id.into()],
        ))
        .await?;

    if deleted.rows_affected() == 0 {
        return Err(ApiError::not_found("SSO provider not found"));
    }

    locks.commit().await?;
    Ok(ApiResponse::success(json!({ "deleted": true, "id": provider_id })))
}

/// `POST /api/v1/workspaces/{workspace_id}/sso/deprovision/{user_id}`
///
/// Atomically removes workspace membership, workspace SSO identity links, workspace OAuth grants,
/// private views, and site access, and advances the Flow authorization epoch.
/// Global `console_sessions` revocation and `users.session_version` bump are performed ONLY when
/// the target is not a global instance admin AND either has zero memberships/SSO identities in any
/// other workspace OR the caller is a global instance administrator.
pub async fn deprovision_sso_user(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, target_user_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    // Acquire W -> A (users in deterministic UUID order) STRICTLY BEFORE S (advance_epoch).
    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, actors) = locks
        .writer_and_target_for_revocation(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat, target_user_id)
        .await?;
    if !matches!(actors.operator_role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let is_instance_admin = actors.actor_global_role == "admin" && bot.is_none();
    let target_user = actors
        .target_user
        .ok_or_else(|| ApiError::not_found("target user not found"))?;
    if target_user.entity_type != "human" {
        return Err(ApiError::forbidden("cannot SSO-deprovision a bot account"));
    }
    if target_user.role == "admin" && !is_instance_admin {
        return Err(ApiError::forbidden(
            "workspace administrators cannot deprovision a global instance administrator",
        ));
    }

    let tx = locks.tx();

    // Check target belongs to this workspace (membership or SSO identity) — cross-tenant guard.
    let member_role = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT role FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
            vec![workspace_id.into(), target_user_id.into()],
        ))
        .await?
        .and_then(|row| row.try_get::<String>("", "role").ok());

    let has_sso_link = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM sso_identities WHERE workspace_id = $1 AND user_id = $2 LIMIT 1",
            vec![workspace_id.into(), target_user_id.into()],
        ))
        .await?
        .is_some();

    if member_role.is_none() && !has_sso_link {
        return Err(ApiError::not_found("target user not found in workspace"));
    }
    if member_role.as_deref() == Some("owner") {
        return Err(ApiError::forbidden("cannot deprovision workspace owner"));
    }

    // Level S: advance Flow authorization epoch AFTER all level-A user locks are held.
    let advanced_epoch = locks::advance_epoch(&locks.fence()?).await?;

    let has_other_workspaces = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_members WHERE user_id = $1 AND workspace_id <> $2 \
             UNION ALL \
             SELECT 1 FROM sso_identities WHERE user_id = $1 AND workspace_id <> $2 \
             LIMIT 1",
            vec![target_user_id.into(), workspace_id.into()],
        ))
        .await?
        .is_some();

    let revoke_globally = target_user.role != "admin" && (!has_other_workspaces || is_instance_admin);

    let (sessions_revoked, new_version) = if revoke_globally {
        let revoked = tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE console_sessions SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
                vec![target_user_id.into()],
            ))
            .await?
            .rows_affected();

        let version = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE users SET session_version = session_version + 1, updated_at = now() \
                 WHERE id = $1 RETURNING session_version",
                vec![target_user_id.into()],
            ))
            .await?
            .ok_or(ApiError::Internal)?
            .try_get::<i64>("", "session_version")
            .map_err(|_| ApiError::Internal)?;

        (revoked, version)
    } else {
        (0, target_user.session_version)
    };

    // Revoke all active OAuth grants for (user_id, workspace_id).
    let revoked_grants = revoke_user_workspace_grants(
        tx,
        target_user_id,
        workspace_id,
        RevokeReason::MembershipRemoved,
        Actor::User(actor_id),
    )
    .await?;

    // Remove workspace-scoped SSO identity links and workspace membership atomically.
    let sso_identities_removed = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM sso_identities WHERE workspace_id = $1 AND user_id = $2",
            vec![workspace_id.into(), target_user_id.into()],
        ))
        .await?
        .rows_affected();

    let membership_removed = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
            vec![workspace_id.into(), target_user_id.into()],
        ))
        .await?
        .rows_affected()
        > 0;

    crate::routes::form::archive_departed_member_private_views(tx, workspace_id, target_user_id).await?;
    crate::site::remove_member_site_access(tx, workspace_id, target_user_id).await?;

    locks.commit().await?;

    if let Some(committed_epoch) = advanced_epoch {
        crate::flow::collab::permission_cache::invalidate_workspace_after_commit(&state, workspace_id);
        let _ =
            crate::flow::collab::revocation::revalidate_workspace_after_commit(&state, workspace_id, committed_epoch)
                .await;
    }

    Ok(ApiResponse::success(DeprovisionResponse {
        workspace_id,
        user_id: target_user_id,
        sessions_revoked,
        oauth_grants_revoked: revoked_grants.len(),
        sso_identities_removed,
        membership_removed,
        session_version: new_version,
        global_sessions_revoked: revoke_globally,
    }))
}

// ---------------------------------------------------------------------------
// Public SSO Discovery, Start & Callback Endpoints
// ---------------------------------------------------------------------------

/// `GET /api/v1/sso/workspaces/{ws_slug}/providers`
pub async fn discover_workspace_sso_providers(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(ws_slug): Path<String>,
) -> Result<Response, ApiError> {
    #[derive(FromQueryResult)]
    struct WsRow {
        id: Uuid,
        slug: String,
    }
    #[derive(FromQueryResult)]
    struct PublicProviderRow {
        id: Uuid,
        slug: String,
        display_name: String,
        protocol: String,
        enforce_sso: bool,
    }

    if let Some(refused) = enforce_sso_rate_limit(&state.db, &headers, &peer, "discover", 30).await? {
        return Ok(refused);
    }

    let ws = WsRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, slug FROM workspaces WHERE slug = $1",
        vec![ws_slug.trim().to_ascii_lowercase().into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))?;

    let rows = PublicProviderRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, slug, display_name, protocol, enforce_sso \
         FROM workspace_sso_providers \
         WHERE workspace_id = $1 AND enabled = true \
         ORDER BY created_at ASC",
        vec![ws.id.into()],
    ))
    .all(&state.db)
    .await?;

    let items: Vec<PublicSsoProvider> = rows
        .into_iter()
        .map(|r| PublicSsoProvider {
            id: r.id,
            slug: r.slug,
            display_name: r.display_name,
            protocol: r.protocol,
            enforce_sso: r.enforce_sso,
        })
        .collect();

    Ok(ApiResponse::success(json!({
        "workspace_id": ws.id,
        "workspace_slug": ws.slug,
        "items": items,
    }))
    .into_response())
}

/// `POST /api/v1/sso/{provider_id}/start`
pub async fn start_sso_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(provider_id): Path<Uuid>,
    req: Option<Json<StartSsoLoginRequest>>,
) -> Result<Response, ApiError> {
    if let Some(refused) = enforce_sso_rate_limit(&state.db, &headers, &peer, "start", 20).await? {
        return Ok(refused);
    }

    let req = req.map(|Json(r)| r).unwrap_or_default();
    let redirect_to = validate_redirect_to(req.redirect_to.as_deref())?;

    let provider = SsoProviderRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, protocol, slug, display_name, enabled, enforce_sso, \
                issuer_url, client_id, jwks_uri, authorization_endpoint, token_endpoint, \
                saml_idp_entity_id, saml_sso_url, saml_idp_cert_pem, allowed_domains, \
                attribute_map, created_at, updated_at \
         FROM workspace_sso_providers \
         WHERE id = $1 AND enabled = true",
        vec![provider_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("SSO provider not found or disabled"))?;

    let state_token = random_base64url(32)?;
    let nonce = random_base64url(32)?;
    let pkce_verifier = random_base64url(32)?;
    let pkce_verifier_hash = hash_pkce_verifier(&pkce_verifier);
    let pkce_challenge = general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(pkce_verifier.as_bytes()));

    let expires_at = Timestamp::from_unix_timestamp(Timestamp::now().unix_timestamp() + SSO_STATE_TTL_SECS, 0)
        .ok_or(ApiError::Internal)?;

    let (authorization_url, code_challenge_method, authn_request_id, callback_redirect_uri) = if provider.protocol
        == "oidc"
    {
        let derived_origin_callback = headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(|origin| format!("{}/auth/sso/callback", origin.trim_end_matches('/')));
        let raw_redirect_uri = req
            .redirect_uri
            .as_deref()
            .or(derived_origin_callback.as_deref())
            .ok_or_else(|| ApiError::BadRequest("OIDC login requires a valid HTTPS redirect_uri".to_string()))?;
        let validated_redirect_uri = validate_oidc_redirect_uri(raw_redirect_uri, state.cfg.allow_insecure_cookies)?;

        let base_url = provider
            .authorization_endpoint
            .as_deref()
            .filter(|s| !s.is_empty())
            .map_or_else(
                || format!("{}/authorize", provider.issuer_url.trim_end_matches('/')),
                ToOwned::to_owned,
            );
        let mut url = Url::parse(&base_url).map_err(|_| ApiError::Internal)?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("response_type", "code");
            if let Some(client_id) = provider.client_id.as_deref() {
                pairs.append_pair("client_id", client_id);
            }
            pairs.append_pair("redirect_uri", &validated_redirect_uri);
            pairs.append_pair("scope", "openid email profile");
            pairs.append_pair("state", &state_token);
            pairs.append_pair("nonce", &nonce);
            pairs.append_pair("code_challenge", &pkce_challenge);
            pairs.append_pair("code_challenge_method", "S256");
        }
        (url.to_string(), Some("S256"), None, Some(validated_redirect_uri))
    } else {
        let sso_url = provider
            .saml_sso_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(ApiError::Internal)?;
        let mut url = Url::parse(sso_url).map_err(|_| ApiError::Internal)?;
        let issue_instant = Timestamp::now().to_rfc3339();
        let req_id = format!("_sv_{}", Uuid::new_v4().simple());
        let escaped_issuer = xml_escape(&provider.issuer_url);
        let authn_request = format!(
            "<samlp:AuthnRequest xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
                 xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"{req_id}\" Version=\"2.0\" \
                 IssueInstant=\"{issue_instant}\"><saml:Issuer>{escaped_issuer}</saml:Issuer></samlp:AuthnRequest>"
        );
        let encoded_req = general_purpose::STANDARD.encode(authn_request.as_bytes());
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("SAMLRequest", &encoded_req);
            pairs.append_pair("RelayState", &state_token);
        }
        (url.to_string(), None, Some(req_id), None)
    };

    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sso_auth_states \
                 (state, workspace_id, provider_id, pkce_verifier, pkce_verifier_hash, nonce, \
                  authn_request_id, redirect_uri, redirect_to, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            vec![
                state_token.clone().into(),
                provider.workspace_id.into(),
                provider.id.into(),
                pkce_verifier.into(),
                pkce_verifier_hash.into(),
                nonce.into(),
                authn_request_id.into(),
                callback_redirect_uri.into(),
                redirect_to.into(),
                expires_at.into(),
            ],
        ))
        .await?;

    Ok(ApiResponse::success(StartSsoLoginResponse {
        state: state_token,
        authorization_url,
        protocol: provider.protocol,
        code_challenge_method,
        expires_at: expires_at.to_rfc3339(),
    })
    .into_response())
}

/// Resolves or links an `sso_identities` account and issues a real `console_sessions` + JWT pair.
///
/// Security invariants:
/// - Never auto-links a global instance admin (`users.role == 'admin'`) by email.
/// - Never auto-links any existing `users` row by email unless the email's domain is explicitly
///   verified for `(workspace_id, provider_id)` in `sso_verified_domains`, the user is already a
///   member of `workspace_id`, AND the user has zero memberships in any other workspace.
/// - Never auto-inserts an existing non-member user into `workspace_members`.
/// - Never allows JIT provisioning under a domain verified by another workspace.
async fn finalize_sso_login(
    state: &AppState,
    workspace_id: Uuid,
    provider_id: Uuid,
    identity: &VerifiedSsoIdentity,
    redirect_to: Option<String>,
) -> Result<Response, ApiError> {
    let tx = state.db.begin().await?;

    // Check global verified-domain ownership for the identity's email domain.
    let email_domain = extract_email_domain(&identity.email);
    let verified_owner = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT workspace_id, provider_id FROM sso_verified_domains WHERE domain = $1",
            vec![email_domain.into()],
        ))
        .await?;
    let domain_verified_for_this_provider = if let Some(row) = verified_owner {
        let owner_ws = row
            .try_get::<Uuid>("", "workspace_id")
            .map_err(|_| ApiError::Internal)?;
        let owner_provider = row.try_get::<Uuid>("", "provider_id").map_err(|_| ApiError::Internal)?;
        if owner_ws != workspace_id || owner_provider != provider_id {
            return Err(ApiError::Forbidden(
                "email domain is verified by another workspace SSO provider".to_string(),
            ));
        }
        true
    } else {
        false
    };

    // 1. Check existing SSO identity link for (provider_id, external_subject).
    let linked_user_id: Option<Uuid> = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT user_id FROM sso_identities WHERE provider_id = $1 AND external_subject = $2",
            vec![provider_id.into(), identity.external_subject.clone().into()],
        ))
        .await?
        .map(|row| row.try_get::<Uuid>("", "user_id"))
        .transpose()
        .map_err(|_| ApiError::Internal)?;

    let user_id = if let Some(uid) = linked_user_id {
        let user_row = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT is_active, role FROM users WHERE id = $1 AND entity_type = 'human'",
                vec![uid.into()],
            ))
            .await?
            .ok_or_else(|| ApiError::Unauthorized("user account not found".to_string()))?;
        let active = user_row.try_get::<bool>("", "is_active").unwrap_or(false);
        let global_role = user_row
            .try_get::<String>("", "role")
            .unwrap_or_else(|_| "user".to_string());
        if !active {
            return Err(ApiError::Unauthorized("user account is inactive".to_string()));
        }
        if global_role == "admin" && !domain_verified_for_this_provider {
            return Err(ApiError::Forbidden(
                "global instance administrator cannot sign in through an unverified workspace SSO provider".to_string(),
            ));
        }
        let is_member = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
                vec![workspace_id.into(), uid.into()],
            ))
            .await?
            .is_some();
        if !is_member {
            return Err(ApiError::Forbidden(
                "linked SSO user is no longer a member of this workspace".to_string(),
            ));
        }
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE sso_identities SET email = $3, last_login_at = now() \
             WHERE provider_id = $1 AND external_subject = $2",
            vec![
                provider_id.into(),
                identity.external_subject.clone().into(),
                identity.email.clone().into(),
            ],
        ))
        .await?;
        uid
    } else {
        // 2. Check whether a global human user already exists for LOWER(email).
        let existing = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id, is_active, role FROM users WHERE LOWER(email) = $1 AND entity_type = 'human'",
                vec![identity.email.clone().into()],
            ))
            .await?;

        let uid = if let Some(row) = existing {
            let existing_uid = row.try_get::<Uuid>("", "id").map_err(|_| ApiError::Internal)?;
            let is_active = row.try_get::<bool>("", "is_active").map_err(|_| ApiError::Internal)?;
            let global_role = row.try_get::<String>("", "role").map_err(|_| ApiError::Internal)?;

            if global_role == "admin" {
                return Err(ApiError::Forbidden(
                    "cannot auto-link a global instance administrator account via workspace SSO".to_string(),
                ));
            }
            if !domain_verified_for_this_provider {
                return Err(ApiError::Forbidden(
                    "SSO email auto-linking requires an instance-verified domain".to_string(),
                ));
            }
            if !is_active {
                return Err(ApiError::Unauthorized("user account is inactive".to_string()));
            }
            let already_member = tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT 1 FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
                    vec![workspace_id.into(), existing_uid.into()],
                ))
                .await?
                .is_some();
            if !already_member {
                return Err(ApiError::Forbidden(
                    "cannot auto-link an existing user who is not already a member of this workspace".to_string(),
                ));
            }
            let in_other_workspace = tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT 1 FROM workspace_members WHERE user_id = $1 AND workspace_id <> $2 LIMIT 1",
                    vec![existing_uid.into(), workspace_id.into()],
                ))
                .await?
                .is_some();
            if in_other_workspace {
                return Err(ApiError::Forbidden(
                    "cannot auto-link a multi-workspace account by email without explicit linking".to_string(),
                ));
            }
            existing_uid
        } else {
            // JIT-provision a brand-new user account scoped to this workspace.
            let new_uid = Uuid::new_v4();
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO users (id, email, password_hash, name, role, is_active, created_at, updated_at) \
                 VALUES ($1, $2, '', $3, 'user', true, now(), now())",
                vec![
                    new_uid.into(),
                    identity.email.clone().into(),
                    identity.display_name.clone().into(),
                ],
            ))
            .await?;
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO workspace_members (workspace_id, user_id, role, created_at) \
                 VALUES ($1, $2, 'member', now()) \
                 ON CONFLICT (workspace_id, user_id) DO NOTHING",
                vec![workspace_id.into(), new_uid.into()],
            ))
            .await?;
            new_uid
        };

        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sso_identities (workspace_id, provider_id, user_id, external_subject, email, last_login_at) \
             VALUES ($1, $2, $3, $4, $5, now()) \
             ON CONFLICT (provider_id, external_subject) DO UPDATE SET \
                 user_id = EXCLUDED.user_id, email = EXCLUDED.email, last_login_at = now()",
            vec![
                workspace_id.into(),
                provider_id.into(),
                uid.into(),
                identity.external_subject.clone().into(),
                identity.email.clone().into(),
            ],
        ))
        .await?;
        uid
    };

    tx.commit().await?;

    let (auth, cookies) = issue_sso_console_session(state, user_id).await?;
    let mut resp = ApiResponse::success(json!({
        "user": auth.user,
        "tokens": auth.tokens,
        "redirect_to": redirect_to,
    }))
    .into_response();
    resp.headers_mut().append(header::SET_COOKIE, cookies.0);
    resp.headers_mut().append(header::SET_COOKIE, cookies.1);
    Ok(resp)
}

/// `POST /api/v1/sso/{provider_id}/callback`
pub async fn sso_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(provider_id): Path<Uuid>,
    Json(req): Json<SsoCallbackRequest>,
) -> Result<Response, ApiError> {
    if let Some(refused) = enforce_sso_rate_limit(&state.db, &headers, &peer, "callback", 30).await? {
        return Ok(refused);
    }

    if req.state.trim().is_empty() {
        return Err(ApiError::Unauthorized("missing SSO state".to_string()));
    }

    // Atomically consume the single-use auth state BEFORE any external network I/O or verification,
    // guaranteeing that replayed state tokens are always rejected and no DB lock is held over HTTP.
    let tx = state.db.begin().await?;
    let auth_state = locks::consume_sso_auth_state(&tx, req.state.trim(), provider_id)
        .await?
        .ok_or_else(|| ApiError::Unauthorized("invalid, expired, or already-used SSO state".to_string()))?;
    tx.commit().await?;

    let provider = SsoProviderRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, protocol, slug, display_name, enabled, enforce_sso, \
                issuer_url, client_id, jwks_uri, authorization_endpoint, token_endpoint, \
                saml_idp_entity_id, saml_sso_url, saml_idp_cert_pem, allowed_domains, \
                attribute_map, created_at, updated_at \
         FROM workspace_sso_providers \
         WHERE id = $1 AND workspace_id = $2 AND enabled = true",
        vec![provider_id.into(), auth_state.workspace_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::Unauthorized("SSO provider is disabled or missing".to_string()))?;

    let identity = if provider.protocol == "oidc" {
        // Server-side PKCE integrity verification & authorization-code exchange at provider.token_endpoint.
        verify_pkce_verifier(&auth_state.pkce_verifier, &auth_state.pkce_verifier_hash)?;
        let code = req
            .code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::Unauthorized("missing OIDC authorization code".to_string()))?;
        let client_id = provider
            .client_id
            .as_deref()
            .ok_or_else(|| ApiError::Unauthorized("OIDC provider missing client_id".to_string()))?;
        let jwks_uri = provider
            .jwks_uri
            .as_deref()
            .ok_or_else(|| ApiError::Unauthorized("OIDC provider missing jwks_uri".to_string()))?;
        let token_endpoint = provider
            .token_endpoint
            .as_deref()
            .filter(|s| !s.is_empty())
            .map_or_else(
                || format!("{}/token", provider.issuer_url.trim_end_matches('/')),
                ToOwned::to_owned,
            );

        let id_token = exchange_oidc_authorization_code(
            &token_endpoint,
            client_id,
            code,
            &auth_state.pkce_verifier,
            auth_state.redirect_uri.as_deref(),
        )
        .await?;

        let jwks = fetch_jwks(jwks_uri, false).await?;
        if let Ok(id) = verify_oidc_id_token_with_jwks(
            &id_token,
            &jwks,
            &provider.issuer_url,
            client_id,
            &auth_state.nonce,
            &provider.allowed_domains,
        ) {
            id
        } else {
            // Retry once with refreshed JWKS in case the IdP rotated keys.
            let refreshed = fetch_jwks(jwks_uri, true).await?;
            verify_oidc_id_token_with_jwks(
                &id_token,
                &refreshed,
                &provider.issuer_url,
                client_id,
                &auth_state.nonce,
                &provider.allowed_domains,
            )?
        }
    } else {
        let saml_response = req
            .saml_response
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::Unauthorized("missing saml_response".to_string()))?;
        let cert_pem = provider
            .saml_idp_cert_pem
            .as_deref()
            .ok_or_else(|| ApiError::Unauthorized("SAML provider missing IdP certificate".to_string()))?;
        let expected_issuer = provider.saml_idp_entity_id.as_deref().unwrap_or(&provider.issuer_url);

        let verified = verify_saml_response(
            saml_response,
            cert_pem,
            expected_issuer,
            provider.client_id.as_deref(),
            auth_state.authn_request_id.as_deref(),
            &provider.allowed_domains,
            &provider.attribute_map,
            Timestamp::now().unix_timestamp(),
        )?;

        // Persist consumed (provider_id, assertion_id) atomically to prevent assertion replay
        // even when a caller fetches a fresh /start state!
        let assertion_id = verified
            .assertion_id
            .as_deref()
            .ok_or_else(|| ApiError::Unauthorized("SAML assertion missing ID".to_string()))?;
        let default_expiry =
            Timestamp::from_unix_timestamp(Timestamp::now().unix_timestamp() + 3600, 0).ok_or(ApiError::Internal)?;
        let assertion_expiry = verified.assertion_expires_at.unwrap_or(default_expiry);
        let inserted = state
            .db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "INSERT INTO sso_consumed_assertions (provider_id, assertion_id, expires_at) \
                 VALUES ($1, $2, $3) \
                 ON CONFLICT (provider_id, assertion_id) DO NOTHING \
                 RETURNING assertion_id",
                vec![
                    provider.id.into(),
                    assertion_id.to_string().into(),
                    assertion_expiry.into(),
                ],
            ))
            .await?;
        if inserted.is_none() {
            return Err(ApiError::Unauthorized(
                "SAML assertion has already been consumed".to_string(),
            ));
        }

        verified
    };

    finalize_sso_login(
        &state,
        auth_state.workspace_id,
        provider.id,
        &identity,
        auth_state.redirect_to,
    )
    .await
}

/// Deletes expired `sso_auth_states`, expired `sso_consumed_assertions`, and TTL-expired
/// `gdpr_requests.export_payload` bundles (called periodically by `worker`).
pub async fn prune_expired_sso_states(db: &impl ConnectionTrait) -> Result<u64, sea_orm::DbErr> {
    let states = db
        .execute(Statement::from_string(
            DbBackend::Postgres,
            "DELETE FROM sso_auth_states WHERE expires_at < now() - interval '1 hour'",
        ))
        .await?
        .rows_affected();
    let assertions = db
        .execute(Statement::from_string(
            DbBackend::Postgres,
            "DELETE FROM sso_consumed_assertions WHERE expires_at < now() - interval '1 hour'",
        ))
        .await?
        .rows_affected();
    let gdpr_exports = crate::enterprise::gdpr::prune_expired_gdpr_exports(db).await?;
    Ok(states.saturating_add(assertions).saturating_add(gdpr_exports))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use jsonwebtoken::{EncodingKey, Header, encode};
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() < 128 {
            out.push(u8::try_from(content.len()).unwrap());
        } else if content.len() < 256 {
            out.push(0x81);
            out.push(u8::try_from(content.len()).unwrap());
        } else {
            out.push(0x82);
            out.push(u8::try_from(content.len() >> 8).unwrap());
            out.push(u8::try_from(content.len() & 0xff).unwrap());
        }
        out.extend_from_slice(content);
        out
    }

    /// Builds a syntactically valid DER X.509 v3 certificate wrapping a P-256 public key for tests.
    fn build_test_ec_p256_cert_pem(pub_key_uncompressed: &[u8]) -> String {
        let version = der_tlv(0xa0, &der_tlv(0x02, &[0x02]));
        let serial = der_tlv(0x02, &[0x01]);
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]));
        let empty_name = der_tlv(0x30, &[]);
        let validity = der_tlv(0x30, &[]);
        let mut spki_alg_inner = der_tlv(0x06, OID_EC_PUBLIC_KEY);
        spki_alg_inner.extend_from_slice(&der_tlv(0x06, OID_PRIME256V1));
        let spki_alg = der_tlv(0x30, &spki_alg_inner);
        let mut bit_content = vec![0x00];
        bit_content.extend_from_slice(pub_key_uncompressed);
        let spki_bits = der_tlv(0x03, &bit_content);
        let mut spki_inner = spki_alg;
        spki_inner.extend_from_slice(&spki_bits);
        let spki = der_tlv(0x30, &spki_inner);

        let mut tbs_inner = Vec::new();
        tbs_inner.extend_from_slice(&version);
        tbs_inner.extend_from_slice(&serial);
        tbs_inner.extend_from_slice(&sig_alg);
        tbs_inner.extend_from_slice(&empty_name);
        tbs_inner.extend_from_slice(&validity);
        tbs_inner.extend_from_slice(&empty_name);
        tbs_inner.extend_from_slice(&spki);
        let tbs = der_tlv(0x30, &tbs_inner);

        let mut cert_inner = tbs;
        cert_inner.extend_from_slice(&sig_alg);
        cert_inner.extend_from_slice(&der_tlv(0x03, &[0x00, 0x00]));
        let cert_der = der_tlv(0x30, &cert_inner);
        let b64 = general_purpose::STANDARD.encode(cert_der);
        format!("-----BEGIN CERTIFICATE-----\n{b64}\n-----END CERTIFICATE-----")
    }

    #[allow(clippy::too_many_arguments)]
    fn build_signed_saml_assertion(
        key_pair: &EcdsaKeyPair,
        rng: &SystemRandom,
        assertion_id: &str,
        issuer: &str,
        name_id: &str,
        email: &str,
        display_name: &str,
        in_response_to: Option<&str>,
        not_before: &str,
        not_on_or_after: Option<&str>,
        audience: Option<&str>,
    ) -> String {
        let scd = in_response_to.map_or_else(String::new, |irt| {
            format!(
                "<saml:SubjectConfirmation Method=\"urn:oasis:names:tc:SAML:2.0:cm:bearer\">\
                 <saml:SubjectConfirmationData InResponseTo=\"{irt}\"></saml:SubjectConfirmationData>\
                 </saml:SubjectConfirmation>"
            )
        });
        let noa_attr = not_on_or_after.map_or_else(String::new, |noa| format!(" NotOnOrAfter=\"{noa}\""));
        let aud_block = audience.map_or_else(String::new, |aud| {
            format!("<saml:AudienceRestriction><saml:Audience>{aud}</saml:Audience></saml:AudienceRestriction>")
        });
        let unsigned_assertion = format!(
            "<saml:Assertion xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"{assertion_id}\">\
             <saml:Issuer>{issuer}</saml:Issuer>\
             <saml:Subject><saml:NameID>{name_id}</saml:NameID>{scd}</saml:Subject>\
             <saml:Conditions NotBefore=\"{not_before}\"{noa_attr}>{aud_block}</saml:Conditions>\
             <saml:AttributeStatement>\
             <saml:Attribute Name=\"email\"><saml:AttributeValue>{email}</saml:AttributeValue></saml:Attribute>\
             <saml:Attribute Name=\"displayName\"><saml:AttributeValue>{display_name}</saml:AttributeValue></saml:Attribute>\
             </saml:AttributeStatement></saml:Assertion>"
        );
        let canon_assertion = canonicalize_xml_exclusive(&unsigned_assertion).unwrap();
        let digest_b64 = general_purpose::STANDARD.encode(Sha256::digest(canon_assertion.as_bytes()));
        let signed_info_raw = format!(
            "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">\
             <ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"/>\
             <ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256\"/>\
             <ds:Reference URI=\"#{assertion_id}\">\
             <ds:Transforms>\
             <ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/>\
             <ds:Transform Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"/>\
             </ds:Transforms>\
             <ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/>\
             <ds:DigestValue>{digest_b64}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
        );
        let canon_signed_info = canonicalize_xml_exclusive(&signed_info_raw).unwrap();
        let sig = key_pair.sign(rng, canon_signed_info.as_bytes()).unwrap();
        let sig_b64 = general_purpose::STANDARD.encode(sig.as_ref());
        let signature_block = format!(
            "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{signed_info_raw}\
             <ds:SignatureValue>{sig_b64}</ds:SignatureValue></ds:Signature>"
        );
        unsigned_assertion.replacen("</saml:Assertion>", &format!("{signature_block}</saml:Assertion>"), 1)
    }

    fn wrap_saml_response(signed_assertion: &str, in_response_to: Option<&str>, extra: &str) -> String {
        let irt = in_response_to.map_or_else(String::new, |v| format!(" InResponseTo=\"{v}\""));
        format!(
            "<samlp:Response xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
             xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" \
             xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" ID=\"_resp1\"{irt}>\
             <samlp:Status><samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"/></samlp:Status>\
             {extra}{signed_assertion}</samlp:Response>"
        )
    }

    #[test]
    fn https_url_validation_rejects_non_https_and_ssrf_targets() {
        assert!(validate_sso_https_url("https://idp.example.com/oauth2", "issuer_url").is_ok());
        assert!(validate_sso_https_url("https://fdic.gov/sso", "issuer_url").is_ok());
        assert!(validate_sso_https_url("http://idp.example.com/oauth2", "issuer_url").is_err());
        assert!(validate_sso_https_url("javascript:alert(1)", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://localhost/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://localhost./oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://127.0.0.1/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://169.254.169.254/latest", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://10.0.0.1/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://[::1]/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://[::ffff:127.0.0.1]/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://idp.internal/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://user:pass@idp.example.com/oidc", "issuer_url").is_err());
    }

    #[test]
    fn redirect_to_rejects_control_chars_tabs_and_open_redirects() {
        assert_eq!(
            validate_redirect_to(Some("/workspace/acme?tab=sso")).unwrap(),
            Some("/workspace/acme?tab=sso".to_string())
        );
        assert_eq!(validate_redirect_to(None).unwrap(), None);
        assert!(validate_redirect_to(Some("/\t/evil.example")).is_err());
        assert!(validate_redirect_to(Some("/\x00/evil.example")).is_err());
        assert!(validate_redirect_to(Some("/\r\nLocation: https://evil.example")).is_err());
        assert!(validate_redirect_to(Some("//evil.example")).is_err());
        assert!(validate_redirect_to(Some("/\\evil.example")).is_err());
        assert!(validate_redirect_to(Some("/foo\\bar")).is_err());
        assert!(validate_redirect_to(Some("https://evil.example")).is_err());
    }

    #[test]
    fn xml_escape_sanitizes_all_xml_metacharacters() {
        assert_eq!(
            xml_escape("https://idp.example.com/?a=1&b=<tag>\"'"),
            "https://idp.example.com/?a=1&amp;b=&lt;tag&gt;&quot;&apos;"
        );
    }

    #[test]
    fn pkce_verifier_constant_time_check() {
        let verifier = "test-pkce-verifier-0123456789abcdef";
        let hash = hash_pkce_verifier(verifier);
        assert!(verify_pkce_verifier(verifier, &hash).is_ok());
        assert!(verify_pkce_verifier("wrong-verifier", &hash).is_err());
    }

    #[test]
    fn oidc_es256_jwks_verification_enforces_email_verified_nbf_jwk_use_alg_and_domains() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let pub_bytes = key_pair.public_key().as_ref();
        assert_eq!(pub_bytes.len(), 65);
        let x = general_purpose::URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]);
        let y = general_purpose::URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]);

        let jwks: JwkSet = serde_json::from_value(json!({
            "keys": [{
                "kty": "EC",
                "crv": "P-256",
                "kid": "k1",
                "alg": "ES256",
                "use": "sig",
                "x": x,
                "y": y
            }]
        }))
        .unwrap();

        let now = Timestamp::now().unix_timestamp();
        let claims = json!({
            "iss": "https://idp.example.com",
            "sub": "okta|user-42",
            "aud": "sv-client-1",
            "exp": now + 600,
            "nbf": now - 10,
            "nonce": "nonce-abc",
            "email": "alice@corp.example.com",
            "email_verified": true,
            "name": "Alice Enterprise"
        });
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("k1".to_string());
        let encoding_key = EncodingKey::from_ec_der(pkcs8.as_ref());
        let token = encode(&header, &claims, &encoding_key).unwrap();

        let verified = verify_oidc_id_token_with_jwks(
            &token,
            &jwks,
            "https://idp.example.com",
            "sv-client-1",
            "nonce-abc",
            &["corp.example.com".to_string()],
        )
        .unwrap();
        assert_eq!(verified.external_subject, "okta|user-42");
        assert_eq!(verified.email, "alice@corp.example.com");
        assert_eq!(verified.display_name, "Alice Enterprise");

        // Empty allowed_domains MUST fail closed
        assert!(
            verify_oidc_id_token_with_jwks(
                &token,
                &jwks,
                "https://idp.example.com",
                "sv-client-1",
                "nonce-abc",
                &[],
            )
            .is_err()
        );

        // Missing email_verified MUST fail closed
        let unverified_claims = json!({
            "iss": "https://idp.example.com",
            "sub": "okta|user-42",
            "aud": "sv-client-1",
            "exp": now + 600,
            "nonce": "nonce-abc",
            "email": "alice@corp.example.com",
            "name": "Alice Enterprise"
        });
        let unverified_tok = encode(&header, &unverified_claims, &encoding_key).unwrap();
        assert!(
            verify_oidc_id_token_with_jwks(
                &unverified_tok,
                &jwks,
                "https://idp.example.com",
                "sv-client-1",
                "nonce-abc",
                &["corp.example.com".to_string()],
            )
            .is_err()
        );

        // Future nbf MUST be rejected
        let future_nbf_claims = json!({
            "iss": "https://idp.example.com",
            "sub": "okta|user-42",
            "aud": "sv-client-1",
            "exp": now + 3600,
            "nbf": now + 600,
            "nonce": "nonce-abc",
            "email": "alice@corp.example.com",
            "email_verified": true
        });
        let future_nbf_tok = encode(&header, &future_nbf_claims, &encoding_key).unwrap();
        assert!(
            verify_oidc_id_token_with_jwks(
                &future_nbf_tok,
                &jwks,
                "https://idp.example.com",
                "sv-client-1",
                "nonce-abc",
                &["corp.example.com".to_string()],
            )
            .is_err()
        );

        // JWK with use="enc" MUST be rejected
        let enc_jwks: JwkSet = serde_json::from_value(json!({
            "keys": [{
                "kty": "EC",
                "crv": "P-256",
                "kid": "k1",
                "alg": "ES256",
                "use": "enc",
                "x": x,
                "y": y
            }]
        }))
        .unwrap();
        assert!(
            verify_oidc_id_token_with_jwks(
                &token,
                &enc_jwks,
                "https://idp.example.com",
                "sv-client-1",
                "nonce-abc",
                &["corp.example.com".to_string()],
            )
            .is_err()
        );

        // JWK with mismatched alg MUST be rejected
        let wrong_alg_jwks: JwkSet = serde_json::from_value(json!({
            "keys": [{
                "kty": "EC",
                "crv": "P-256",
                "kid": "k1",
                "alg": "ES384",
                "use": "sig",
                "x": x,
                "y": y
            }]
        }))
        .unwrap();
        assert!(
            verify_oidc_id_token_with_jwks(
                &token,
                &wrong_alg_jwks,
                "https://idp.example.com",
                "sv-client-1",
                "nonce-abc",
                &["corp.example.com".to_string()],
            )
            .is_err()
        );

        // Wrong nonce fails
        assert!(
            verify_oidc_id_token_with_jwks(
                &token,
                &jwks,
                "https://idp.example.com",
                "sv-client-1",
                "wrong-nonce",
                &["corp.example.com".to_string()],
            )
            .is_err()
        );

        // Disallowed domain fails
        assert!(
            verify_oidc_id_token_with_jwks(
                &token,
                &jwks,
                "https://idp.example.com",
                "sv-client-1",
                "nonce-abc",
                &["other.example.com".to_string()],
            )
            .is_err()
        );

        // Symmetric HS256 downgrade rejected
        let hs_token = encode(
            &Header::new(Algorithm::HS256),
            &claims,
            &EncodingKey::from_secret(b"secret"),
        )
        .unwrap();
        assert!(
            verify_oidc_id_token_with_jwks(
                &hs_token,
                &jwks,
                "https://idp.example.com",
                "sv-client-1",
                "nonce-abc",
                &["corp.example.com".to_string()],
            )
            .is_err()
        );
    }

    #[test]
    fn saml_x509_spki_verification_blocks_xsw_fail_open_and_in_response_to_attacks() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let cert_pem = build_test_ec_p256_cert_pem(key_pair.public_key().as_ref());

        let now = Timestamp::now().unix_timestamp();
        let not_before = Timestamp::from_unix_timestamp(now - 30, 0).unwrap().to_rfc3339();
        let not_on_or_after = Timestamp::from_unix_timestamp(now + 300, 0).unwrap().to_rfc3339();

        let signed_assertion = build_signed_saml_assertion(
            &key_pair,
            &rng,
            "_assert1",
            "https://idp.example.com/saml",
            "saml-user-7",
            "bob@corp.example.com",
            "Bob SAML",
            Some("_sv_req123"),
            &not_before,
            Some(&not_on_or_after),
            Some("sv-sp"),
        );
        let saml_xml = wrap_saml_response(&signed_assertion, Some("_sv_req123"), "");
        let encoded = general_purpose::STANDARD.encode(saml_xml.as_bytes());

        let verified = verify_saml_response(
            &encoded,
            &cert_pem,
            "https://idp.example.com/saml",
            Some("sv-sp"),
            Some("_sv_req123"),
            &["corp.example.com".to_string()],
            &json!({}),
            now,
        )
        .unwrap();
        assert_eq!(verified.external_subject, "saml-user-7");
        assert_eq!(verified.email, "bob@corp.example.com");
        assert_eq!(verified.display_name, "Bob SAML");
        assert_eq!(verified.assertion_id.as_deref(), Some("_assert1"));

        // XSW attack: inject unsigned Extensions with leading spoofed email Attribute and trailing NameID/Conditions
        let xsw_extra = "<samlp:Extensions>\
            <saml:Attribute Name=\"email\"><saml:AttributeValue>admin@corp.example.com</saml:AttributeValue></saml:Attribute>\
            <saml:NameID>admin-takeover</saml:NameID>\
            <saml:Conditions NotOnOrAfter=\"2099-01-01T00:00:00Z\"/>\
            </samlp:Extensions>";
        let xsw_xml = wrap_saml_response(&signed_assertion, Some("_sv_req123"), xsw_extra);
        let xsw_verified = verify_saml_response(
            &xsw_xml,
            &cert_pem,
            "https://idp.example.com/saml",
            Some("sv-sp"),
            Some("_sv_req123"),
            &["corp.example.com".to_string()],
            &json!({}),
            now,
        )
        .unwrap();
        // Claims MUST come strictly from the verified signed Assertion, ignoring unsigned Extensions!
        assert_eq!(xsw_verified.email, "bob@corp.example.com");
        assert_eq!(xsw_verified.external_subject, "saml-user-7");

        // XSW attack #2: second unsigned Assertion inside Extensions MUST be rejected!
        let xsw_double_assertion = wrap_saml_response(
            &signed_assertion,
            Some("_sv_req123"),
            "<samlp:Extensions><saml:Assertion ID=\"_evil\"><saml:Subject><saml:NameID>evil</saml:NameID></saml:Subject></saml:Assertion></samlp:Extensions>",
        );
        assert!(
            verify_saml_response(
                &xsw_double_assertion,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                Some("_sv_req123"),
                &["corp.example.com".to_string()],
                &json!({}),
                now,
            )
            .is_err()
        );

        // XSW attack #3: duplicate ID attribute anywhere in document MUST be rejected!
        let dup_id_xml = wrap_saml_response(
            &signed_assertion,
            Some("_sv_req123"),
            "<samlp:Extensions ID=\"_assert1\"></samlp:Extensions>",
        );
        assert!(
            verify_saml_response(
                &dup_id_xml,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                Some("_sv_req123"),
                &["corp.example.com".to_string()],
                &json!({}),
                now,
            )
            .is_err()
        );

        // Missing NotOnOrAfter MUST fail closed
        let no_expiry_assertion = build_signed_saml_assertion(
            &key_pair,
            &rng,
            "_assert_noa",
            "https://idp.example.com/saml",
            "saml-user-7",
            "bob@corp.example.com",
            "Bob",
            Some("_sv_req123"),
            &not_before,
            None,
            Some("sv-sp"),
        );
        let no_expiry_xml = wrap_saml_response(&no_expiry_assertion, Some("_sv_req123"), "");
        assert!(
            verify_saml_response(
                &no_expiry_xml,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                Some("_sv_req123"),
                &["corp.example.com".to_string()],
                &json!({}),
                now,
            )
            .is_err()
        );

        // Missing Audience when expected_audience is configured MUST fail closed
        let no_aud_assertion = build_signed_saml_assertion(
            &key_pair,
            &rng,
            "_assert_noaud",
            "https://idp.example.com/saml",
            "saml-user-7",
            "bob@corp.example.com",
            "Bob",
            Some("_sv_req123"),
            &not_before,
            Some(&not_on_or_after),
            None,
        );
        let no_aud_xml = wrap_saml_response(&no_aud_assertion, Some("_sv_req123"), "");
        assert!(
            verify_saml_response(
                &no_aud_xml,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                Some("_sv_req123"),
                &["corp.example.com".to_string()],
                &json!({}),
                now,
            )
            .is_err()
        );

        // Mismatched InResponseTo MUST fail closed
        assert!(
            verify_saml_response(
                &encoded,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                Some("_sv_other_request"),
                &["corp.example.com".to_string()],
                &json!({}),
                now,
            )
            .is_err()
        );

        // Tampered email rejected
        let tampered = saml_xml.replace("bob@corp.example.com", "evil@corp.example.com");
        assert!(
            verify_saml_response(
                &tampered,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                Some("_sv_req123"),
                &["corp.example.com".to_string()],
                &json!({}),
                now,
            )
            .is_err()
        );

        // Expired assertion rejected
        assert!(
            verify_saml_response(
                &encoded,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                Some("_sv_req123"),
                &["corp.example.com".to_string()],
                &json!({}),
                now + 600,
            )
            .is_err()
        );
    }
}
