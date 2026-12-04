//! End-to-end `PostgreSQL` integration tests for Stage 3:
//! (A) Ramflux Interactive Card Closed Loop (`sylvode.delegated_event.v2`, secret stripping,
//!     HMAC-SHA256 `action_token`, `POST /api/v1/oauth/actions/execute`, replay protection via
//!     `oauth_action_receipts`), and
//! (B) AI 1-Sentence Atomic App Assembly (`sv.assembly.v1` propose, preflight, list, single-tx
//!     atomic commit, and 100% clean rollback on error).
//!
//! Skipped cleanly when `SYLVODE_TEST_DATABASE_URL` is not set.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::struct_field_names
)]

use std::collections::HashMap;
use std::sync::Arc;

use api::drafts::assembly::{ASSEMBLY_SCHEMA_V1, commit_assembly, list_assemblies, propose_assembly};
use api::middleware::bot_auth::bot_or_user_auth_middleware;
use api::oauth::{
    action_token::{ACTION_TOKEN_TTL_SECS, ActionTokenClaims, ActionTokenKey},
    router as oauth_router,
    scopes::{ProjectScope, Scope, ScopeSet},
    stream::envelope::{EventKind, FeedRow, GrantView, SPEC_V2, event_json_v2},
    tokens::{TokenKind, mint},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    middleware as axum_middleware,
    routing::{get, post},
};
use platform::{
    app::{AppState, FlowPermissionCacheSlot},
    auth::JwtManager,
    config::{AppConfig, OAuthConfig, Secret},
    timestamp::Timestamp,
};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";
const TEST_JWT_SECRET: &str = "stage3-integration-test-jwt-secret-0123456789abcdef";
const TEST_ISSUER: &str = "https://sv.stage3.test";

struct Scratch {
    db: DatabaseConnection,
    name: String,
    admin_url: String,
}

impl Scratch {
    async fn connect(label: &str) -> Option<Self> {
        let admin_url = std::env::var(TEST_DATABASE_URL_ENV).ok()?;
        let admin = Database::connect(&admin_url).await.expect("maintenance connection");
        let name = format!("sv_s3_{label}_{}", Uuid::new_v4().simple());
        admin
            .execute_unprepared(&format!("CREATE DATABASE \"{name}\""))
            .await
            .expect("scratch database");
        let (prefix, _) = admin_url.rsplit_once('/').expect("database url has a path");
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
        for file in files {
            db.execute_unprepared(&std::fs::read_to_string(&file).expect("migration"))
                .await
                .unwrap_or_else(|err| panic!("{}: {err}", file.display()));
        }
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
            app_name: "stage3-test".to_owned(),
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

fn build_stage3_router(state: AppState) -> Router {
    let oauth_cfg = Arc::new(OAuthConfig::with_defaults(TEST_ISSUER));
    let auth_state = state.clone();
    Router::new()
        .merge(oauth_router::routes_with(&auth_state, Some(&oauth_cfg)))
        .route(
            "/api/v1/workspaces/{workspace_id}/assemblies",
            get(list_assemblies).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/assemblies/propose",
            post(propose_assembly).route_layer(axum_middleware::from_fn_with_state(
                auth_state.clone(),
                bot_or_user_auth_middleware,
            )),
        )
        .route(
            "/api/v1/workspaces/{workspace_id}/assemblies/{draft_id}/commit",
            post(commit_assembly).route_layer(axum_middleware::from_fn_with_state(
                auth_state,
                bot_or_user_auth_middleware,
            )),
        )
        .with_state(state)
}

#[derive(FromQueryResult)]
struct CountRow {
    total: i64,
}

async fn count(db: &DatabaseConnection, sql: &str, values: Vec<sea_orm::Value>) -> i64 {
    CountRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .one(db)
        .await
        .expect("count query")
        .map_or(0, |r| r.total)
}

struct SeededTenant {
    user_id: Uuid,
    user_email: String,
    workspace_id: Uuid,
    project_id: Uuid,
}

async fn seed_tenant(db: &DatabaseConnection) -> SeededTenant {
    let user_id = Uuid::new_v4();
    let user_email = format!("s3-admin-{}@example.test", user_id.simple());
    let workspace_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, password_hash, name, role, is_active, session_version, entity_type) \
         VALUES ($1, $2, '!', 'Stage3 Admin', 'user', true, 0, 'human')",
        vec![user_id.into(), user_email.clone().into()],
    ))
    .await
    .expect("seed user");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces (id, name, slug) VALUES ($1, 'Stage3 Workspace', $2)",
        vec![workspace_id.into(), format!("s3-ws-{}", workspace_id.simple()).into()],
    ))
    .await
    .expect("seed workspace");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
        vec![workspace_id.into(), user_id.into()],
    ))
    .await
    .expect("seed member");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO projects (id, workspace_id, key, name, description) \
         VALUES ($1, $2, $3, 'Core Project', '')",
        vec![
            project_id.into(),
            workspace_id.into(),
            format!("S3{}", &project_id.simple().to_string()[..6])
                .to_ascii_uppercase()
                .into(),
        ],
    ))
    .await
    .expect("seed project");

    SeededTenant {
        user_id,
        user_email,
        workspace_id,
        project_id,
    }
}

