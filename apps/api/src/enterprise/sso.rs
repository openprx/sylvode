//! Enterprise SSO (OIDC PKCE/JWKS + SAML 2.0 XML-DSig X.509 SPKI verification) and instant
//! deprovision / `console_sessions` revocation.

use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, UnparsedPublicKey};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha384, Sha512};
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;
use xml::reader::{EventReader, XmlEvent};

use crate::{
    error::ApiError,
    locks::{self, WriterScope, WsMode},
    middleware::bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
    oauth::grants::{Actor, RevokeReason, revoke_user_workspace_grants},
    outbound::{PolicyResolver, SystemLookup, is_blocked_ip},
    response::ApiResponse,
    routes::auth::issue_sso_console_session,
};

/// Maximum JWKS HTTP response payload size (512 KiB).
const MAX_JWKS_BYTES: usize = 512 * 1024;
/// Maximum SAML response size (256 KiB).
const MAX_SAML_BYTES: usize = 256 * 1024;
/// Clock skew tolerance for SAML `NotBefore` / `NotOnOrAfter` checks (seconds).
const SAML_CLOCK_SKEW_SECS: i64 = 60;
/// Single-use SSO auth state lifetime (10 minutes).
const SSO_STATE_TTL_SECS: i64 = 600;

// ---------------------------------------------------------------------------
// Validation Helpers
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

/// Validates a relative post-login `redirect_to` path (prevents open redirects).
fn validate_redirect_to(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.len() > 512
        || !raw.starts_with('/')
        || raw.starts_with("//")
        || raw.starts_with("/\\")
        || raw.contains('\r')
        || raw.contains('\n')
    {
        return Err(ApiError::BadRequest(
            "redirect_to must be a relative path starting with `/`".to_string(),
        ));
    }
    Ok(Some(raw.to_string()))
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

fn check_email_allowed_domain(email: &str, allowed_domains: &[String]) -> Result<(), ApiError> {
    if allowed_domains.is_empty() {
        return Ok(());
    }
    let domain = email
        .rsplit_once('@')
        .map(|(_, d)| d.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if allowed_domains.iter().any(|allowed| allowed == &domain) {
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

// ---------------------------------------------------------------------------
// OIDC ID Token Verification (PKCE + JWKS)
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

/// Verified identity extracted from an OIDC ID token or a SAML 2.0 assertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSsoIdentity {
    pub external_subject: String,
    pub email: String,
    pub display_name: String,
}

const fn is_allowed_oidc_alg(alg: Algorithm) -> bool {
    matches!(
        alg,
        Algorithm::RS256 | Algorithm::RS384 | Algorithm::RS512 | Algorithm::ES256 | Algorithm::ES384 | Algorithm::EdDSA
    )
}

/// Verifies an OIDC ID token JWT against a JWKS document, enforcing asymmetric-only signatures,
/// exact `iss`, `aud == client_id`, `nonce`, `exp`, and `allowed_domains`.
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

    let decoding_key =
        DecodingKey::from_jwk(jwk).map_err(|_| ApiError::Unauthorized("invalid JWKS public key".to_string()))?;

    let mut validation = Validation::new(header.alg);
    validation.validate_exp = true;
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

    if claims.email_verified == Some(false) {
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
    })
}

async fn fetch_jwks(jwks_uri: &str) -> Result<JwkSet, ApiError> {
    let validated = validate_sso_https_url(jwks_uri, "jwks_uri")?;
    let resolver = Arc::new(PolicyResolver::strict_with(Arc::new(SystemLookup), is_blocked_ip));
    let client = reqwest::Client::builder()
        .dns_resolver(resolver)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| ApiError::Internal)?;

    let response = client
        .get(&validated)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| ApiError::Unauthorized("failed to fetch provider JWKS".to_string()))?;
    if !response.status().is_success() {
        return Err(ApiError::Unauthorized(
            "provider JWKS endpoint returned non-success status".to_string(),
        ));
    }
    let body = response
        .bytes()
        .await
        .map_err(|_| ApiError::Unauthorized("failed to read provider JWKS body".to_string()))?;
    if body.len() > MAX_JWKS_BYTES {
        return Err(ApiError::Unauthorized("provider JWKS exceeds size limit".to_string()));
    }
    serde_json::from_slice::<JwkSet>(&body)
        .map_err(|_| ApiError::Unauthorized("provider JWKS document is invalid".to_string()))
}

