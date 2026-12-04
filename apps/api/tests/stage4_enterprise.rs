//! End-to-end `PostgreSQL` 18 integration tests for Stage 4 Global Enterprise Readiness:
//! 1. Idempotent `0001..0189` migration application,
//! 2. Multi-Timezone (IANA validation on personal & workspace global settings),
//! 3. Multi-Currency (`fixed` | `dynamic`, ISO-4217 precision, FX snapshot CRUD, cross-currency
//!    aggregation guard),
//! 4. Enterprise SSO (HTTPS/SSRF validation, SAML 2.0 X.509 signature verification, single-use
//!    state replay rejection, live console JWT issuance, and instant deprovision revoking
//!    `console_sessions` + bumping `session_version` + revoking OAuth grants),
//! 5. GDPR Export (zero secret leakage) and Cryptographic Erasure (PII anonymization,
//!    `console_sessions` revocation, `form_record_secrets` clearing + `'cleared'` audit trail).
//!
//! Skipped cleanly when `SYLVODE_TEST_DATABASE_URL` is not set.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements
)]

use std::str::FromStr;

use api::enterprise::{
    currency::{
        aggregate_in_base_currency, convert_amount, delete_exchange_rate, list_exchange_rates, load_workspace_fx_rates,
        minor_unit_precision, upsert_exchange_rate,
    },
    gdpr::{
        REDACTED_SECRET_SENTINEL, list_gdpr_requests, prune_expired_gdpr_exports, request_gdpr_erasure,
        request_gdpr_export,
    },
    sso::{
        canonicalize_xml_exclusive, create_sso_provider, delete_sso_provider, deprovision_sso_user,
        discover_workspace_sso_providers, list_sso_providers, sso_callback, start_sso_login, update_sso_provider,
    },
    timezone::{get_my_timezone, get_workspace_global_settings, update_my_timezone, update_workspace_global_settings},
};
use api::middleware::{auth::jwt_auth_middleware, bot_auth::bot_or_user_auth_middleware};
use api::routes::auth::login as auth_login_handler;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    middleware as axum_middleware,
    routing::{delete, get, patch, post},
};
use base64::{Engine as _, engine::general_purpose};
use platform::{
    app::{AppState, FlowPermissionCacheSlot},
    auth::JwtManager,
    config::{AppConfig, Secret},
    timestamp::Timestamp,
};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use uuid::Uuid;

const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";
const TEST_JWT_SECRET: &str = "stage4-integration-test-jwt-secret-0123456789abcdef";

struct Scratch {
    db: DatabaseConnection,
    name: String,
    admin_url: String,
}

impl Scratch {
    async fn connect(label: &str) -> Option<Self> {
        let admin_url = std::env::var(TEST_DATABASE_URL_ENV).ok()?;
        let admin = Database::connect(&admin_url).await.expect("maintenance connection");
        let name = format!("sv_s4_{label}_{}", Uuid::new_v4().simple());
        admin
            .execute_unprepared(&format!("CREATE DATABASE \"{name}\""))
            .await
            .expect("scratch database");
        let (prefix, _) = admin_url.rsplit_once('/').expect("database url has path");
        let db = Database::connect(format!("{prefix}/{name}"))
            .await
            .expect("scratch connection");
        let mut files: Vec<_> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations"))
            .expect("migrations directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
            .collect();
        files.sort();
        for file in &files {
            db.execute_unprepared(&std::fs::read_to_string(file).expect("migration"))
                .await
                .unwrap_or_else(|err| panic!("{}: {err}", file.display()));
        }
        // Re-apply 0189 to assert full idempotency!
        let m0189 = files
            .iter()
            .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("0189_global_enterprise_tz_currency_sso_gdpr.sql"))
            .expect("0189 migration exists");
        db.execute_unprepared(&std::fs::read_to_string(m0189).expect("0189 sql"))
            .await
            .expect("0189 migration must be idempotent");
        Some(Self { db, name, admin_url })
    }

