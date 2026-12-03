//! Site credentials (contract C3 section 6.3): the visitor cookie `sv_site_v`, the operator session
//! cookie `sv_site_op`, and the caller of a site request with its catalogue principal.
//!
//! Both cookies carry 32 random bytes (base64url); only their SHA-256 is stored. Console cookies
//! (`access_token`, `refresh_token`) are never read here.

use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use platform::{app::AppState, timestamp::Timestamp};
use rand::RngCore;
use sea_orm::{AccessMode, ConnectionTrait, DatabaseTransaction, IsolationLevel, TransactionTrait};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::http::SiteError;
use super::store::{self, SiteRow};
use crate::catalogue::{self, Principal, Resource, SiteRole};

pub const VISITOR_COOKIE: &str = "sv_site_v";
pub(super) const ACCOUNT_COOKIE: &str = "sv_site_a";
pub const OPERATOR_COOKIE: &str = "sv_site_op";
/// 180 days.
const VISITOR_MAX_AGE_SECS: i64 = 15_552_000;
/// An operator session ends after an hour without a request.
pub const OPERATOR_IDLE_SECS: i64 = 3_600;
/// ... and eight hours after login in any case.
pub const OPERATOR_ABSOLUTE_SECS: i64 = 28_800;

/// A fresh credential: the cookie value and the hash that is stored.
pub struct Token {
    pub(crate) value: String,
    pub(crate) hash: Vec<u8>,
}

pub fn new_token() -> Token {
    let mut bytes = [0_u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let value = URL_SAFE_NO_PAD.encode(bytes);
    Token {
        hash: Sha256::digest(bytes).to_vec(),
        value,
    }
}

/// The stored hash of a cookie value; `None` unless it decodes to exactly 32 bytes.
pub fn token_hash(value: &str) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(value.trim()).ok()?;
    (bytes.len() == 32).then(|| Sha256::digest(&bytes).to_vec())
}

pub(super) fn cookie_hash(headers: &HeaderMap, name: &str) -> Option<Vec<u8>> {
    crate::routes::auth::extract_cookie_token(headers, name).and_then(|value| token_hash(&value))
}

/// The `Set-Cookie` value of a site cookie, scoped to the site's API path.
///
/// Cross-origin HTTPS sites (`Mode::Separate("https://...")`) must use `SameSite=None; Secure`
/// so browsers include the cookie on credentialed `fetch` requests from the separate origin.
/// Same-origin trial sites keep `SameSite=Strict`.
fn cookie_for_mode(
    name: &str,
    value: &str,
    slug: &str,
    max_age: i64,
    mode: Option<&super::http::Mode>,
    cookie_insecure: bool,
) -> String {
    let cross_origin_https = matches!(
        mode,
        Some(super::http::Mode::Separate(origin)) if origin.starts_with("https://")
    );
    let (same_site, secure) = if cross_origin_https {
        ("None", "; Secure")
    } else if cookie_insecure {
        ("Strict", "")
    } else {
        ("Strict", "; Secure")
    };
    format!("{name}={value}; Path=/api/site/v1/{slug}; HttpOnly; SameSite={same_site}; Max-Age={max_age}{secure}")
}

/// The `Set-Cookie` value of a site cookie, scoped to the site's API path.
pub fn cookie(name: &str, value: &str, site: &SiteRow, max_age: i64) -> String {
    let mode = super::http::mode_of(site);
    cookie_for_mode(
        name,
        value,
        &site.slug,
        max_age,
        mode.as_ref(),
        crate::config::runtime().site.cookie_insecure,
    )
}

pub fn visitor_cookie(value: &str, site: &SiteRow) -> String {
    cookie(VISITOR_COOKIE, value, site, VISITOR_MAX_AGE_SECS)
}

pub(super) fn account_cookie(value: &str, site: &SiteRow) -> String {
    cookie(ACCOUNT_COOKIE, value, site, VISITOR_MAX_AGE_SECS)
}

pub fn operator_cookie(value: &str, site: &SiteRow) -> String {
    cookie(OPERATOR_COOKIE, value, site, OPERATOR_ABSOLUTE_SECS)
}

pub fn clear_operator_cookie(site: &SiteRow) -> String {
    cookie(OPERATOR_COOKIE, "", site, 0)
}