// ---------------------------------------------------------------------------
// SAML 2.0 X.509 SPKI & XML-DSig Cryptographic Verification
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

/// Extracts the exact raw XML slice of an element matching local name `target_local` (with or
/// without namespace prefix, e.g. `<ds:SignedInfo...>` or `<SignedInfo...>`).
fn extract_raw_xml_element<'a>(xml: &'a str, target_local: &str) -> Option<&'a str> {
    let bytes = xml.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = xml.get(pos..)?.find('<') {
        let start = pos + rel;
        let after_lt = xml.get(start + 1..)?;
        if after_lt.starts_with('/') || after_lt.starts_with('?') || after_lt.starts_with('!') {
            pos = start + 1;
            continue;
        }
        let name_end = after_lt
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .unwrap_or(after_lt.len());
        let full_name = after_lt.get(..name_end)?;
        let local = full_name.rsplit_once(':').map_or(full_name, |(_, l)| l);
        if local == target_local {
            let close_tag = format!("</{full_name}>");
            if let Some(close_rel) = xml.get(start..)?.find(&close_tag) {
                let end = start + close_rel + close_tag.len();
                if end <= bytes.len() {
                    return xml.get(start..end);
                }
            }
        }
        pos = start + 1;
    }
    None
}

/// Removes the `<Signature>...</Signature>` (or `<ds:Signature>...</ds:Signature>`) block from a
/// signed XML element for enveloped-signature digest verification.
fn strip_signature_element(xml: &str) -> Option<String> {
    let sig_slice = extract_raw_xml_element(xml, "Signature")?;
    let start = xml.find(sig_slice)?;
    let end = start + sig_slice.len();
    let mut out = String::with_capacity(xml.len().saturating_sub(sig_slice.len()));
    out.push_str(xml.get(..start)?);
    out.push_str(xml.get(end..)?);
    Some(out)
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
/// X.509 certificate, Issuer, optional Audience, Conditions timestamps, and `allowed_domains`.
pub fn verify_saml_response(
    raw_saml_response: &str,
    cert_pem: &str,
    expected_issuer: &str,
    expected_audience: Option<&str>,
    allowed_domains: &[String],
    attribute_map: &Value,
    now_epoch_secs: i64,
) -> Result<VerifiedSsoIdentity, ApiError> {
    let trimmed = raw_saml_response.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SAML_BYTES * 2 {
        return Err(ApiError::Unauthorized("empty or oversized SAML response".to_string()));
    }

    let xml_string = if trimmed.starts_with('<') {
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

    let signed_info_xml = extract_raw_xml_element(&xml_string, "SignedInfo")
        .ok_or_else(|| ApiError::Unauthorized("unsigned SAML assertion rejected (missing SignedInfo)".to_string()))?;

    // Parse XML events safely to extract claims and XML-DSig metadata.
    let parser = EventReader::from_str(&xml_string);
    let mut stack: Vec<String> = Vec::new();
    let mut issuer: Option<String> = None;
    let mut name_id: Option<String> = None;
    let mut not_before: Option<String> = None;
    let mut not_on_or_after: Option<String> = None;
    let mut audiences: Vec<String> = Vec::new();
    let mut sig_alg: Option<String> = None;
    let mut digest_alg: Option<String> = None;
    let mut reference_uri: Option<String> = None;
    let mut digest_value: Option<String> = None;
    let mut signature_value: Option<String> = None;
    let mut response_id: Option<String> = None;
    let mut assertion_id: Option<String> = None;
    let mut current_attr_name: Option<String> = None;
    let mut attributes: HashMap<String, String> = HashMap::new();
    let mut status_code: Option<String> = None;

    for event in parser {
        let event = event.map_err(|_| ApiError::Unauthorized("malformed SAML XML".to_string()))?;
        match event {
            XmlEvent::StartElement {
                name,
                attributes: attrs,
                ..
            } => {
                let local = name.local_name;
                match local.as_str() {
                    "Response" => {
                        if let Some(id) = attrs.iter().find(|a| a.name.local_name == "ID") {
                            response_id = Some(id.value.clone());
                        }
                    }
                    "Assertion" => {
                        if let Some(id) = attrs.iter().find(|a| a.name.local_name == "ID") {
                            assertion_id = Some(id.value.clone());
                        }
                    }
                    "StatusCode" => {
                        if let Some(val) = attrs.iter().find(|a| a.name.local_name == "Value") {
                            status_code = Some(val.value.clone());
                        }
                    }
                    "Conditions" => {
                        for attr in &attrs {
                            if attr.name.local_name == "NotBefore" {
                                not_before = Some(attr.value.clone());
                            } else if attr.name.local_name == "NotOnOrAfter" {
                                not_on_or_after = Some(attr.value.clone());
                            }
                        }
                    }
                    "SignatureMethod" => {
                        if let Some(alg) = attrs.iter().find(|a| a.name.local_name == "Algorithm") {
                            sig_alg = Some(alg.value.clone());
                        }
                    }
                    "DigestMethod" => {
                        if let Some(alg) = attrs.iter().find(|a| a.name.local_name == "Algorithm") {
                            digest_alg = Some(alg.value.clone());
                        }
                    }
                    "Reference" => {
                        if let Some(uri) = attrs.iter().find(|a| a.name.local_name == "URI") {
                            reference_uri = Some(uri.value.clone());
                        }
                    }
                    "Attribute" => {
                        current_attr_name = attrs
                            .iter()
                            .find(|a| a.name.local_name == "Name")
                            .map(|a| a.value.clone());
                    }
                    _ => {}
                }
                stack.push(local);
            }
            XmlEvent::Characters(text) => {
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                match stack.last().map(String::as_str) {
                    Some("Issuer") => {
                        if issuer.is_none() {
                            issuer = Some(text.to_string());
                        }
                    }
                    Some("NameID") => {
                        name_id = Some(text.to_string());
                    }
                    Some("Audience") => {
                        audiences.push(text.to_string());
                    }
                    Some("DigestValue") => {
                        digest_value = Some(text.to_string());
                    }
                    Some("SignatureValue") => {
                        signature_value = Some(text.to_string());
                    }
                    Some("AttributeValue") => {
                        if let Some(attr_name) = current_attr_name.as_ref() {
                            attributes.entry(attr_name.clone()).or_insert_with(|| text.to_string());
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::EndElement { name } => {
                if name.local_name == "Attribute" {
                    current_attr_name = None;
                }
                stack.pop();
            }
            _ => {}
        }
    }

    if let Some(code) = status_code.as_deref()
        && !code.ends_with(":Success")
    {
        return Err(ApiError::Unauthorized(format!("SAML status is not Success: {code}")));
    }

    let sig_alg = sig_alg.as_deref().ok_or_else(|| {
        ApiError::Unauthorized("unsigned SAML assertion rejected (missing SignatureMethod)".to_string())
    })?;
    let digest_alg = digest_alg
        .as_deref()
        .ok_or_else(|| ApiError::Unauthorized("unsigned SAML assertion rejected (missing DigestMethod)".to_string()))?;
    let digest_value = digest_value
        .as_deref()
        .ok_or_else(|| ApiError::Unauthorized("unsigned SAML assertion rejected (missing DigestValue)".to_string()))?;
    let signature_value = signature_value.as_deref().ok_or_else(|| {
        ApiError::Unauthorized("unsigned SAML assertion rejected (missing SignatureValue)".to_string())
    })?;

    // Determine which element the Reference URI covers (Assertion or Response) and verify digest.
    let target_xml = match reference_uri.as_deref().map(|u| u.trim_start_matches('#')) {
        Some(uri) if !uri.is_empty() && assertion_id.as_deref() == Some(uri) => {
            extract_raw_xml_element(&xml_string, "Assertion")
                .ok_or_else(|| ApiError::Unauthorized("referenced SAML Assertion not found".to_string()))?
        }
        Some(uri) if !uri.is_empty() && response_id.as_deref() == Some(uri) => {
            extract_raw_xml_element(&xml_string, "Response")
                .ok_or_else(|| ApiError::Unauthorized("referenced SAML Response not found".to_string()))?
        }
        Some("") | None => extract_raw_xml_element(&xml_string, "Assertion")
            .or_else(|| extract_raw_xml_element(&xml_string, "Response"))
            .ok_or_else(|| ApiError::Unauthorized("signed SAML element not found".to_string()))?,
        Some(_) => {
            return Err(ApiError::Unauthorized(
                "SAML Reference URI does not match Response or Assertion ID".to_string(),
            ));
        }
    };

    let unsigned_target = strip_signature_element(target_xml)
        .ok_or_else(|| ApiError::Unauthorized("SAML Signature must be enveloped inside signed element".to_string()))?;
    verify_saml_digest(digest_alg, unsigned_target.as_bytes(), digest_value)?;
    verify_saml_signature_bytes(&spki, sig_alg, signed_info_xml.as_bytes(), signature_value)?;

    // Validate Issuer
    let actual_issuer = issuer
        .as_deref()
        .ok_or_else(|| ApiError::Unauthorized("SAML assertion missing Issuer".to_string()))?;
    if actual_issuer != expected_issuer {
        return Err(ApiError::Unauthorized("SAML Issuer mismatch".to_string()));
    }

    // Validate Conditions timestamps
    if let Some(nb) = not_before.as_deref() {
        let ts = Timestamp::parse_rfc3339(nb)
            .map_err(|_| ApiError::Unauthorized("invalid SAML NotBefore timestamp".to_string()))?;
        if now_epoch_secs + SAML_CLOCK_SKEW_SECS < ts.unix_timestamp() {
            return Err(ApiError::Unauthorized("SAML assertion is not yet valid".to_string()));
        }
    }
    if let Some(noa) = not_on_or_after.as_deref() {
        let ts = Timestamp::parse_rfc3339(noa)
            .map_err(|_| ApiError::Unauthorized("invalid SAML NotOnOrAfter timestamp".to_string()))?;
        if now_epoch_secs - SAML_CLOCK_SKEW_SECS >= ts.unix_timestamp() {
            return Err(ApiError::Unauthorized("SAML assertion has expired".to_string()));
        }
    }

    // Validate Audience when both expected_audience and AudienceRestriction are present
    if let Some(expected_aud) = expected_audience.filter(|s| !s.is_empty())
        && !audiences.is_empty()
        && !audiences.iter().any(|a| a == expected_aud)
    {
        return Err(ApiError::Unauthorized("SAML Audience mismatch".to_string()));
    }

    let external_subject = name_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Unauthorized("SAML assertion missing NameID".to_string()))?
        .to_string();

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
    })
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
    fn into_response(self) -> SsoProviderResponse {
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
    pub attribute_map: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartSsoLoginRequest {
    pub redirect_to: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StartSsoLoginResponse {
    pub state: String,
    pub authorization_url: String,
    pub protocol: String,
    pub code_challenge_method: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pkce_verifier: Option<String>,
    pub nonce: String,
    pub expires_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SsoCallbackRequest {
    pub state: String,
    pub pkce_verifier: Option<String>,
    pub id_token: Option<String>,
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
    attribute_map: &Value,
) -> Result<(), ApiError> {
    let name = display_name.trim();
    if name.is_empty() || name.len() > 120 {
        return Err(ApiError::BadRequest(
            "display_name must be 1-120 characters".to_string(),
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
// Admin CRUD & Instant Deprovision Handlers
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

    let items: Vec<SsoProviderResponse> = rows.into_iter().map(SsoProviderRow::into_response).collect();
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
        &attribute_map,
    )?;

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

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
            allowed_domains.into(),
            attribute_map.into(),
        ],
    ))
    .one(locks.tx())
    .await?
    .ok_or(ApiError::Internal)?;

    locks.commit().await?;
    Ok(ApiResponse::success(row.into_response()))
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
            allowed_domains.into(),
            attribute_map.into(),
        ],
    ))
    .one(locks.tx())
    .await?
    .ok_or(ApiError::Internal)?;

    locks.commit().await?;
    Ok(ApiResponse::success(updated.into_response()))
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
/// Atomically revokes all active `console_sessions`, bumps `users.session_version`, revokes all
/// active OAuth grants for `(workspace_id, user_id)`, removes workspace membership & SSO identity
/// links, and advances the Flow authorization epoch.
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
    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, operator_role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(operator_role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let tx = locks.tx();
    let advanced_epoch = locks::advance_epoch(&locks.fence()?).await?;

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

    let target_user = locks::lock_user_for_revocation(tx, target_user_id)
        .await?
        .ok_or_else(|| ApiError::not_found("target user not found"))?;
    if target_user.entity_type != "human" {
        return Err(ApiError::forbidden("cannot SSO-deprovision a bot account"));
    }

    // 1. Revoke ALL active console_sessions for this user immediately.
    let sessions_revoked = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE console_sessions SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
            vec![target_user_id.into()],
        ))
        .await?
        .rows_affected();

    // 2. Bump users.session_version so every presented JWT and refresh token is invalidated.
    let new_version = tx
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

    // 3. Revoke all active OAuth grants for (user_id, workspace_id).
    let revoked_grants = revoke_user_workspace_grants(
        tx,
        target_user_id,
        workspace_id,
        RevokeReason::MembershipRemoved,
        Actor::User(actor_id),
    )
    .await?;

    // 4. Remove SSO identity links and workspace membership atomically.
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
    }))
}