    async fn close(self) {
        let Self { db, name, admin_url } = self;
        drop(db);
        if let Ok(admin) = Database::connect(&admin_url).await {
            let _ = admin
                .execute_unprepared(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
                .await;
        }
    }
}

fn app_state(db: DatabaseConnection) -> AppState {
    AppState {
        cfg: AppConfig {
            app_name: "stage4-test".to_owned(),
            bind_addr: "127.0.0.1:0".to_owned(),
            database_url: Secret::new("postgres://unused/unused"),
            jwt_secret: Secret::new(TEST_JWT_SECRET),
            jwt_access_ttl_seconds: 3600,
            jwt_refresh_ttl_seconds: 7200,
            allow_insecure_cookies: false,
            collab_allowed_origins: Vec::new(),
        },
        db,
        flow_permission_cache: FlowPermissionCacheSlot::default(),
    }
}

fn build_stage4_router(state: AppState) -> Router {
    let auth_state = state.clone();
    Router::new()
        .route("/api/v1/auth/login", post(auth_login_handler))
        .route(
            "/api/v1/users/me/timezone",
            get(get_my_timezone)
                .patch(update_my_timezone)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    jwt_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/settings/global",
            get(get_workspace_global_settings)
                .patch(update_workspace_global_settings)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/exchange-rates",
            get(list_exchange_rates)
                .put(upsert_exchange_rate)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/exchange-rates/{rate_id}",
            delete(delete_exchange_rate).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/sso/providers",
            get(list_sso_providers)
                .post(create_sso_provider)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/sso/providers/{provider_id}",
            patch(update_sso_provider)
                .delete(delete_sso_provider)
                .route_layer(axum_middleware::from_fn_with_state(
                    auth_state.clone(),
                    bot_or_user_auth_middleware,
                )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/sso/deprovision/{user_id}",
            post(deprovision_sso_user).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/sso/workspaces/{ws_slug}/providers",
            get(discover_workspace_sso_providers),
        )
        .route("/api/v1/sso/{provider_id}/start", post(start_sso_login))
        .route("/api/v1/sso/{provider_id}/callback", post(sso_callback))
        .route(
            "/api/v1/workspaces/{workspace_id}/gdpr/requests",
            get(list_gdpr_requests).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/gdpr/export",
            post(request_gdpr_export).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/gdpr/erasure",
            post(request_gdpr_erasure).route_layer(axum_middleware::from_fn_with_state(
                auth_state,
                bot_or_user_auth_middleware,
            )),
        )
        .with_state(state)
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let req = if let Some(b) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .expect("request")
    } else {
        builder.body(Body::empty()).expect("request")
    };
    let resp = router.clone().oneshot(req).await.expect("response");
    let http_status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let effective_status = match json.get("code").and_then(Value::as_u64) {
        Some(0) => StatusCode::OK,
        Some(code) => u16::try_from(code)
            .ok()
            .and_then(|c| StatusCode::from_u16(c).ok())
            .unwrap_or(http_status),
        None => http_status,
    };
    (effective_status, json)
}

async fn seed_user_and_token(db: &DatabaseConnection, email: &str, name: &str) -> (Uuid, String, Uuid) {
    let user_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, password_hash, name, role, is_active, session_version, created_at, updated_at) \
         VALUES ($1, $2, 'hash_not_for_export', $3, 'user', true, 1, now(), now())",
        vec![user_id.into(), email.into(), name.into()],
    ))
    .await
    .expect("insert user");

    let jwt = JwtManager::new(TEST_JWT_SECRET, 3600, 7200);
    let issued = jwt
        .issue_console_session(&user_id.to_string(), email, 1, &session_id.to_string())
        .expect("issue jwt");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO console_sessions (session_id, user_id, expires_at) \
         VALUES ($1, $2, to_timestamp($3::bigint))",
        vec![session_id.into(), user_id.into(), issued.expires_at.into()],
    ))
    .await
    .expect("insert console_session");

    (user_id, issued.access, session_id)
}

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

fn build_test_ec_p256_cert_pem(pub_key: &[u8]) -> String {
    let version = der_tlv(0xa0, &der_tlv(0x02, &[0x02]));
    let serial = der_tlv(0x02, &[0x01]);
    let sig_alg = der_tlv(0x30, &der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]));
    let empty_name = der_tlv(0x30, &[]);
    let validity = der_tlv(0x30, &[]);
    let mut spki_alg_inner = der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
    spki_alg_inner.extend_from_slice(&der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]));
    let spki_alg = der_tlv(0x30, &spki_alg_inner);
    let mut bit_content = vec![0x00];
    bit_content.extend_from_slice(pub_key);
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
    let b64 = general_purpose::STANDARD.encode(der_tlv(0x30, &cert_inner));
    format!("-----BEGIN CERTIFICATE-----\n{b64}\n-----END CERTIFICATE-----")
}

#[derive(FromQueryResult)]
struct CountRow {
    total: i64,
}

async fn count(db: &DatabaseConnection, sql: &str, values: Vec<sea_orm::Value>) -> i64 {
    CountRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .one(db)
        .await
        .expect("count")
        .map_or(0, |r| r.total)
}