/// The operator of a live session.
#[derive(Debug, Clone)]
pub struct Operator {
    expires_at: Timestamp,
    idle_expires_at: Timestamp,
    session_version: i64,
    pub(crate) user_id: Uuid,
    pub(crate) display_name: String,
    pub(crate) role: SiteRole,
    /// The user's workspace role: their own form, field and record policy still applies.
    pub(crate) workspace_role: String,
}

/// Who calls a site route.
#[derive(Debug, Clone)]
pub struct Caller {
    pub(crate) site: SiteRow,
    pub(crate) visitor_id: Option<Uuid>,
    pub(super) visitor_session: Option<(Vec<u8>, bool)>,
    pub(crate) operator: Option<Operator>,
}

impl Caller {
    /// Resolves the caller from the site cookies. A draft site is visible to its operators only.
    pub(crate) async fn load(state: &AppState, site: SiteRow, headers: &HeaderMap) -> Result<Self, SiteError> {
        let operator = match cookie_hash(headers, OPERATOR_COOKIE) {
            Some(hash) => live_operator(&state.db, &site, &hash).await?,
            None => None,
        };
        if !site.is_published() && operator.is_none() {
            return Err(SiteError::not_found());
        }
        let mut visitor_id = None;
        let mut visitor_session = None;
        for (name, account) in [(ACCOUNT_COOKIE, true), (VISITOR_COOKIE, false)] {
            if let Some(hash) = cookie_hash(headers, name)
                && let Some(id) = store::find_visitor(&state.db, site.id, &hash, account).await?
            {
                visitor_id = Some(id);
                visitor_session = Some((hash, account));
                break;
            }
        }
        Ok(Self {
            site,
            visitor_id,
            visitor_session,
            operator,
        })
    }

    /// Resolve the session activity first, then pin the site's HTTP and audience grants
    /// in the same snapshot used for the binding, its records and their projections.
    pub(super) async fn read_snapshot(
        state: &AppState,
        site: SiteRow,
        headers: &HeaderMap,
        operation: &str,
    ) -> Result<(Self, DatabaseTransaction), SiteError> {
        let caller = Self::load(state, site, headers).await?;
        let tx = state
            .db
            .begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly))
            .await?;
        let fresh = store::load_site(&tx, caller.site.id)
            .await?
            .ok_or_else(SiteError::not_found)?;
        if fresh.status != caller.site.status
            || fresh.project_id != caller.site.project_id
            || fresh.workspace_id != caller.site.workspace_id
            || fresh.slug != caller.site.slug
            || fresh.allowed_origin() != caller.site.allowed_origin()
            || fresh.is_disabled()
        {
            return Err(SiteError::not_found());
        }
        if let Some(op) = &caller.operator {
            let workspace_role = store::workspace_role(&tx, fresh.workspace_id, op.user_id).await?;
            let site_role = store::load_role(&tx, fresh.id, op.user_id).await?;
            if workspace_role.as_deref() != Some(op.workspace_role.as_str())
                || site_role.is_none_or(|r| r.role != op.role.as_db())
            {
                return Err(SiteError::not_found());
            }
        }
        let caller = Self { site: fresh, ..caller };
        caller.admit(operation)?;
        Ok((caller, tx))
    }

    /// A caller without credentials, for the session routes, which read no cookie but their own.
    pub(crate) const fn anonymous(site: SiteRow) -> Self {
        Self {
            site,
            visitor_id: None,
            visitor_session: None,
            operator: None,
        }
    }

    /// The catalogue principal of the caller.
    pub(crate) const fn principal(&self) -> Principal {
        match &self.operator {
            Some(operator) => Principal::SiteOperator {
                site_id: self.site.id,
                workspace_id: self.site.workspace_id,
                project_id: self.site.project_id,
                user_id: operator.user_id,
                role: operator.role,
            },
            None => Principal::SiteVisitor {
                site_id: self.site.id,
                workspace_id: self.site.workspace_id,
                project_id: self.site.project_id,
                visitor_id: self.visitor_id,
            },
        }
    }

    /// The route-level check of the catalogue for operation `op`: only site-exposed operations.
    pub(crate) fn admit(&self, op: &str) -> Result<(), SiteError> {
        let entry = catalogue::by_op(op).ok_or_else(SiteError::not_found)?;
        let resource = Resource {
            workspace_id: self.site.workspace_id,
            project_id: Some(self.site.project_id),
            form_id: None,
        };
        catalogue::allowed(&self.principal(), entry, &resource).map_err(|_| {
            SiteError::new(
                StatusCode::FORBIDDEN,
                "capability_not_exposed",
                "not available on the site",
            )
        })
    }
}

