//! The built site app, served under the API origin at `site.mount_path`, `/site` by default (decision SITE-STATIC-1/2).
//!
//! Active only when `site.same_origin_trial` is on and `site.assets_dir` is set; otherwise
//! [`service`] returns `None` and the mount path answers the standard 404. Paths are resolved by
//! `ServeDir`, which refuses every path component that is not a plain name, so nothing outside
//! `assets_dir` is reachable. A path that names no file answers `index.html` (client-side routes).

use std::path::Path;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, header},
    middleware::{self, Next},
    response::Response,
};
use sea_orm::DatabaseConnection;
use tower_http::services::{ServeDir, ServeFile};

use super::store;

/// Contract C3 section 6.4. Default CSP when a site has no configured `settings.frame_ancestors`.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; object-src 'none'; \
base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Builds the static-asset CSP, substituting `frame-ancestors` from the site's validated
/// `settings.frame_ancestors` (or `'none'` when absent or empty).
#[must_use]
pub(crate) fn content_security_policy(frame_ancestors: Option<&str>) -> String {
    let ancestors = frame_ancestors.filter(|v| !v.is_empty()).unwrap_or("'none'");
    format!(
        "default-src 'self'; script-src 'self'; object-src 'none'; \
         base-uri 'none'; form-action 'self'; frame-ancestors {ancestors}"
    )
}

/// Extracts the `site` query parameter naming the same-origin site slug, if present.
fn site_slug_from_query(query: Option<&str>) -> Option<&str> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == "site")
        .map(|(_, value)| value)
        .filter(|slug| !slug.is_empty())
}

/// The router of the static site app, `None` when the configuration does not serve it.
#[must_use]
pub fn service<S>(site: &platform::config::SiteConfig) -> Option<Router<S>>
where
    S: Clone + Send + Sync + 'static,
{
    site.served_assets_dir()
        .map(|dir| router_for(dir, &site.mount_path, None))
}

/// The router of the static site app wired to the database so `settings.frame_ancestors` is read
/// for same-origin sites opened with `?site=<slug>`.
#[must_use]
pub fn service_with_db<S>(site: &platform::config::SiteConfig, db: DatabaseConnection) -> Option<Router<S>>
where
    S: Clone + Send + Sync + 'static,
{
    site.served_assets_dir()
        .map(|dir| router_for(dir, &site.mount_path, Some(db)))
}

fn router_for<S>(dir: &Path, mount_path: &str, db: Option<DatabaseConnection>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let files = ServeDir::new(dir)
        .append_index_html_on_directories(true)
        .fallback(ServeFile::new(dir.join("index.html")));
    Router::new()
        .nest_service(mount_path, files)
        .layer(middleware::from_fn_with_state(db, security_headers))
}

async fn security_headers(State(db): State<Option<DatabaseConnection>>, request: Request, next: Next) -> Response {
    let ancestors = if let (Some(db), Some(slug)) = (&db, site_slug_from_query(request.uri().query())) {
        store::load_site_by_slug(db, slug)
            .await
            .ok()
            .flatten()
            .filter(|site| !site.is_disabled())
            .map(|site| site.frame_ancestors_value())
    } else {
        None
    };
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let csp = HeaderValue::from_str(&content_security_policy(ancestors.as_deref()))
        .unwrap_or_else(|_| HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use platform::config::SiteConfig;
    use tower::ServiceExt;

    use super::{CONTENT_SECURITY_POLICY, content_security_policy, service, site_slug_from_query};

    #[test]
    fn nothing_is_mounted_without_the_trial_switch_or_the_directory() {
        let dir = Some(std::path::PathBuf::from("site-dist"));
        let no_switch = SiteConfig {
            assets_dir: dir,
            ..SiteConfig::default()
        };
        assert!(service::<()>(&no_switch).is_none());
        assert!(service::<()>(&SiteConfig::default()).is_none());
    }

    async fn get(app: axum::Router, uri: &str) -> axum::response::Response {
        app.oneshot(
            Request::builder()
                .uri(uri)
                .body(Body::empty())
                .expect("the request is valid"),
        )
        .await
        .expect("the service answers")
    }

    fn assert_security_headers(response: &axum::response::Response) {
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some(CONTENT_SECURITY_POLICY)
        );
        assert_eq!(
            response
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
    }

    fn site_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sv-static-assets-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the test directory is writable");
        std::fs::write(dir.join("index.html"), "<html></html>").expect("the index is writable");
        dir
    }

    #[tokio::test]
    async fn an_unknown_path_answers_the_index_at_the_default_mount_path() {
        let dir = site_dir("default");
        let site = SiteConfig {
            same_origin_trial: true,
            assets_dir: Some(dir.clone()),
            ..SiteConfig::default()
        };
        let app = service::<()>(&site).expect("both keys are set");
        let response = get(app.clone(), "/site/some/deep/path").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_security_headers(&response);
        // Outside the mount path nothing is served.
        assert_eq!(get(app, "/portal/x").await.status(), StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(&dir).expect("the test directory is removable");
    }

    #[tokio::test]
    async fn a_custom_mount_path_serves_the_app_there_and_not_at_site() {
        let dir = site_dir("custom");
        let site = SiteConfig {
            same_origin_trial: true,
            assets_dir: Some(dir.clone()),
            mount_path: "/portal".to_string(),
            ..SiteConfig::default()
        };
        let app = service::<()>(&site).expect("both keys are set");
        let response = get(app.clone(), "/portal/some/deep/path").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_security_headers(&response);
        assert_eq!(get(app.clone(), "/portal").await.status(), StatusCode::OK);
        assert_eq!(get(app, "/site/x").await.status(), StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(&dir).expect("the test directory is removable");
    }

    #[test]
    fn static_csp_uses_frame_ancestors_or_defaults_to_none() {
        assert_eq!(content_security_policy(None), CONTENT_SECURITY_POLICY);
        assert_eq!(content_security_policy(Some("")), CONTENT_SECURITY_POLICY);
        assert_eq!(
            content_security_policy(Some("https://embed.example.com")),
            "default-src 'self'; script-src 'self'; object-src 'none'; \
             base-uri 'none'; form-action 'self'; frame-ancestors https://embed.example.com"
        );
        assert_eq!(site_slug_from_query(Some("site=help-desk&tab=1")), Some("help-desk"));
        assert_eq!(site_slug_from_query(Some("tab=1")), None);
        assert_eq!(site_slug_from_query(Some("site=")), None);
    }
}