// ---------------------------------------------------------------------------
// Public SSO Discovery, Start & Callback Endpoints
// ---------------------------------------------------------------------------

/// `GET /api/v1/sso/workspaces/{ws_slug}/providers`
pub async fn discover_workspace_sso_providers(
    State(state): State<AppState>,
    Path(ws_slug): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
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
    })))
}

/// `POST /api/v1/sso/{provider_id}/start`
pub async fn start_sso_login(
    State(state): State<AppState>,
    Path(provider_id): Path<Uuid>,
    req: Option<Json<StartSsoLoginRequest>>,
) -> Result<impl IntoResponse, ApiError> {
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

    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sso_auth_states \
                 (state, workspace_id, provider_id, pkce_verifier_hash, nonce, redirect_to, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            vec![
                state_token.clone().into(),
                provider.workspace_id.into(),
                provider.id.into(),
                pkce_verifier_hash.into(),
                nonce.clone().into(),
                redirect_to.into(),
                expires_at.into(),
            ],
        ))
        .await?;

    let (authorization_url, code_challenge_method, returned_verifier) = if provider.protocol == "oidc" {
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
            pairs.append_pair("scope", "openid email profile");
            pairs.append_pair("state", &state_token);
            pairs.append_pair("nonce", &nonce);
            pairs.append_pair("code_challenge", &pkce_challenge);
            pairs.append_pair("code_challenge_method", "S256");
        }
        (url.to_string(), Some("S256"), Some(pkce_verifier))
    } else {
        let sso_url = provider
            .saml_sso_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(ApiError::Internal)?;
        let mut url = Url::parse(sso_url).map_err(|_| ApiError::Internal)?;
        let issue_instant = Timestamp::now().to_rfc3339();
        let req_id = format!("_sv_{}", Uuid::new_v4().simple());
        let authn_request = format!(
            "<samlp:AuthnRequest xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
             xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"{req_id}\" Version=\"2.0\" \
             IssueInstant=\"{issue_instant}\"><saml:Issuer>{}</saml:Issuer></samlp:AuthnRequest>",
            provider.issuer_url
        );
        let encoded_req = general_purpose::STANDARD.encode(authn_request.as_bytes());
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("SAMLRequest", &encoded_req);
            pairs.append_pair("RelayState", &state_token);
        }
        (url.to_string(), None, None)
    };

    Ok(ApiResponse::success(StartSsoLoginResponse {
        state: state_token,
        authorization_url,
        protocol: provider.protocol,
        code_challenge_method,
        pkce_verifier: returned_verifier,
        nonce,
        expires_at: expires_at.to_rfc3339(),
    }))
}