pub fn operator_required() -> SiteError {
    SiteError::new(
        StatusCode::UNAUTHORIZED,
        "operator_required",
        "an operator session is required",
    )
}

pub async fn scope_writer<F: std::future::Future>(
    operator: Option<&Operator>,
    visitor: Option<(Uuid, Uuid)>,
    future: F,
) -> F::Output {
    if let Some(op) = operator {
        crate::middleware::write_credential::WriteCredential::SiteSession {
            user_id: op.user_id,
            version: op.session_version,
            expires_at: op.expires_at,
            idle_expires_at: op.idle_expires_at,
        }
        .scope(future)
        .await
    } else if let Some((site, visitor)) = visitor {
        crate::middleware::write_credential::WriteCredential::SiteVisitor { site, visitor }
            .scope(future)
            .await
    } else {
        future.await
    }
}

pub(super) async fn live_operator(
    db: &impl ConnectionTrait,
    site: &SiteRow,
    hash: &[u8],
) -> Result<Option<Operator>, crate::error::ApiError> {
    let Some(row) = store::live_session(db, site.id, site.workspace_id, hash, OPERATOR_IDLE_SECS).await? else {
        return Ok(None);
    };
    let Some(role) = SiteRole::parse(&row.role) else {
        return Ok(None);
    };
    Ok(Some(Operator {
        expires_at: row.expires_at,
        idle_expires_at: row.idle_expires_at,
        session_version: row.session_version,
        user_id: row.user_id,
        display_name: row.display_name,
        role,
        workspace_role: row.workspace_role,
    }))
}

/// The operator hash of a request, for logout.
pub fn operator_hash(headers: &HeaderMap) -> Option<Vec<u8>> {
    cookie_hash(headers, OPERATOR_COOKIE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::http::Mode;

    #[test]
    fn tokens_round_trip_to_their_hash() {
        let token = new_token();
        assert_eq!(token.value.len(), 43);
        assert_eq!(token_hash(&token.value), Some(token.hash));
        assert_eq!(token_hash("short"), None);
        assert_eq!(token_hash("!!!"), None);
    }

    #[test]
    fn cookies_are_scoped_and_match_origin_mode() {
        let same_origin = cookie_for_mode(
            VISITOR_COOKIE,
            "abc",
            "help",
            VISITOR_MAX_AGE_SECS,
            Some(&Mode::SameOrigin),
            false,
        );
        assert_eq!(
            same_origin,
            "sv_site_v=abc; Path=/api/site/v1/help; HttpOnly; SameSite=Strict; Max-Age=15552000; Secure"
        );

        let same_origin_insecure = cookie_for_mode(OPERATOR_COOKIE, "", "help", 0, Some(&Mode::SameOrigin), true);
        assert_eq!(
            same_origin_insecure,
            "sv_site_op=; Path=/api/site/v1/help; HttpOnly; SameSite=Strict; Max-Age=0"
        );

        let separate_https = Mode::Separate("https://shop.example.com".to_string());
        for (name, max_age) in [
            (VISITOR_COOKIE, VISITOR_MAX_AGE_SECS),
            (ACCOUNT_COOKIE, VISITOR_MAX_AGE_SECS),
            (OPERATOR_COOKIE, OPERATOR_ABSOLUTE_SECS),
        ] {
            let c = cookie_for_mode(name, "tok", "shop", max_age, Some(&separate_https), true);
            assert!(c.contains("SameSite=None"), "expected SameSite=None in {c}");
            assert!(c.ends_with("; Secure"), "expected Secure in {c}");
            assert!(c.contains("Path=/api/site/v1/shop"), "expected scoped path in {c}");
        }

        let separate_http = Mode::Separate("http://shop.local".to_string());
        let c = cookie_for_mode(
            VISITOR_COOKIE,
            "tok",
            "shop",
            VISITOR_MAX_AGE_SECS,
            Some(&separate_http),
            true,
        );
        assert!(c.contains("SameSite=Strict"));
        assert!(!c.contains("; Secure"));
    }
}