async fn seed_oauth_token(db: &DatabaseConnection, tenant: &SeededTenant, scopes: &[&str]) -> (Uuid, String) {
    let grant_id = Uuid::new_v4();
    let token_id = Uuid::new_v4();
    let scope_vec: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO oauth_clients \
         (client_id, display_name, client_type, token_endpoint_auth_method, status, redirect_uris, allowed_scopes, allowed_resources) \
         VALUES ('ramflux', 'Ramflux', 'public', 'none', 'active', ARRAY['ramflux://cb']::text[], \
                 ARRAY['projects:read','work_items:read','work_items:write','forms:read','forms:write','forms:events',\
                       'notifications:read','notifications:write','tasks:read','approvals:read','approvals:write','offline_access']::text[], \
                 ARRAY['api','mcp']::text[]) \
         ON CONFLICT (client_id) DO NOTHING",
        vec![],
    ))
    .await
    .expect("seed oauth client");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO oauth_grants \
         (id, client_id, user_id, workspace_id, scopes, resources, project_mode, status, user_session_version, consented_at, expires_at) \
         VALUES ($1, 'ramflux', $2, $3, $4, ARRAY['api']::text[], 'all', 'active', 0, now(), now() + interval '30 days')",
        vec![
            grant_id.into(),
            tenant.user_id.into(),
            tenant.workspace_id.into(),
            scope_vec.clone().into(),
        ],
    ))
    .await
    .expect("seed oauth grant");

    let minted = mint(TokenKind::Access).expect("mint token");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO oauth_tokens (id, grant_id, kind, token_hash, client_id, resource, scopes, expires_at) \
         VALUES ($1, $2, 'access', $3, 'ramflux', 'api', $4, now() + interval '1 hour')",
        vec![
            token_id.into(),
            grant_id.into(),
            minted.hash.as_hex().to_owned().into(),
            scope_vec.into(),
        ],
    ))
    .await
    .expect("seed oauth token");

    (grant_id, minted.raw.expose().to_owned())
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    bearer: &str,
    idem_key: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = idem_key {
        builder = builder.header("idempotency-key", key);
    }
    let payload = body
        .map(|v| serde_json::to_vec(&v).expect("serialize"))
        .unwrap_or_default();
    let req = builder.body(Body::from(payload)).expect("request");
    let resp = router.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let json: Value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (status, json)
}