/// Resolves or links an `sso_identities` account and issues a real `console_sessions` + JWT pair.
async fn finalize_sso_login(
    state: &AppState,
    workspace_id: Uuid,
    provider_id: Uuid,
    identity: &VerifiedSsoIdentity,
    redirect_to: Option<String>,
) -> Result<Response, ApiError> {
    let tx = state.db.begin().await?;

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
        let active = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT is_active FROM users WHERE id = $1",
                vec![uid.into()],
            ))
            .await?
            .and_then(|row| row.try_get::<bool>("", "is_active").ok())
            .unwrap_or(false);
        if !active {
            return Err(ApiError::Unauthorized("user account is inactive".to_string()));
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
        // 2. Match existing active human user by normalized email or provision a new SSO human user.
        let existing = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id, is_active FROM users WHERE LOWER(email) = $1 AND entity_type = 'human'",
                vec![identity.email.clone().into()],
            ))
            .await?;

        let uid = if let Some(row) = existing {
            let is_active = row.try_get::<bool>("", "is_active").map_err(|_| ApiError::Internal)?;
            if !is_active {
                return Err(ApiError::Unauthorized("user account is inactive".to_string()));
            }
            row.try_get::<Uuid>("", "id").map_err(|_| ApiError::Internal)?
        } else {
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

    // Ensure workspace membership exists for the workspace owning the SSO provider.
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role, created_at) \
         VALUES ($1, $2, 'member', now()) \
         ON CONFLICT (workspace_id, user_id) DO NOTHING",
        vec![workspace_id.into(), user_id.into()],
    ))
    .await?;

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
    Path(provider_id): Path<Uuid>,
    Json(req): Json<SsoCallbackRequest>,
) -> Result<Response, ApiError> {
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
        let verifier = req
            .pkce_verifier
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::Unauthorized("missing pkce_verifier".to_string()))?;
        verify_pkce_verifier(verifier, &auth_state.pkce_verifier_hash)?;

        let id_token = req
            .id_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::Unauthorized("missing OIDC id_token".to_string()))?;
        let client_id = provider
            .client_id
            .as_deref()
            .ok_or_else(|| ApiError::Unauthorized("OIDC provider missing client_id".to_string()))?;
        let jwks_uri = provider
            .jwks_uri
            .as_deref()
            .ok_or_else(|| ApiError::Unauthorized("OIDC provider missing jwks_uri".to_string()))?;
        let jwks = fetch_jwks(jwks_uri).await?;

        verify_oidc_id_token_with_jwks(
            id_token,
            &jwks,
            &provider.issuer_url,
            client_id,
            &auth_state.nonce,
            &provider.allowed_domains,
        )?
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

        verify_saml_response(
            saml_response,
            cert_pem,
            expected_issuer,
            provider.client_id.as_deref(),
            &provider.allowed_domains,
            &provider.attribute_map,
            Timestamp::now().unix_timestamp(),
        )?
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