#[tokio::test]
async fn stage4_enterprise_end_to_end() {
    let Some(scratch) = Scratch::connect("enterprise").await else {
        return;
    };
    let db = &scratch.db;
    let state = app_state(db.clone());
    let router = build_stage4_router(state);

    // Seed workspace, owner, and regular member
    let (owner_id, owner_token, _) = seed_user_and_token(db, "owner@acme.test", "Owner Admin").await;
    let (member_id, member_token, _) = seed_user_and_token(db, "member@acme.test", "Alice Member").await;
    let ws_id = Uuid::new_v4();
    let ws_slug = "acme-global";
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces (id, slug, name, created_by, created_at, updated_at) \
         VALUES ($1, $2, 'Acme Global', $3, now(), now())",
        vec![ws_id.into(), ws_slug.into(), owner_id.into()],
    ))
    .await
    .expect("workspace");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role, created_at) \
         VALUES ($1, $2, 'owner', now()), ($1, $3, 'member', now())",
        vec![ws_id.into(), owner_id.into(), member_id.into()],
    ))
    .await
    .expect("members");

    // -----------------------------------------------------------------------
    // 1. Multi-Timezone (IANA)
    // -----------------------------------------------------------------------
    let (st, body) = send_json(
        &router,
        Method::GET,
        "/api/v1/users/me/timezone",
        Some(&member_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["timezone"], "UTC");

    for valid_tz in ["Asia/Shanghai", "Europe/Berlin", "UTC"] {
        let (st, body) = send_json(
            &router,
            Method::PATCH,
            "/api/v1/users/me/timezone",
            Some(&member_token),
            Some(json!({ "timezone": valid_tz })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{valid_tz}: {body}");
        assert_eq!(body["data"]["timezone"], valid_tz);
    }

    let (st, _) = send_json(
        &router,
        Method::PATCH,
        "/api/v1/users/me/timezone",
        Some(&member_token),
        Some(json!({ "timezone": "Mars/Olympus" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Workspace global settings: member can GET, cannot PATCH; owner can PATCH
    let ws_global_url = format!("/api/v1/workspaces/{ws_id}/settings/global");
    let (st, body) = send_json(&router, Method::GET, &ws_global_url, Some(&member_token), None).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["default_timezone"], "UTC");
    assert_eq!(body["data"]["base_currency"], "USD");
    assert_eq!(body["data"]["currency_mode"], "fixed");

    let (st, _) = send_json(
        &router,
        Method::PATCH,
        &ws_global_url,
        Some(&member_token),
        Some(json!({ "default_timezone": "Asia/Shanghai" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, body) = send_json(
        &router,
        Method::PATCH,
        &ws_global_url,
        Some(&owner_token),
        Some(json!({
            "default_timezone": "Europe/Berlin",
            "base_currency": "USD",
            "currency_mode": "dynamic"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["default_timezone"], "Europe/Berlin");
    assert_eq!(body["data"]["currency_mode"], "dynamic");

    // -----------------------------------------------------------------------
    // 2. Multi-Currency & FX Snapshots + Cross-Currency Aggregation Guard
    // -----------------------------------------------------------------------
    assert_eq!(minor_unit_precision("JPY").unwrap(), 0);
    assert_eq!(minor_unit_precision("USD").unwrap(), 2);
    assert_eq!(minor_unit_precision("KWD").unwrap(), 3);

    let fx_url = format!("/api/v1/workspaces/{ws_id}/exchange-rates");
    let (st, body) = send_json(
        &router,
        Method::PUT,
        &fx_url,
        Some(&owner_token),
        Some(json!({ "base_currency": "USD", "quote_currency": "JPY", "rate": "150.50000000" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, body) = send_json(
        &router,
        Method::PUT,
        &fx_url,
        Some(&owner_token),
        Some(json!({ "base_currency": "EUR", "quote_currency": "USD", "rate": 1.10 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let eur_rate_id = body["data"]["id"].as_str().unwrap().to_string();

    let (st, body) = send_json(
        &router,
        Method::PUT,
        &fx_url,
        Some(&owner_token),
        Some(json!({ "base_currency": "USD", "quote_currency": "KWD", "rate": "0.3075" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    let rates = load_workspace_fx_rates(db, ws_id).await.unwrap();
    assert_eq!(
        convert_amount(Decimal::from_str("10").unwrap(), "USD", "JPY", &rates).unwrap(),
        Decimal::from_str("1505").unwrap()
    );
    assert_eq!(
        convert_amount(Decimal::from_str("100").unwrap(), "USD", "KWD", &rates).unwrap(),
        Decimal::from_str("30.750").unwrap()
    );
    let agg = aggregate_in_base_currency(
        &[
            (Decimal::from_str("100.00").unwrap(), "USD"),
            (Decimal::from_str("50.00").unwrap(), "EUR"),
            (Decimal::from_str("1505").unwrap(), "JPY"),
        ],
        "USD",
        &rates,
    )
    .unwrap();
    assert_eq!(agg, Decimal::from_str("165.00").unwrap());

    // Delete EUR->USD rate and verify cross-currency aggregation refuses!
    let (st, _) = send_json(
        &router,
        Method::DELETE,
        &format!("{fx_url}/{eur_rate_id}"),
        Some(&owner_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let updated_rates = load_workspace_fx_rates(db, ws_id).await.unwrap();
    assert!(
        aggregate_in_base_currency(
            &[
                (Decimal::from_str("100.00").unwrap(), "USD"),
                (Decimal::from_str("50.00").unwrap(), "EUR"),
            ],
            "USD",
            &updated_rates,
        )
        .is_err(),
        "must refuse cross-currency aggregation when FX rate snapshot is missing"
    );

    // -----------------------------------------------------------------------
    // 3. Enterprise SSO (HTTPS validation, SAML X.509, Replay Rejection, Instant Deprovision)
    // -----------------------------------------------------------------------
    let sso_admin_url = format!("/api/v1/workspaces/{ws_id}/sso/providers");
    // Reject non-HTTPS / SSRF URLs
    for bad_url in [
        "http://idp.example.com",
        "javascript:alert(1)",
        "https://127.0.0.1/idp",
        "https://169.254.169.254/latest/meta-data",
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            &sso_admin_url,
            Some(&owner_token),
            Some(json!({
                "protocol": "oidc",
                "slug": "bad-oidc",
                "display_name": "Bad OIDC",
                "issuer_url": bad_url,
                "client_id": "cid",
                "jwks_uri": "https://idp.example.com/.well-known/jwks.json",
                "allowed_domains": ["acme.example.com"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "must reject {bad_url}");
    }

    // Create a real SAML 2.0 provider with an ephemeral ECDSA P-256 X.509 cert
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let idp_key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let cert_pem = build_test_ec_p256_cert_pem(idp_key.public_key().as_ref());

    let (st, body) = send_json(
        &router,
        Method::POST,
        &sso_admin_url,
        Some(&owner_token),
        Some(json!({
            "protocol": "saml",
            "slug": "okta-saml",
            "display_name": "Okta Enterprise SAML",
            "issuer_url": "https://idp.acme.example.com/saml",
            "saml_idp_entity_id": "https://idp.acme.example.com/saml",
            "saml_sso_url": "https://idp.acme.example.com/sso/saml",
            "saml_idp_cert_pem": cert_pem,
            "allowed_domains": ["acme.example.com"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let provider_id = body["data"]["id"].as_str().unwrap().to_string();

    // Public discovery hides certificate details
    let (st, disc) = send_json(
        &router,
        Method::GET,
        &format!("/api/v1/sso/workspaces/{ws_slug}/providers"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{disc}");
    assert_eq!(disc["data"]["items"].as_array().unwrap().len(), 1);
    assert!(disc["data"]["items"][0].get("saml_idp_cert_pem").is_none());

    // Start SSO login -> creates single-use sso_auth_states (no secrets leaked in response)
    let (st, start_body) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{provider_id}/start"),
        None,
        Some(json!({ "redirect_to": "/workspace/acme-global" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{start_body}");
    assert!(start_body["data"].get("pkce_verifier").is_none());
    assert!(start_body["data"].get("nonce").is_none());
    let sso_state = start_body["data"]["state"].as_str().unwrap().to_string();
    let req_id: String = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authn_request_id FROM sso_auth_states WHERE state = $1",
            vec![sso_state.clone().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "authn_request_id")
        .unwrap();

    // Build Exclusive-C14N signed SAML 2.0 assertion bound to authn_request_id
    let saml_b64 = build_signed_saml_response_b64(
        &idp_key,
        &rng,
        "_a1",
        "https://idp.acme.example.com/saml",
        "ext-sso-user-99",
        "sso.user@acme.example.com",
        "SSO Enterprise User",
        &req_id,
        None,
        "",
    );

    // Callback succeeds and mints real console session + JWT!
    let (st, cb_body) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{provider_id}/callback"),
        None,
        Some(json!({ "state": sso_state, "saml_response": saml_b64 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cb_body}");
    let sso_user_id = Uuid::parse_str(cb_body["data"]["user"]["id"].as_str().unwrap()).unwrap();
    let sso_jwt = cb_body["data"]["tokens"]["access_token"].as_str().unwrap().to_string();

    // Replaying the same single-use state MUST be rejected!
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{provider_id}/callback"),
        None,
        Some(json!({ "state": sso_state, "saml_response": saml_b64 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "replayed SSO state must fail");

    // Issued SSO JWT works immediately on authenticated endpoints
    let (st, _) = send_json(&router, Method::GET, "/api/v1/users/me/timezone", Some(&sso_jwt), None).await;
    assert_eq!(st, StatusCode::OK);

    // Instant Deprovision revokes all console_sessions & bumps session_version!
    let (st, dep_body) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_id}/sso/deprovision/{sso_user_id}"),
        Some(&owner_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{dep_body}");
    assert!(dep_body["data"]["sessions_revoked"].as_u64().unwrap() >= 1);
    assert_eq!(dep_body["data"]["session_version"], 1);
    assert_eq!(dep_body["data"]["membership_removed"], true);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS total FROM console_sessions WHERE user_id = $1 AND revoked_at IS NULL",
            vec![sso_user_id.into()],
        )
        .await,
        0
    );

    // Presenting the old SSO JWT immediately fails with 401!
    let (st, _) = send_json(&router, Method::GET, "/api/v1/users/me/timezone", Some(&sso_jwt), None).await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "deprovisioned JWT must be rejected immediately"
    );

    // -----------------------------------------------------------------------
    // 4. GDPR Export (zero secret leakage) & Cryptographic Erasure
    // -----------------------------------------------------------------------
    let project_id = Uuid::new_v4();
    let form_id = Uuid::new_v4();
    let record_id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO projects (id, workspace_id, key, name, description, created_by, created_at, updated_at) \
         VALUES ($1, $2, 'GDPR', 'GDPR Project', '', $3, now(), now())",
        vec![project_id.into(), ws_id.into(), owner_id.into()],
    ))
    .await
    .expect("project");

    let form_schema = json!({
        "version": 2,
        "fields": [
            { "id": "f_public", "key": "display_note", "type": "text" },
            { "id": "f_secret", "key": "bank_secret", "type": "secret" }
        ]
    });
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO project_forms (id, workspace_id, project_id, key, name, schema, created_by, created_at, updated_at) \
         VALUES ($1, $2, $3, 'kyc', 'KYC Form', $4, $5, now(), now())",
        vec![form_id.into(), ws_id.into(), project_id.into(), form_schema.into(), owner_id.into()],
    ))
    .await
    .expect("project_form");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO form_records (id, workspace_id, project_id, form_id, title, values, source, created_by, updated_by, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 'Alice KYC', $5, $6, $7, $7, now(), now())",
        vec![
            record_id.into(),
            ws_id.into(),
            project_id.into(),
            form_id.into(),
            json!({ "display_note": "Verified customer", "bank_secret": "TOP_SECRET_MARKER" }).into(),
            json!({ "submitted_from": "alice@device" }).into(),
            member_id.into(),
        ],
    ))
    .await
    .expect("form_record");

    // Seed an encrypted form_record_secrets envelope for member's record
    let nonce = vec![0x11u8; 12];
    let ciphertext = vec![0x22u8; 32];
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO form_record_secrets \
             (record_id, field_id, workspace_id, form_id, key_id, nonce, ciphertext, updated_by, updated_kind) \
         VALUES ($1, 'f_secret', $2, $3, 'k1', $4, $5, $6, 'user')",
        vec![
            record_id.into(),
            ws_id.into(),
            form_id.into(),
            nonce.into(),
            ciphertext.into(),
            member_id.into(),
        ],
    ))
    .await
    .expect("form_record_secrets");

    // GDPR Export (member self-export)
    let (st, exp_body) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_id}/gdpr/export"),
        Some(&member_token),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exp_body}");
    assert_eq!(exp_body["data"]["status"], "completed");
    let serialized_export = exp_body["data"]["export_payload"].to_string();
    assert!(
        !serialized_export.contains("TOP_SECRET_MARKER"),
        "secret leaked in GDPR export!"
    );
    assert!(
        !serialized_export.contains("hash_not_for_export"),
        "password_hash leaked in GDPR export!"
    );
    assert_eq!(
        exp_body["data"]["export_payload"]["form_records_owned"][0]["values"]["bank_secret"],
        REDACTED_SECRET_SENTINEL
    );
    assert_eq!(
        exp_body["data"]["export_payload"]["form_records_owned"][0]["values"]["display_note"],
        "Verified customer"
    );

    // GDPR Erasure (admin erases member)
    let (st, erase_body) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_id}/gdpr/erasure"),
        Some(&owner_token),
        Some(json!({ "subject_user_id": member_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{erase_body}");
    assert_eq!(erase_body["data"]["status"], "completed");
    assert_eq!(erase_body["data"]["summary"]["secrets_cleared"], 1);
    assert_eq!(erase_body["data"]["summary"]["user_anonymized"], true);

    // Verify PII anonymized & account deactivated
    let user_row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT name, email, is_active, session_version FROM users WHERE id = $1",
            vec![member_id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(user_row.try_get::<String>("", "name").unwrap(), "Erased User");
    assert_eq!(
        user_row.try_get::<String>("", "email").unwrap(),
        format!("erased-{member_id}@erased.invalid")
    );
    assert!(!user_row.try_get::<bool>("", "is_active").unwrap());
    assert_eq!(user_row.try_get::<i64>("", "session_version").unwrap(), 2);

    // Verify console_sessions revoked & member JWT immediately rejected
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS total FROM console_sessions WHERE user_id = $1 AND revoked_at IS NULL",
            vec![member_id.into()],
        )
        .await,
        0
    );
    let (st, _) = send_json(
        &router,
        Method::GET,
        "/api/v1/users/me/timezone",
        Some(&member_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Verify form_record_secrets cleared & audited with event='cleared' and reason='gdpr_erasure'
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS total FROM form_record_secrets WHERE record_id = $1",
            vec![record_id.into()],
        )
        .await,
        0
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS total FROM form_secret_audit \
             WHERE record_id = $1 AND event = 'cleared' AND detail->>'reason' = 'gdpr_erasure'",
            vec![record_id.into()],
        )
        .await,
        1
    );

    // GDPR request history lists both export and erasure receipts, AND prior export_payload was scrubbed!
    let (st, list_body) = send_json(
        &router,
        Method::GET,
        &format!("/api/v1/workspaces/{ws_id}/gdpr/requests"),
        Some(&owner_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list_body}");
    let gdpr_items = list_body["data"]["items"].as_array().unwrap();
    assert_eq!(gdpr_items.len(), 2);
    for item in gdpr_items {
        assert!(
            item["export_payload"].is_null(),
            "prior GDPR export_payload must be cleared after erasure: {item}"
        );
    }

    scratch.close().await;
}

#[allow(clippy::too_many_arguments)]
fn build_signed_saml_response_b64(
    idp_key: &EcdsaKeyPair,
    rng: &SystemRandom,
    assertion_id: &str,
    issuer: &str,
    name_id: &str,
    email: &str,
    display_name: &str,
    in_response_to: &str,
    audience: Option<&str>,
    extra_in_response: &str,
) -> String {
    let now = Timestamp::now().unix_timestamp();
    let nb = Timestamp::from_unix_timestamp(now - 30, 0).unwrap().to_rfc3339();
    let noa = Timestamp::from_unix_timestamp(now + 300, 0).unwrap().to_rfc3339();
    let aud_block = audience.map_or_else(String::new, |aud| {
        format!("<saml:AudienceRestriction><saml:Audience>{aud}</saml:Audience></saml:AudienceRestriction>")
    });
    let unsigned_assertion = format!(
        "<saml:Assertion xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"{assertion_id}\">\
         <saml:Issuer>{issuer}</saml:Issuer>\
         <saml:Subject><saml:NameID>{name_id}</saml:NameID>\
         <saml:SubjectConfirmation Method=\"urn:oasis:names:tc:SAML:2.0:cm:bearer\">\
         <saml:SubjectConfirmationData InResponseTo=\"{in_response_to}\"></saml:SubjectConfirmationData>\
         </saml:SubjectConfirmation></saml:Subject>\
         <saml:Conditions NotBefore=\"{nb}\" NotOnOrAfter=\"{noa}\">{aud_block}</saml:Conditions>\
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
    let sig_b64 = general_purpose::STANDARD.encode(idp_key.sign(rng, canon_signed_info.as_bytes()).unwrap().as_ref());
    let signed_assertion = unsigned_assertion.replacen(
        "</saml:Assertion>",
        &format!(
            "<ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{signed_info_raw}\
             <ds:SignatureValue>{sig_b64}</ds:SignatureValue></ds:Signature></saml:Assertion>"
        ),
        1,
    );
    let resp = format!(
        "<samlp:Response xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" \
         xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" \
         xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" ID=\"_r_{assertion_id}\" InResponseTo=\"{in_response_to}\">\
         <samlp:Status><samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"/></samlp:Status>\
         {extra_in_response}{signed_assertion}</samlp:Response>"
    );
    general_purpose::STANDARD.encode(resp.as_bytes())
}

async fn seed_user_with_role_and_password(
    db: &DatabaseConnection,
    email: &str,
    name: &str,
    role: &str,
    password: &str,
) -> (Uuid, String, Uuid) {
    let user_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();
    let hash = bcrypt::hash(password, 4).expect("bcrypt hash");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, password_hash, name, role, is_active, session_version, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, true, 1, now(), now())",
        vec![user_id.into(), email.into(), hash.into(), name.into(), role.into()],
    ))
    .await
    .expect("insert user");

    let jwt = JwtManager::new(TEST_JWT_SECRET, 3600, 7200);
    let issued = jwt
        .issue_console_session(&user_id.to_string(), email, 1, &session_id.to_string())
        .expect("issue jwt");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO console_sessions (session_id, user_id, expires_at) \
         VALUES ($1, $2, to_timestamp($3::bigint))",
        vec![session_id.into(), user_id.into(), issued.expires_at.into()],
    ))
    .await
    .expect("insert console_session");

    (user_id, issued.access, session_id)
}

#[tokio::test]
async fn stage4_security_hardening_regressions() {
    let Some(scratch) = Scratch::connect("sec_hardening").await else {
        return;
    };
    let db = &scratch.db;
    let state = app_state(db.clone());
    let router = build_stage4_router(state);

    // Seed: global instance admin, victim user in Workspace B, and attacker in Workspace A
    let (admin_id, admin_token, _) =
        seed_user_with_role_and_password(db, "root@corp.test", "Global Admin", "admin", "AdminPass123!").await;
    let (victim_id, victim_token, _) =
        seed_user_with_role_and_password(db, "victim@corp.test", "Victim User", "user", "VictimPass123!").await;
    let (attacker_id, attacker_token, _) =
        seed_user_with_role_and_password(db, "attacker@evil.test", "Attacker", "user", "AttackerPass123!").await;

    let ws_a = Uuid::new_v4();
    let ws_b = Uuid::new_v4();
    for (ws_id, slug, name, creator) in [
        (ws_a, "attacker-ws", "Attacker WS", attacker_id),
        (ws_b, "victim-ws", "Victim WS", admin_id),
    ] {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO workspaces (id, slug, name, created_by, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, now(), now())",
            vec![ws_id.into(), slug.into(), name.into(), creator.into()],
        ))
        .await
        .unwrap();
    }
    // Attacker owns ws_a AND adds victim + admin into ws_a (simulating POST /workspaces/{ws}/members)!
    // Victim belongs to ws_b (owned by admin).
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role, created_at) VALUES \
         ($1, $2, 'owner', now()), \
         ($1, $3, 'member', now()), \
         ($1, $4, 'member', now()), \
         ($5, $4, 'owner', now()), \
         ($5, $3, 'member', now())",
        vec![
            ws_a.into(),
            attacker_id.into(),
            victim_id.into(),
            admin_id.into(),
            ws_b.into(),
        ],
    ))
    .await
    .unwrap();

    // -----------------------------------------------------------------------
    // 1. Finding #2: Empty allowed_domains rejected; non-admin verify_domains rejected;
    //    self-created workspace SSO provider CANNOT take over global admin or existing victim!
    // -----------------------------------------------------------------------
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let idp_key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let cert_pem = build_test_ec_p256_cert_pem(idp_key.public_key().as_ref());

    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/sso/providers"),
        Some(&attacker_token),
        Some(json!({
            "protocol": "saml",
            "slug": "empty-domains",
            "display_name": "No Domains",
            "issuer_url": "https://idp.evil.example.com/saml",
            "saml_idp_entity_id": "https://idp.evil.example.com/saml",
            "saml_sso_url": "https://idp.evil.example.com/sso",
            "saml_idp_cert_pem": cert_pem,
            "allowed_domains": []
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "empty allowed_domains must be rejected");

    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/sso/providers"),
        Some(&attacker_token),
        Some(json!({
            "protocol": "saml",
            "slug": "attacker-verify",
            "display_name": "Attacker Verify",
            "issuer_url": "https://idp.evil.example.com/saml",
            "saml_idp_entity_id": "https://idp.evil.example.com/saml",
            "saml_sso_url": "https://idp.evil.example.com/sso",
            "saml_idp_cert_pem": cert_pem,
            "allowed_domains": ["corp.test"],
            "verify_domains": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "non-admin verify_domains must be forbidden");

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/sso/providers"),
        Some(&attacker_token),
        Some(json!({
            "protocol": "saml",
            "slug": "attacker-saml",
            "display_name": "Attacker SAML",
            "issuer_url": "https://idp.evil.example.com/saml",
            "saml_idp_entity_id": "https://idp.evil.example.com/saml",
            "saml_sso_url": "https://idp.evil.example.com/sso",
            "saml_idp_cert_pem": cert_pem,
            "allowed_domains": ["corp.test"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let attacker_provider_id = body["data"]["id"].as_str().unwrap().to_string();

    // Finding #10: redirect_to with tab character MUST be rejected on /start
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{attacker_provider_id}/start"),
        None,
        Some(json!({ "redirect_to": "/\t/evil.example" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "tab in redirect_to must be rejected");

    // Attempt takeover of global instance admin AND existing victim via attacker's unverified SAML provider
    for (target_email, aid) in [
        ("root@corp.test", "_takeover_admin"),
        ("victim@corp.test", "_takeover_victim"),
    ] {
        let (st, start_b) = send_json(
            &router,
            Method::POST,
            &format!("/api/v1/sso/{attacker_provider_id}/start"),
            None,
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{start_b}");
        let st_tok = start_b["data"]["state"].as_str().unwrap().to_string();
        let req_id: String = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT authn_request_id FROM sso_auth_states WHERE state = $1",
                vec![st_tok.clone().into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "authn_request_id")
            .unwrap();
        let saml_b64 = build_signed_saml_response_b64(
            &idp_key,
            &rng,
            aid,
            "https://idp.evil.example.com/saml",
            &format!("ext-{aid}"),
            target_email,
            "Spoofed",
            &req_id,
            None,
            "",
        );
        let (st, cb_b) = send_json(
            &router,
            Method::POST,
            &format!("/api/v1/sso/{attacker_provider_id}/callback"),
            None,
            Some(json!({ "state": st_tok, "saml_response": saml_b64 })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "cross-tenant SSO takeover of {target_email} must be blocked: {cb_b}"
        );
    }

    // -----------------------------------------------------------------------
    // 2. Finding #1: SAML XSW + Assertion Replay Rejection
    // -----------------------------------------------------------------------
    let (st, s1) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{attacker_provider_id}/start"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{s1}");
    let state1 = s1["data"]["state"].as_str().unwrap().to_string();
    let req_id1: String = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authn_request_id FROM sso_auth_states WHERE state = $1",
            vec![state1.clone().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "authn_request_id")
        .unwrap();

    // XSW with second Assertion inside Extensions MUST be rejected!
    let xsw_b64 = build_signed_saml_response_b64(
        &idp_key,
        &rng,
        "_xsw1",
        "https://idp.evil.example.com/saml",
        "fresh-user-1",
        "fresh1@corp.test",
        "Fresh",
        &req_id1,
        None,
        "<samlp:Extensions><saml:Assertion ID=\"_fake\"><saml:Subject><saml:NameID>admin</saml:NameID></saml:Subject></saml:Assertion></samlp:Extensions>",
    );
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{attacker_provider_id}/callback"),
        None,
        Some(json!({ "state": state1, "saml_response": xsw_b64 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "SAML XSW dual-assertion must fail");

    // Valid fresh login consumes assertion ID `_replay_once`, then replaying same assertion ID
    // against a brand-new /start state MUST be rejected!
    let (st, s2) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{attacker_provider_id}/start"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let state2 = s2["data"]["state"].as_str().unwrap().to_string();
    let req_id2: String = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authn_request_id FROM sso_auth_states WHERE state = $1",
            vec![state2.clone().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "authn_request_id")
        .unwrap();
    let valid_saml_b64 = build_signed_saml_response_b64(
        &idp_key,
        &rng,
        "_replay_once",
        "https://idp.evil.example.com/saml",
        "fresh-user-2",
        "fresh2@corp.test",
        "Fresh Two",
        &req_id2,
        None,
        "",
    );
    let (st, ok_b) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{attacker_provider_id}/callback"),
        None,
        Some(json!({ "state": state2, "saml_response": valid_saml_b64 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok_b}");

    // Fresh /start state with same assertion ID `_replay_once` (even re-signed for new InResponseTo!)
    let (st, s3) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{attacker_provider_id}/start"),
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let state3 = s3["data"]["state"].as_str().unwrap().to_string();
    let req_id3: String = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authn_request_id FROM sso_auth_states WHERE state = $1",
            vec![state3.clone().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "authn_request_id")
        .unwrap();
    let replayed_id_saml_b64 = build_signed_saml_response_b64(
        &idp_key,
        &rng,
        "_replay_once",
        "https://idp.evil.example.com/saml",
        "fresh-user-2",
        "fresh2@corp.test",
        "Fresh Two",
        &req_id3,
        None,
        "",
    );
    let (st, rep_b) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{attacker_provider_id}/callback"),
        None,
        Some(json!({ "state": state3, "saml_response": replayed_id_saml_b64 })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "replayed SAML assertion ID must be rejected even with fresh state: {rep_b}"
    );

    // -----------------------------------------------------------------------
    // 3. Finding #3 & #5: Cross-Tenant Deprovision, GDPR Erasure, & Notification Export Isolation
    // -----------------------------------------------------------------------
    // Seed a notification for victim in ws_b with related_project_id IS NULL!
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO notifications (id, user_id, workspace_id, type, kind, payload, title, content, is_read) \
         VALUES ($1, $2, $3, 'system', 'system', '{}'::jsonb, 'WS_B_SECRET_TITLE', 'WS_B_CONFIDENTIAL', false)",
        vec![Uuid::new_v4().into(), victim_id.into(), ws_b.into()],
    ))
    .await
    .unwrap();

    // Attacker exports victim from ws_a -> MUST NOT see ws_b's notification!
    let (st, exp_a) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/gdpr/export"),
        Some(&attacker_token),
        Some(json!({ "subject_user_id": victim_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exp_a}");
    let exp_a_str = exp_a["data"]["export_payload"].to_string();
    assert!(
        !exp_a_str.contains("WS_B_SECRET_TITLE") && !exp_a_str.contains("WS_B_CONFIDENTIAL"),
        "cross-workspace notification leaked into ws_a GDPR export!"
    );

    // Attacker tries to deprovision global instance admin from ws_a -> MUST be 403 Forbidden!
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/sso/deprovision/{admin_id}"),
        Some(&attacker_token),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "workspace admin must not deprovision global instance admin"
    );

    // Attacker tries to GDPR-erase global instance admin from ws_a -> MUST be 403 Forbidden!
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/gdpr/erasure"),
        Some(&attacker_token),
        Some(json!({ "subject_user_id": admin_id })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "workspace admin must not GDPR-erase global instance admin"
    );

    // Attacker deprovisions multi-workspace victim from ws_a -> workspace-only!
    // Victim's global sessions, session_version, and ws_b membership MUST remain intact!
    let (st, dep_a) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/sso/deprovision/{victim_id}"),
        Some(&attacker_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{dep_a}");
    assert_eq!(dep_a["data"]["global_sessions_revoked"], false);
    assert_eq!(dep_a["data"]["sessions_revoked"], 0);
    assert_eq!(dep_a["data"]["session_version"], 1);
    let (st, _) = send_json(
        &router,
        Method::GET,
        "/api/v1/users/me/timezone",
        Some(&victim_token),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "victim session must remain active across workspaces"
    );

    // Re-add victim to ws_a and run GDPR erasure from ws_a -> workspace-scoped ONLY!
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role, created_at) VALUES ($1, $2, 'member', now())",
        vec![ws_a.into(), victim_id.into()],
    ))
    .await
    .unwrap();
    let (st, erase_a) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_a}/gdpr/erasure"),
        Some(&attacker_token),
        Some(json!({ "subject_user_id": victim_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{erase_a}");
    assert_eq!(erase_a["data"]["summary"]["erasure_scope"], "workspace");
    assert_eq!(erase_a["data"]["summary"]["user_anonymized"], false);
    assert_eq!(erase_a["data"]["summary"]["sessions_revoked"], 0);
    assert!(
        erase_a["data"]["summary"]["export_payloads_cleared"].as_u64().unwrap() >= 1,
        "ws_a prior export payload must be cleared"
    );

    // Victim's global account, JWT, ws_b membership, and ws_b notification are completely untouched!
    let (st, _) = send_json(
        &router,
        Method::GET,
        "/api/v1/users/me/timezone",
        Some(&victim_token),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "victim JWT must remain valid after cross-tenant ws_a erasure"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS total FROM notifications WHERE user_id = $1 AND workspace_id = $2",
            vec![victim_id.into(), ws_b.into()],
        )
        .await,
        1,
        "ws_b notification must not be deleted by ws_a erasure"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS total FROM workspace_members WHERE user_id = $1 AND workspace_id = $2",
            vec![victim_id.into(), ws_b.into()],
        )
        .await,
        1
    );

    // -----------------------------------------------------------------------
    // 4. Finding #4 TTL prune: old completed GDPR export_payloads (>7 days) get scrubbed
    // -----------------------------------------------------------------------
    let old_export_id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO gdpr_requests \
         (id, workspace_id, subject_user_id, requested_by, request_kind, status, export_payload, completed_at) \
         VALUES ($1, $2, $3, $3, 'export', 'completed', '{\"pii\":\"stale\"}'::jsonb, now() - interval '8 days')",
        vec![old_export_id.into(), ws_b.into(), victim_id.into()],
    ))
    .await
    .unwrap();
    let pruned = prune_expired_gdpr_exports(db).await.unwrap();
    assert_eq!(pruned, 1);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*)::bigint AS total FROM gdpr_requests WHERE id = $1 AND export_payload IS NOT NULL",
            vec![old_export_id.into()],
        )
        .await,
        0
    );

    // -----------------------------------------------------------------------
    // 5. Finding #6 & #7: OIDC server-side PKCE + Verified-domain enforce_sso blocks password login
    // -----------------------------------------------------------------------
    let (st, oidc_body) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{ws_b}/sso/providers"),
        Some(&admin_token),
        Some(json!({
            "protocol": "oidc",
            "slug": "corp-oidc",
            "display_name": "Corp OIDC",
            "enforce_sso": true,
            "issuer_url": "https://idp.corp.example.com",
            "client_id": "sv-corp",
            "jwks_uri": "https://idp.corp.example.com/.well-known/jwks.json",
            "token_endpoint": "https://idp.corp.example.com/oauth2/token",
            "allowed_domains": ["corp.test"],
            "verify_domains": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{oidc_body}");
    assert_eq!(oidc_body["data"]["verified_domains"], json!(["corp.test"]));
    let oidc_provider_id = oidc_body["data"]["id"].as_str().unwrap().to_string();

    // Finding #6: OIDC /start returns redirect_uri in authorization_url and NEVER exposes pkce_verifier/nonce
    let (st, oidc_start) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{oidc_provider_id}/start"),
        None,
        Some(json!({ "redirect_uri": "https://console.corp.example.com/auth/sso/callback" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{oidc_start}");
    assert!(oidc_start["data"].get("pkce_verifier").is_none());
    assert!(oidc_start["data"].get("nonce").is_none());
    let auth_url = oidc_start["data"]["authorization_url"].as_str().unwrap();
    assert!(auth_url.contains("redirect_uri=https%3A%2F%2Fconsole.corp.example.com%2Fauth%2Fsso%2Fcallback"));
    let oidc_state = oidc_start["data"]["state"].as_str().unwrap().to_string();

    // Raw client-supplied id_token / pkce_verifier MUST be rejected (unknown fields denied)
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/sso/{oidc_provider_id}/callback"),
        None,
        Some(json!({
            "state": oidc_state,
            "pkce_verifier": "client-supplied",
            "id_token": "raw-client-jwt"
        })),
    )
    .await;
    assert!(
        st == StatusCode::BAD_REQUEST || st == StatusCode::UNPROCESSABLE_ENTITY,
        "client-supplied id_token/pkce_verifier must be rejected, got {st}"
    );

    // Finding #7: enforce_sso blocks password login for regular member `victim@corp.test` (403 Forbidden),
    // while allowing global instance admin `root@corp.test` break-glass access!
    let (st, login_victim) = send_json(
        &router,
        Method::POST,
        "/api/v1/auth/login",
        None,
        Some(json!({ "email": "victim@corp.test", "password": "VictimPass123!" })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "enforce_sso must block password login for verified-domain member: {login_victim}"
    );

    let (st, login_admin) = send_json(
        &router,
        Method::POST,
        "/api/v1/auth/login",
        None,
        Some(json!({ "email": "root@corp.test", "password": "AdminPass123!" })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "global instance admin retains break-glass password login: {login_admin}"
    );

    // -----------------------------------------------------------------------
    // 6. Finding #9: Public SSO endpoints enforce rate limiting (429 Too Many Requests)
    // -----------------------------------------------------------------------
    let mut saw_rate_limited = false;
    for _ in 0..25 {
        let (st, _) = send_json(
            &router,
            Method::POST,
            &format!("/api/v1/sso/{attacker_provider_id}/start"),
            None,
            Some(json!({})),
        )
        .await;
        if st == StatusCode::TOO_MANY_REQUESTS {
            saw_rate_limited = true;
            break;
        }
    }
    assert!(
        saw_rate_limited,
        "public SSO /start endpoint must enforce rate limiting"
    );

    scratch.close().await;
}