#[tokio::test]
async fn migration_0188_applies_cleanly_and_is_idempotent() {
    let Some(scratch) = Scratch::connect("mig0188").await else {
        return;
    };
    // Re-apply 0188 to prove full idempotency.
    let sql = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../migrations/0188_rf_v2_and_app_assembly.sql"
    ))
    .expect("read 0188");
    scratch
        .db
        .execute_unprepared(&sql)
        .await
        .expect("re-applying 0188 must be idempotent");

    let tenant = seed_tenant(&scratch.db).await;
    let draft_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO artefact_drafts \
             (id, workspace_id, project_id, kind, target, spec, author_kind, author_id, \
              validation, review_digest, status) \
             VALUES ($1, $2, NULL, 'app_assembly', '{}'::jsonb, '{}'::jsonb, 'user', $3, '{}'::jsonb, 'abc', 'committed')",
            vec![draft_id.into(), tenant.workspace_id.into(), tenant.user_id.into()],
        ))
        .await
        .expect("artefact_drafts accepts app_assembly + NULL project_id + committed status");

    scratch.close().await;
}

#[tokio::test]
async fn delegated_event_v2_and_oauth_action_execute_closed_loop() {
    let Some(scratch) = Scratch::connect("rf_v2").await else {
        return;
    };
    let tenant = seed_tenant(&scratch.db).await;
    let (grant_id, access_token) = seed_oauth_token(
        &scratch.db,
        &tenant,
        &["approvals:read", "approvals:write", "forms:events", "forms:write"],
    )
    .await;
    let (_read_only_grant, read_only_token) =
        seed_oauth_token(&scratch.db, &tenant, &["approvals:read", "forms:read"]).await;

    // Seed a pending draft and a form record.
    let draft_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO artefact_drafts \
             (id, workspace_id, project_id, kind, target, spec, author_kind, author_id, \
              validation, review_digest, status) \
             VALUES ($1, $2, NULL, 'app_assembly', '{\"title\":\"Shop Launch\"}'::jsonb, \
                     '{\"title\":\"Shop Launch\"}'::jsonb, 'user', $3, '{}'::jsonb, 'digest-1', 'pending')",
            vec![draft_id.into(), tenant.workspace_id.into(), tenant.user_id.into()],
        ))
        .await
        .expect("seed pending draft");

    let form_id = Uuid::new_v4();
    let record_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO project_forms (id, workspace_id, project_id, key, name, schema) \
             VALUES ($1, $2, $3, 'orders', 'Orders', '{\"version\":\"sv.form.schema.v2\",\"fields\":[]}'::jsonb)",
            vec![form_id.into(), tenant.workspace_id.into(), tenant.project_id.into()],
        ))
        .await
        .expect("seed form");
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO form_records (id, workspace_id, project_id, form_id, title, values) \
             VALUES ($1, $2, $3, $4, 'Order #42', '{\"status\":\"new\"}'::jsonb)",
            vec![
                record_id.into(),
                tenant.workspace_id.into(),
                tenant.project_id.into(),
                form_id.into(),
            ],
        ))
        .await
        .expect("seed record");

    // 1. Emit v2 event with embedded secrets and mint bound action_token.
    let action_key = ActionTokenKey::derive(TEST_JWT_SECRET).expect("action key");
    let now = Timestamp::now().unix_timestamp();
    let grant_view = GrantView {
        grant_id,
        user_id: tenant.user_id,
        workspace_id: tenant.workspace_id,
        scopes: ScopeSet::from_scopes(&[Scope::ApprovalsRead, Scope::ApprovalsWrite]),
        projects: ProjectScope::All,
    };
    let feed_row = FeedRow {
        seq: 1,
        event_type: "approval.requested".to_owned(),
        workspace_id: tenant.workspace_id,
        project_id: None,
        user_id: None,
        subject: json!({
            "draft_id": draft_id,
            "title": "Shop Launch",
            "status": "pending",
            "actor": {"id": tenant.user_id, "name": "Stage3 Admin"},
            "secrets": {"stripe": "sk_live_SUPER_SECRET_123"},
            "secret_values": {"pin": "987654"}
        }),
        occurred_at: Timestamp::now(),
        created_at: Timestamp::now(),
    };
    let v2 = event_json_v2(
        "cursor-1",
        EventKind::ApprovalRequested,
        &feed_row,
        &HashMap::new(),
        TEST_ISSUER,
        &grant_view,
        Some(&action_key),
        now,
    );
    assert_eq!(v2["spec"], SPEC_V2);
    assert!(!v2.to_string().contains("sk_live_SUPER_SECRET_123"));
    assert!(!v2.to_string().contains("987654"));
    let action_token = v2["action_token"].as_str().expect("minted action_token").to_owned();

    let router = build_stage3_router(app_state(scratch.db.clone()));

    // 2. Reject missing Idempotency-Key (400).
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &access_token,
        None,
        Some(json!({"action_token": action_token, "action": "approve_draft"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 3. Reject forged token (403).
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &access_token,
        Some("idem-forged"),
        Some(json!({"action_token": format!("{action_token}tampered"), "action": "approve_draft"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4. Reject expired token (403).
    let expired_token = action_key
        .mint(&ActionTokenClaims {
            grant_id,
            user_id: tenant.user_id,
            workspace_id: tenant.workspace_id,
            target_kind: "draft".to_owned(),
            target_id: draft_id,
            allowed_actions: vec!["approve_draft".to_owned()],
            exp: now - 10,
            jti: Uuid::new_v4(),
        })
        .expect("mint expired");
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &access_token,
        Some("idem-expired"),
        Some(json!({"action_token": expired_token, "action": "approve_draft"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 5. Reject wrong-grant token (403) when presented with read-only grant's bearer token.
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &read_only_token,
        Some("idem-wrong-grant"),
        Some(json!({"action_token": action_token, "action": "approve_draft"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 6. Execute approve_draft once -> 200 OK & draft status updated to 'approved'.
    let (status, first_resp) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &access_token,
        Some("idem-approve-1"),
        Some(json!({"action_token": action_token, "action": "approve_draft", "payload": {"comment": "Looks great"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "first execute failed: {first_resp}");
    assert_eq!(first_resp["ok"], json!(true));
    assert_eq!(first_resp["action"], json!("approve_draft"));
    assert_eq!(first_resp["target_id"], json!(draft_id));
    assert_eq!(first_resp["refreshed_card"]["status"], json!("approved"));

    // 7. Replay with the EXACT same Idempotency-Key -> returns exact stored response idempotently!
    let (status, replay_resp) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &access_token,
        Some("idem-approve-1"),
        Some(json!({"action_token": action_token, "action": "approve_draft"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "idempotent replay failed: {replay_resp}");
    assert_eq!(replay_resp, first_resp);
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM oauth_action_receipts WHERE grant_id = $1 AND idempotency_key = 'idem-approve-1'",
            vec![grant_id.into()]
        )
        .await,
        1
    );

    // 8. A NEW Idempotency-Key on the already-approved draft fails with 409 (proving state really transitioned).
    let (status, already_resp) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &access_token,
        Some("idem-approve-2"),
        Some(json!({"action_token": action_token, "action": "approve_draft"})),
    )
    .await;
    assert!(
        status == StatusCode::CONFLICT || already_resp["code"] == json!(409),
        "expected 409 conflict: status={status} body={already_resp}"
    );
    assert_eq!(already_resp["error_code"], json!("draft_not_pending"));

    // 9. Execute transition_record on a form record -> updates values + inserts form_events row.
    let rec_token = action_key
        .mint(&ActionTokenClaims {
            grant_id,
            user_id: tenant.user_id,
            workspace_id: tenant.workspace_id,
            target_kind: "form_record".to_owned(),
            target_id: record_id,
            allowed_actions: vec!["transition_record".to_owned()],
            exp: now + ACTION_TOKEN_TTL_SECS,
            jti: Uuid::new_v4(),
        })
        .expect("mint record token");
    let (status, tr_resp) = send_json(
        &router,
        Method::POST,
        "/api/v1/oauth/actions/execute",
        &access_token,
        Some("idem-transition-1"),
        Some(json!({
            "action_token": rec_token,
            "action": "transition_record",
            "payload": {"status": "fulfilled"}
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "transition failed: {tr_resp}");
    assert_eq!(tr_resp["refreshed_card"]["status"], json!("fulfilled"));
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM form_events WHERE record_id = $1 AND event_type = 'form.record.transitioned'",
            vec![record_id.into()]
        )
        .await,
        1
    );

    scratch.close().await;
}

#[tokio::test]
async fn app_assembly_propose_atomic_commit_and_clean_rollback() {
    let Some(scratch) = Scratch::connect("assembly").await else {
        return;
    };
    let tenant = seed_tenant(&scratch.db).await;
    let jwt = JwtManager::new(TEST_JWT_SECRET, 3600, 7200)
        .issue_access_token(&tenant.user_id.to_string(), &tenant.user_email)
        .expect("issue jwt");
    let router = build_stage3_router(app_state(scratch.db.clone()));

    let blueprint = json!({
        "schema": ASSEMBLY_SCHEMA_V1,
        "title": "Artisan Coffee Shop",
        "summary": "Online storefront, customer order intake, and kitchen fulfillment",
        "region_code": "global",
        "default_locale": "en",
        "payment_provider": "stripe",
        "spaces": [
            {
                "slug": "coffee-store",
                "name": "Coffee Storefront",
                "node_kind": "store",
                "icon": "store",
                "modules": ["forms", "site"]
            },
            {
                "parent_slug": "coffee-store",
                "slug": "kitchen-ops",
                "name": "Kitchen Ops",
                "node_kind": "space",
                "modules": ["work_items", "board"]
            }
        ],
        "forms": [
            {
                "space_slug": "coffee-store",
                "key": "coffee_orders",
                "name": "Coffee Orders",
                "fields": [
                    {"key": "customer", "label": "Customer", "type": "text", "required": true},
                    {"key": "cups", "label": "Cups", "type": "number", "required": true}
                ],
                "transitions": [
                    {"key": "confirm", "from": "new", "to": "confirmed", "guard": "record.cups > 0"}
                ]
            }
        ],
        "links": [
            {
                "source_space_slug": "coffee-store",
                "target_space_slug": "kitchen-ops",
                "relation_type": "fulfills_in"
            }
        ]
    });

    // 1. Propose blueprint -> returns draft_id + preflight digest, creates zero live spaces yet.
    let (status, proposed) = send_json(
        &router,
        Method::POST,
        &format!("/api/v1/workspaces/{}/assemblies/propose", tenant.workspace_id),
        &jwt,
        None,
        Some(json!({"blueprint": blueprint, "note": "Initial launch"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "propose failed: {proposed}");
    let draft_id = proposed["data"]["draft_id"].as_str().expect("draft_id").to_owned();
    let digest = proposed["data"]["preflight"]["digest"]
        .as_str()
        .expect("digest")
        .to_owned();
    assert_eq!(proposed["data"]["preflight"]["spaces_count"], json!(2));
    assert_eq!(proposed["data"]["preflight"]["forms_count"], json!(1));
    assert_eq!(proposed["data"]["preflight"]["mounts_count"], json!(4));
    assert_eq!(proposed["data"]["preflight"]["links_count"], json!(1));
    assert_eq!(
        proposed["data"]["preflight"]["public_exposure"]["has_public_sites"],
        json!(true)
    );

    // 2. List assemblies -> includes the pending draft.
    let (status, listed) = send_json(
        &router,
        Method::GET,
        &format!("/api/v1/workspaces/{}/assemblies", tenant.workspace_id),
        &jwt,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list failed: {listed}");
    assert_eq!(listed["data"]["assemblies"].as_array().unwrap().len(), 1);

    // 3. Rollback atomicity test: insert a conflicting space slug (`kitchen-ops`) so space #1
    //    (`coffee-store`) would succeed inside the tx, then space #2 fails with 409 -> ENTIRE tx rolls back!
    let blocker_root = Uuid::new_v4();
    let blocker_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sv_spaces (id, workspace_id, parent_id, path, depth, node_kind, slug, name, is_system_root) \
             VALUES ($1, $2, NULL, ARRAY[$1]::uuid[], 0, 'workspace_root', '_root', 'Root', true) \
             ON CONFLICT DO NOTHING",
            vec![blocker_root.into(), tenant.workspace_id.into()],
        ))
        .await
        .expect("ensure root");
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sv_spaces (id, workspace_id, parent_id, path, depth, node_kind, slug, name, is_system_root) \
             SELECT $1, $2, r.id, array_append(r.path, $1), 1, 'space', 'kitchen-ops', 'Blocker', false \
             FROM sv_spaces r WHERE r.workspace_id = $2 AND r.is_system_root = true",
            vec![blocker_id.into(), tenant.workspace_id.into()],
        ))
        .await
        .expect("insert conflicting slug");

    let (status, conflict_resp) = send_json(
        &router,
        Method::POST,
        &format!(
            "/api/v1/workspaces/{}/assemblies/{draft_id}/commit",
            tenant.workspace_id
        ),
        &jwt,
        None,
        Some(json!({"digest": digest})),
    )
    .await;
    assert!(
        status == StatusCode::CONFLICT || conflict_resp["code"] == json!(409),
        "expected 409 conflict: status={status} body={conflict_resp}"
    );
    assert_eq!(conflict_resp["error_code"], json!("space_slug_conflict"));

    // Verify 100% clean rollback: `coffee-store` was NOT left behind, nor any form/mount/link!
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM sv_spaces WHERE workspace_id = $1 AND slug = 'coffee-store'",
            vec![tenant.workspace_id.into()]
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM project_forms WHERE workspace_id = $1 AND key = 'coffee_orders'",
            vec![tenant.workspace_id.into()]
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM sv_links WHERE workspace_id = $1",
            vec![tenant.workspace_id.into()]
        )
        .await,
        0
    );

    // 4. Remove the conflicting blocker and commit cleanly in ONE single transaction!
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM sv_spaces WHERE id = $1",
            vec![blocker_id.into()],
        ))
        .await
        .expect("remove blocker");

    let (status, committed) = send_json(
        &router,
        Method::POST,
        &format!(
            "/api/v1/workspaces/{}/assemblies/{draft_id}/commit",
            tenant.workspace_id
        ),
        &jwt,
        None,
        Some(json!({"digest": digest, "comment": "Approved for launch"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "commit failed: {committed}");
    assert_eq!(committed["data"]["status"], json!("committed"));
    assert_eq!(committed["data"]["spaces"].as_array().unwrap().len(), 2);
    assert_eq!(committed["data"]["forms"].as_array().unwrap().len(), 1);
    assert_eq!(committed["data"]["mounts"].as_array().unwrap().len(), 4);
    assert_eq!(committed["data"]["links"].as_array().unwrap().len(), 1);

    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM sv_spaces WHERE workspace_id = $1 AND slug IN ('coffee-store', 'kitchen-ops')",
            vec![tenant.workspace_id.into()]
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM projects WHERE workspace_id = $1 AND is_backing_space = true",
            vec![tenant.workspace_id.into()]
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM project_forms WHERE workspace_id = $1 AND key = 'coffee_orders'",
            vec![tenant.workspace_id.into()]
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM sv_links WHERE workspace_id = $1 AND relation_type = 'fulfills_in'",
            vec![tenant.workspace_id.into()]
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &scratch.db,
            "SELECT COUNT(*)::bigint AS total FROM artefact_drafts WHERE id = $1 AND status = 'committed'",
            vec![Uuid::parse_str(&draft_id).unwrap().into()]
        )
        .await,
        1
    );

    // 5. Re-committing an already-committed draft returns 409 Conflict.
    let (status, recommit_resp) = send_json(
        &router,
        Method::POST,
        &format!(
            "/api/v1/workspaces/{}/assemblies/{draft_id}/commit",
            tenant.workspace_id
        ),
        &jwt,
        None,
        Some(json!({})),
    )
    .await;
    assert!(
        status == StatusCode::CONFLICT || recommit_resp["code"] == json!(409),
        "expected 409 conflict: status={status} body={recommit_resp}"
    );
    assert_eq!(recommit_resp["error_code"], json!("assembly_already_committed"));

    scratch.close().await;
}