/// Deletes expired `sso_auth_states` rows (called periodically by `worker`).
pub async fn prune_expired_sso_states(db: &impl ConnectionTrait) -> Result<u64, sea_orm::DbErr> {
    db.execute(Statement::from_string(
        DbBackend::Postgres,
        "DELETE FROM sso_auth_states WHERE expires_at < now() - interval '1 hour'",
    ))
    .await
    .map(|done| done.rows_affected())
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

    #[test]
    fn https_url_validation_rejects_non_https_and_ssrf_targets() {
        assert!(validate_sso_https_url("https://idp.example.com/oauth2", "issuer_url").is_ok());
        assert!(validate_sso_https_url("http://idp.example.com/oauth2", "issuer_url").is_err());
        assert!(validate_sso_https_url("javascript:alert(1)", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://localhost/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://127.0.0.1/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://169.254.169.254/latest", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://10.0.0.1/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://[::1]/oidc", "issuer_url").is_err());
        assert!(validate_sso_https_url("https://idp.internal/oidc", "issuer_url").is_err());
    }

    #[test]
    fn pkce_verifier_constant_time_check() {
        let verifier = "test-pkce-verifier-0123456789abcdef";
        let hash = hash_pkce_verifier(verifier);
        assert!(verify_pkce_verifier(verifier, &hash).is_ok());
        assert!(verify_pkce_verifier("wrong-verifier", &hash).is_err());
    }

    #[test]
    fn oidc_es256_jwks_verification_accepts_valid_and_rejects_tampered() {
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

        // Wrong nonce fails
        assert!(
            verify_oidc_id_token_with_jwks(
                &token,
                &jwks,
                "https://idp.example.com",
                "sv-client-1",
                "wrong-nonce",
                &[],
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
                &[],
            )
            .is_err()
        );
    }

    #[test]
    fn saml_x509_spki_verification_accepts_signed_and_rejects_unsigned_or_tampered() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let cert_pem = build_test_ec_p256_cert_pem(key_pair.public_key().as_ref());

        let now = Timestamp::now().unix_timestamp();
        let not_before = Timestamp::from_unix_timestamp(now - 30, 0).unwrap().to_rfc3339();
        let not_on_or_after = Timestamp::from_unix_timestamp(now + 300, 0).unwrap().to_rfc3339();

        let unsigned_assertion = format!(
            "<saml:Assertion ID=\"_assert1\"><saml:Issuer>https://idp.example.com/saml</saml:Issuer>\
             <saml:Subject><saml:NameID>saml-user-7</saml:NameID></saml:Subject>\
             <saml:Conditions NotBefore=\"{not_before}\" NotOnOrAfter=\"{not_on_or_after}\">\
             <saml:AudienceRestriction><saml:Audience>sv-sp</saml:Audience></saml:AudienceRestriction>\
             </saml:Conditions><saml:AttributeStatement>\
             <saml:Attribute Name=\"email\"><saml:AttributeValue>bob@corp.example.com</saml:AttributeValue></saml:Attribute>\
             <saml:Attribute Name=\"displayName\"><saml:AttributeValue>Bob SAML</saml:AttributeValue></saml:Attribute>\
             </saml:AttributeStatement></saml:Assertion>"
        );

        let digest_b64 = general_purpose::STANDARD.encode(Sha256::digest(unsigned_assertion.as_bytes()));
        let signed_info = format!(
            "<ds:SignedInfo><ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256\"/>\
             <ds:Reference URI=\"#_assert1\"><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/>\
             <ds:DigestValue>{digest_b64}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
        );
        let sig = key_pair.sign(&rng, signed_info.as_bytes()).unwrap();
        let sig_b64 = general_purpose::STANDARD.encode(sig.as_ref());
        let signature_block =
            format!("<ds:Signature>{signed_info}<ds:SignatureValue>{sig_b64}</ds:SignatureValue></ds:Signature>");
        let signed_assertion =
            unsigned_assertion.replacen("</saml:Assertion>", &format!("{signature_block}</saml:Assertion>"), 1);
        let saml_xml = format!(
            "<samlp:Response xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
             xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" \
             xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" ID=\"_resp1\"><samlp:Status>\
             <samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"/>\
             </samlp:Status>{signed_assertion}</samlp:Response>"
        );
        let encoded = general_purpose::STANDARD.encode(saml_xml.as_bytes());

        let verified = verify_saml_response(
            &encoded,
            &cert_pem,
            "https://idp.example.com/saml",
            Some("sv-sp"),
            &["corp.example.com".to_string()],
            &json!({}),
            now,
        )
        .unwrap();
        assert_eq!(verified.external_subject, "saml-user-7");
        assert_eq!(verified.email, "bob@corp.example.com");
        assert_eq!(verified.display_name, "Bob SAML");

        // Unsigned assertion rejected
        assert!(
            verify_saml_response(
                &unsigned_assertion,
                &cert_pem,
                "https://idp.example.com/saml",
                Some("sv-sp"),
                &[],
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
                &[],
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
                &[],
                &json!({}),
                now + 600,
            )
            .is_err()
        );
    }
}
