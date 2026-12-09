//! End-to-end `PostgreSQL` integration tests for Stage 2 plugin external connectivity and
//! real payment gateway atomic settlement (`0187_plugin_external_and_payments.sql`).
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

use api::error::{ApiError, ApiErrorKind};
use api::extensions::{
    http_client,
    jobs::{self, EnqueueOutcome, EnqueuePluginJob, MAX_CONCURRENT_JOBS_PER_WORKSPACE},
    providers,
    secrets::{self, PluginSecretKeyRing, PluginSecretValue, REDACTED_SECRET, scrub_json_value, scrub_secrets},
};
use api::payments::{
    config::{UpsertPaymentGatewayRequest, upsert_gateway_config},
    settlement::process_inbound_webhook,
    verify::sign_stripe_header,
};
use axum::http::{HeaderMap, HeaderValue};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde_json::json;
use uuid::Uuid;

const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";
const TEST_RING_KEY_HEX: &str = "102030405060708090a0b0c0d0e0f001102030405060708090a0b0c0d0e0f001";

struct Scratch {
    db: DatabaseConnection,
    name: String,
    admin_url: String,
}

impl Scratch {
    async fn connect(label: &str) -> Option<Self> {
        let admin_url = std::env::var(TEST_DATABASE_URL_ENV).ok()?;
        let admin = Database::connect(&admin_url).await.expect("maintenance connection");
        let name = format!("sv_s2_{label}_{}", Uuid::new_v4().simple());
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

struct Seeded {
    user_id: Uuid,
    workspace_id: Uuid,
    project_id: Uuid,
    installation_id: Uuid,
}

async fn seed_workspace_project_installation(db: &DatabaseConnection) -> Seeded {
    let user_id = Uuid::new_v4();
    let workspace_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let installation_id = Uuid::new_v4();

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, password_hash, name, role, is_active, session_version, entity_type)
         VALUES ($1, $2, '!', 'Admin', 'user', true, 0, 'human')",
        vec![user_id.into(), format!("admin-{}@example.com", user_id.simple()).into()],
    ))
    .await
    .expect("seed user");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces (id, name, slug) VALUES ($1, 'Stage2 WS', $2)",
        vec![workspace_id.into(), format!("s2-ws-{}", workspace_id.simple()).into()],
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
        "INSERT INTO projects (id, workspace_id, key, name, description)
         VALUES ($1, $2, $3, 'Commerce Project', '')",
        vec![
            project_id.into(),
            workspace_id.into(),
            format!("S2{}", &project_id.simple().to_string()[..6])
                .to_ascii_uppercase()
                .into(),
        ],
    ))
    .await
    .expect("seed project");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO installations
         (id, workspace_id, scope_kind, project_id, package_key, status, created_by_kind, created_by)
         VALUES ($1, $2, 'project', $3, 'sv/pay-stripe', 'pending', 'user', $4)",
        vec![
            installation_id.into(),
            workspace_id.into(),
            project_id.into(),
            user_id.into(),
        ],
    ))
    .await
    .expect("seed installation");

    Seeded {
        user_id,
        workspace_id,
        project_id,
        installation_id,
    }
}

async fn seed_form_and_payment_intent(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    project_id: Uuid,
    amount: serde_json::Value,
    provider_key: &str,
    provider_ref: &str,
    expires_offset_sql: &str,
) -> Uuid {
    let form_id = Uuid::new_v4();
    let record_id = Uuid::new_v4();
    let intent_id = Uuid::new_v4();

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO project_forms (id, workspace_id, project_id, key, name, schema)
         VALUES ($1, $2, $3, $4, 'Orders', '{\"fields\":[]}'::jsonb)",
        vec![
            form_id.into(),
            workspace_id.into(),
            project_id.into(),
            format!("orders_{}", &form_id.simple().to_string()[..8]).into(),
        ],
    ))
    .await
    .expect("seed form");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO form_records (id, workspace_id, project_id, form_id, values)
         VALUES ($1, $2, $3, $4, '{}'::jsonb)",
        vec![record_id.into(), workspace_id.into(), project_id.into(), form_id.into()],
    ))
    .await
    .expect("seed form record");

    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "INSERT INTO form_payment_intents (id, record_id, field_id, amount, provider_key, provider_ref, status, expires_at)
             VALUES ($1, $2, 'f_pay', $3, $4, $5, 'pending', now() + interval '{expires_offset_sql}')"
        ),
        vec![
            intent_id.into(),
            record_id.into(),
            amount.into(),
            provider_key.to_owned().into(),
            provider_ref.to_owned().into(),
        ],
    ))
    .await
    .expect("seed payment intent");

    intent_id
}

#[tokio::test]
async fn migration_0187_applies_cleanly_and_is_idempotent() {
    let Some(scratch) = Scratch::connect("idempotent").await else {
        return;
    };

    // Re-executing 0187 must succeed without errors.
    let sql = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../migrations/0187_plugin_external_and_payments.sql"
    ))
    .expect("read 0187");
    scratch
        .db
        .execute_unprepared(&sql)
        .await
        .expect("0187 migration must be idempotent");

    // Verify append-only trigger rejects UPDATE and DELETE on installation_secret_audit.
    let audit_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO installation_secret_audit (id, workspace_id, installation_id, secret_key, action)
             VALUES ($1, $2, $3, 'stripe_key', 'set')",
            vec![audit_id.into(), Uuid::new_v4().into(), Uuid::new_v4().into()],
        ))
        .await
        .expect("insert audit");

    let upd = scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE installation_secret_audit SET action = 'deleted' WHERE id = $1",
            vec![audit_id.into()],
        ))
        .await;
    assert!(upd.is_err(), "installation_secret_audit must forbid UPDATE");

    let del = scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM installation_secret_audit WHERE id = $1",
            vec![audit_id.into()],
        ))
        .await;
    assert!(del.is_err(), "installation_secret_audit must forbid DELETE");

    scratch.close().await;
}

#[tokio::test]
async fn encrypted_secrets_roundtrip_audit_scrubber_provider_cache_and_jobs() {
    let Some(scratch) = Scratch::connect("secrets_jobs").await else {
        return;
    };
    let seeded = seed_workspace_project_installation(&scratch.db).await;
    let ring = PluginSecretKeyRing::from_hex_key("k1", TEST_RING_KEY_HEX).expect("ring");

    let raw_secret = "sk_live_stage2_secret_value_987654321";
    let b64_secret = STANDARD.encode(raw_secret.as_bytes());

    // 1. Encrypt & store secret, verify metadata hides plaintext, verify DB row is encrypted.
    let meta = secrets::upsert_secret(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        seeded.installation_id,
        "stripe_api_key",
        &PluginSecretValue::new(raw_secret.to_owned()),
        Some(seeded.user_id),
    )
    .await
    .expect("upsert secret");
    assert_eq!(meta.secret_key, "stripe_api_key");
    assert_eq!(meta.key_id, "k1");

    let list = secrets::list_secret_metadata(&scratch.db, seeded.workspace_id, seeded.installation_id)
        .await
        .expect("list metadata");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].secret_key, "stripe_api_key");

    // Verify stored ciphertext never contains plaintext bytes.
    #[derive(FromQueryResult)]
    struct CipherRow {
        ciphertext: Vec<u8>,
    }
    let stored = CipherRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT ciphertext FROM installation_secrets WHERE installation_id = $1 AND secret_key = 'stripe_api_key'",
        vec![seeded.installation_id.into()],
    ))
    .one(&scratch.db)
    .await
    .expect("query ciphertext")
    .expect("row exists");
    assert!(
        !stored
            .ciphertext
            .windows(raw_secret.len())
            .any(|w| w == raw_secret.as_bytes()),
        "ciphertext must not contain plaintext"
    );

    // Decrypt round-trip matches original plaintext.
    let decrypted = secrets::load_decrypted_secret(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        seeded.installation_id,
        "stripe_api_key",
    )
    .await
    .expect("decrypt")
    .expect("present");
    assert_eq!(decrypted.expose(), raw_secret);

    // Leak scrubber redacts raw and base64 secret forms.
    let leaked_text = format!("err: raw={raw_secret} b64={b64_secret}");
    let scrubbed = scrub_secrets(&leaked_text, &[decrypted.expose()]);
    assert!(!scrubbed.contains(raw_secret));
    assert!(!scrubbed.contains(&b64_secret));
    assert_eq!(scrubbed, format!("err: raw={REDACTED_SECRET} b64={REDACTED_SECRET}"));

    let mut leaked_json = json!({"msg": leaked_text});
    scrub_json_value(&mut leaked_json, &[decrypted.expose()]);
    assert_eq!(
        leaked_json["msg"],
        format!("err: raw={REDACTED_SECRET} b64={REDACTED_SECRET}")
    );

    // 2. Egress grant upsert, list, and revoke.
    let grant = http_client::upsert_egress_grant(
        &scratch.db,
        seeded.workspace_id,
        seeded.installation_id,
        "api.stripe.com",
        &["GET".to_string(), "POST".to_string()],
        &["/v1/payment_intents".to_string()],
        Some(seeded.user_id),
    )
    .await
    .expect("upsert grant");
    assert_eq!(grant.host, "api.stripe.com");
    assert!(grant.revoked_at.is_none());

    assert!(
        http_client::revoke_egress_grant(
            &scratch.db,
            seeded.workspace_id,
            seeded.installation_id,
            "api.stripe.com"
        )
        .await
        .expect("revoke")
    );
    let active_grants =
        http_client::list_egress_grants(&scratch.db, seeded.workspace_id, seeded.installation_id, false)
            .await
            .expect("list active");
    assert!(active_grants.is_empty());

    // 3. Provider cache hit/miss + scrubbing + invalidation.
    let qhash = providers::compute_query_hash("rates", &json!({"currency": "USD"})).expect("hash");
    providers::put_cached(
        &scratch.db,
        seeded.workspace_id,
        seeded.installation_id,
        "rates",
        &qhash,
        json!({"rate": 1.0, "debug": raw_secret}),
        60,
        &[raw_secret],
    )
    .await
    .expect("put cache");
    let hit = providers::get_cached(
        &scratch.db,
        seeded.workspace_id,
        seeded.installation_id,
        "rates",
        &qhash,
    )
    .await
    .expect("get cache")
    .expect("cache hit");
    assert_eq!(hit.payload["debug"], REDACTED_SECRET);

    let removed = providers::invalidate_cache(&scratch.db, seeded.workspace_id, seeded.installation_id, Some("rates"))
        .await
        .expect("invalidate");
    assert_eq!(removed, 1);
    assert!(
        providers::get_cached(
            &scratch.db,
            seeded.workspace_id,
            seeded.installation_id,
            "rates",
            &qhash
        )
        .await
        .expect("get after invalidate")
        .is_none()
    );

    // 4. Jobs: idempotent enqueue, max 8 per-workspace concurrency limit, dead-letter, and replay.
    let first = jobs::enqueue_job(
        &scratch.db,
        EnqueuePluginJob {
            workspace_id: seeded.workspace_id,
            installation_id: seeded.installation_id,
            job_key: "sync_order".to_string(),
            event_type: "order.paid".to_string(),
            idempotency_key: "idem-0".to_string(),
            payload: json!({"order": 0}),
            max_attempts: Some(1),
        },
    )
    .await
    .expect("enqueue 0");
    assert!(matches!(first, EnqueueOutcome::Enqueued(_)));

    let dup = jobs::enqueue_job(
        &scratch.db,
        EnqueuePluginJob {
            workspace_id: seeded.workspace_id,
            installation_id: seeded.installation_id,
            job_key: "sync_order".to_string(),
            event_type: "order.paid".to_string(),
            idempotency_key: "idem-0".to_string(),
            payload: json!({"order": 0}),
            max_attempts: Some(1),
        },
    )
    .await
    .expect("duplicate enqueue");
    assert!(matches!(dup, EnqueueOutcome::Duplicate));

    for i in 1..10 {
        let out = jobs::enqueue_job(
            &scratch.db,
            EnqueuePluginJob {
                workspace_id: seeded.workspace_id,
                installation_id: seeded.installation_id,
                job_key: "sync_order".to_string(),
                event_type: "order.paid".to_string(),
                idempotency_key: format!("idem-{i}"),
                payload: json!({"order": i}),
                max_attempts: Some(1),
            },
        )
        .await
        .expect("enqueue more");
        assert!(matches!(out, EnqueueOutcome::Enqueued(_)));
    }

    // 10 due jobs exist for this workspace; claiming with limit 20 must cap at MAX_CONCURRENT_JOBS_PER_WORKSPACE (8).
    let claimed = jobs::claim_due_jobs(&scratch.db, 20).await.expect("claim");
    assert_eq!(
        i64::try_from(claimed.len()).expect("len"),
        MAX_CONCURRENT_JOBS_PER_WORKSPACE
    );

    // Fail the first job with max_attempts = 1 -> moves to dead_letter with scrubbed error, then replay resets it.
    let job0 = &claimed[0];
    let status = jobs::fail_job(
        &scratch.db,
        job0.id,
        job0.attempts,
        job0.max_attempts,
        &format!("upstream rejected key {raw_secret}"),
        &[raw_secret],
    )
    .await
    .expect("fail job");
    assert_eq!(status, "dead_letter");

    let replayed = jobs::replay_job(&scratch.db, seeded.workspace_id, seeded.installation_id, job0.id)
        .await
        .expect("replay dead-letter job");
    assert_eq!(replayed.status, "pending");
    assert_eq!(replayed.attempts, 0);
    assert!(replayed.last_error.is_none());

    scratch.close().await;
}

#[tokio::test]
async fn atomic_payment_settlement_enforces_exact_amount_expiry_and_idempotency() {
    let Some(scratch) = Scratch::connect("payments").await else {
        return;
    };
    let seeded = seed_workspace_project_installation(&scratch.db).await;
    let ring = PluginSecretKeyRing::from_hex_key("k1", TEST_RING_KEY_HEX).expect("ring");

    let whsec = "whsec_live_stage2_stripe_signing_secret";
    secrets::upsert_secret(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        seeded.installation_id,
        "stripe_webhook_secret",
        &PluginSecretValue::new(whsec.to_owned()),
        Some(seeded.user_id),
    )
    .await
    .expect("store webhook secret");

    upsert_gateway_config(
        &scratch.db,
        seeded.workspace_id,
        seeded.project_id,
        UpsertPaymentGatewayRequest {
            provider_key: "stripe".to_string(),
            display_name: "Stripe Global".to_string(),
            installation_id: Some(seeded.installation_id),
            supported_currencies: vec!["USD".to_string(), "EUR".to_string()],
            supported_regions: vec!["global".to_string()],
            enabled: true,
            webhook_secret_key: Some("stripe_webhook_secret".to_string()),
            config: json!({ "mode": "live" }),
        },
    )
    .await
    .expect("upsert gateway config");

    let intent_id = seed_form_and_payment_intent(
        &scratch.db,
        seeded.workspace_id,
        seeded.project_id,
        json!({ "decimal": "19.99", "currency": "USD" }),
        "stripe",
        "pi_stage2_exact_001",
        "1 hour",
    )
    .await;

    let now = 1_750_000_000_i64;
    let make_stripe = |event_id: &str, intent: Uuid, amount_minor: i64, currency: &str, secret: &str| {
        let body = json!({
            "id": event_id,
            "type": "payment_intent.succeeded",
            "data": {
                "object": {
                    "id": "pi_stage2_exact_001",
                    "amount_received": amount_minor,
                    "currency": currency,
                    "metadata": { "intent_id": intent.to_string() }
                }
            }
        })
        .to_string();
        let sig = sign_stripe_header(secret, now, body.as_bytes()).expect("sign");
        let mut headers = HeaderMap::new();
        headers.insert("stripe-signature", HeaderValue::from_str(&sig).expect("hdr"));
        (headers, body)
    };

    // 1. Invalid signature is rejected with 401 Unauthorized.
    let (bad_headers, bad_body) = make_stripe("evt_bad_sig", intent_id, 1999, "usd", "whsec_wrong");
    let err = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "stripe",
        &bad_headers,
        bad_body.as_bytes(),
        now,
    )
    .await
    .expect_err("wrong signature must fail");
    assert!(matches!(err, ApiError::Unauthorized(_)), "expected 401, got {err:?}");

    // 2. 1-cent mismatch tampering (1998 vs 1999) is rejected with 409 Conflict + `rejected_mismatch` receipt!
    let (tamper_headers, tamper_body) = make_stripe("evt_tamper_1cent", intent_id, 1998, "usd", whsec);
    let err = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "stripe",
        &tamper_headers,
        tamper_body.as_bytes(),
        now,
    )
    .await
    .expect_err("1-cent mismatch must return 409");
    match err {
        ApiError::Coded { status, code, .. } => {
            assert_eq!(status, 409);
            assert_eq!(code, "payment_amount_mismatch");
        }
        other => panic!("expected 409 coded mismatch error, got {other:?}"),
    }

    #[derive(FromQueryResult)]
    struct ReceiptStatus {
        status: String,
    }
    let mismatch_receipt = ReceiptStatus::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT status FROM payment_webhook_receipts WHERE provider_event_id = 'evt_tamper_1cent'",
        vec![],
    ))
    .one(&scratch.db)
    .await
    .expect("query mismatch receipt")
    .expect("mismatch receipt must be logged");
    assert_eq!(mismatch_receipt.status, "rejected_mismatch");

    // 3. Exact match (1999 USD) settles atomically and transitions intent -> 'succeeded'.
    let (ok_headers, ok_body) = make_stripe("evt_exact_ok", intent_id, 1999, "usd", whsec);
    let settled = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "stripe",
        &ok_headers,
        ok_body.as_bytes(),
        now,
    )
    .await
    .expect("exact match must settle");
    assert_eq!(settled.status, "settled");
    assert!(!settled.idempotent);
    assert_eq!(settled.intent_id, Some(intent_id));

    #[derive(FromQueryResult)]
    struct IntentState {
        status: String,
        has_paid_at: bool,
    }
    let state = IntentState::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT status, (paid_at IS NOT NULL) AS has_paid_at FROM form_payment_intents WHERE id = $1",
        vec![intent_id.into()],
    ))
    .one(&scratch.db)
    .await
    .expect("query intent")
    .expect("intent exists");
    assert_eq!(state.status, "succeeded");
    assert!(state.has_paid_at);

    // 4. Duplicate webhook delivery (same provider_event_id) returns idempotent 200 OK.
    let replay = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "stripe",
        &ok_headers,
        ok_body.as_bytes(),
        now,
    )
    .await
    .expect("duplicate delivery must be idempotent 200");
    assert_eq!(replay.status, "settled");
    assert!(replay.idempotent);
    assert_eq!(replay.receipt_id, settled.receipt_id);

    // 5. Double-settlement attempt with a NEW event id for the already-settled intent is rejected with 409.
    let (dup_headers, dup_body) = make_stripe("evt_double_settle", intent_id, 1999, "usd", whsec);
    let err = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "stripe",
        &dup_headers,
        dup_body.as_bytes(),
        now,
    )
    .await
    .expect_err("double-settlement must fail");
    match err {
        ApiError::Coded { status, code, .. } => {
            assert_eq!(status, 409);
            assert_eq!(code, "payment_intent_not_pending");
        }
        other => panic!("expected 409 payment_intent_not_pending, got {other:?}"),
    }

    // 6. Expired intent is rejected with 409 Conflict (`payment_intent_expired`) + `rejected_state` receipt.
    let expired_intent = seed_form_and_payment_intent(
        &scratch.db,
        seeded.workspace_id,
        seeded.project_id,
        json!({ "amount_minor": 2500, "currency": "USD" }),
        "stripe",
        "pi_stage2_expired_001",
        "-5 minutes",
    )
    .await;
    let (exp_headers, exp_body) = make_stripe("evt_expired_intent", expired_intent, 2500, "usd", whsec);
    let err = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "stripe",
        &exp_headers,
        exp_body.as_bytes(),
        now,
    )
    .await
    .expect_err("expired intent must be rejected");
    match err {
        ApiError::Coded { status, code, .. } => {
            assert_eq!(status, 409);
            assert_eq!(code, "payment_intent_expired");
        }
        other => panic!("expected 409 payment_intent_expired, got {other:?}"),
    }

    let exp_receipt = ReceiptStatus::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT status FROM payment_webhook_receipts WHERE provider_event_id = 'evt_expired_intent'",
        vec![],
    ))
    .one(&scratch.db)
    .await
    .expect("query expired receipt")
    .expect("expired receipt logged");
    assert_eq!(exp_receipt.status, "rejected_state");

    scratch.close().await;
}

#[tokio::test]
async fn stage2_security_hardening_regressions() {
    let Some(scratch) = Scratch::connect("sec_reg").await else {
        return;
    };
    let seeded = seed_workspace_project_installation(&scratch.db).await;
    let ring = PluginSecretKeyRing::from_hex_key("k1", TEST_RING_KEY_HEX).expect("ring");

    // Seed a second project + installation in the SAME workspace (Project B) to test cross-project isolation.
    let project_b = Uuid::new_v4();
    let inst_b = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO projects (id, workspace_id, key, name, description)
             VALUES ($1, $2, $3, 'Project B Live', '')",
            vec![
                project_b.into(),
                seeded.workspace_id.into(),
                format!("PB{}", &project_b.simple().to_string()[..6])
                    .to_ascii_uppercase()
                    .into(),
            ],
        ))
        .await
        .expect("seed project b");
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO installations
             (id, workspace_id, scope_kind, project_id, package_key, status, created_by_kind, created_by)
             VALUES ($1, $2, 'project', $3, 'sv/pay-live', 'pending', 'user', $4)",
            vec![
                inst_b.into(),
                seeded.workspace_id.into(),
                project_b.into(),
                seeded.user_id.into(),
            ],
        ))
        .await
        .expect("seed inst b");

    let whsec_a = "whsec_project_a_sandbox_secret";
    let whsec_b = "whsec_project_b_live_secret";
    let adyen_b_hex = "00112233445566778899aabbccddeeff";
    secrets::upsert_secret(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        seeded.installation_id,
        "stripe_a_sec",
        &PluginSecretValue::new(whsec_a.to_owned()),
        Some(seeded.user_id),
    )
    .await
    .expect("secret a");
    secrets::upsert_secret(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        inst_b,
        "stripe_b_sec",
        &PluginSecretValue::new(whsec_b.to_owned()),
        Some(seeded.user_id),
    )
    .await
    .expect("secret b");
    secrets::upsert_secret(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        inst_b,
        "adyen_b_sec",
        &PluginSecretValue::new(adyen_b_hex.to_owned()),
        Some(seeded.user_id),
    )
    .await
    .expect("adyen secret b");

    upsert_gateway_config(
        &scratch.db,
        seeded.workspace_id,
        seeded.project_id,
        UpsertPaymentGatewayRequest {
            provider_key: "stripe".to_string(),
            display_name: "Project A Stripe".to_string(),
            installation_id: Some(seeded.installation_id),
            supported_currencies: vec!["USD".to_string()],
            supported_regions: vec!["global".to_string()],
            enabled: true,
            webhook_secret_key: Some("stripe_a_sec".to_string()),
            config: json!({}),
        },
    )
    .await
    .expect("cfg a");
    upsert_gateway_config(
        &scratch.db,
        seeded.workspace_id,
        project_b,
        UpsertPaymentGatewayRequest {
            provider_key: "stripe".to_string(),
            display_name: "Project B Stripe".to_string(),
            installation_id: Some(inst_b),
            supported_currencies: vec!["USD".to_string()],
            supported_regions: vec!["global".to_string()],
            enabled: true,
            webhook_secret_key: Some("stripe_b_sec".to_string()),
            config: json!({}),
        },
    )
    .await
    .expect("cfg b stripe");
    upsert_gateway_config(
        &scratch.db,
        seeded.workspace_id,
        project_b,
        UpsertPaymentGatewayRequest {
            provider_key: "adyen".to_string(),
            display_name: "Project B Adyen".to_string(),
            installation_id: Some(inst_b),
            supported_currencies: vec!["USD".to_string()],
            supported_regions: vec!["global".to_string()],
            enabled: true,
            webhook_secret_key: Some("adyen_b_sec".to_string()),
            config: json!({}),
        },
    )
    .await
    .expect("cfg b adyen");

    // 1. Finding #2: `mock` provider config & webhook rejected when mock_payments is disabled.
    let mock_cfg_err = upsert_gateway_config(
        &scratch.db,
        seeded.workspace_id,
        seeded.project_id,
        UpsertPaymentGatewayRequest {
            provider_key: "mock".to_string(),
            display_name: "Mock".to_string(),
            installation_id: Some(seeded.installation_id),
            supported_currencies: vec!["USD".to_string()],
            supported_regions: vec!["global".to_string()],
            enabled: true,
            webhook_secret_key: Some("stripe_a_sec".to_string()),
            config: json!({}),
        },
    )
    .await
    .expect_err("mock config must be refused");
    assert!(matches!(
        mock_cfg_err,
        ApiError::Coded {
            status: 422,
            code: "payment_provider_disabled",
            ..
        }
    ));

    let now = 1_750_000_000_i64;
    let mock_wh_err = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "mock",
        &HeaderMap::new(),
        b"{}",
        now,
    )
    .await
    .expect_err("mock webhook must be refused");
    assert!(matches!(mock_wh_err, ApiError::Unauthorized(_)));

    // 2. Finding #8c: unconfigured workspace returns uniform 401 (no 404 oracle).
    let oracle_err = process_inbound_webhook(
        &scratch.db,
        &ring,
        Uuid::new_v4(),
        "stripe",
        &HeaderMap::new(),
        b"{}",
        now,
    )
    .await
    .expect_err("unconfigured workspace must return 401");
    assert!(matches!(oracle_err, ApiError::Unauthorized(_)));

    // 3. Finding #2: Project A webhook secret CANNOT settle Project B's Stripe intent.
    let intent_b = seed_form_and_payment_intent(
        &scratch.db,
        seeded.workspace_id,
        project_b,
        json!({ "amount_minor": 5000, "currency": "USD" }),
        "stripe",
        "pi_proj_b_001",
        "1 hour",
    )
    .await;
    let cross_proj_body = json!({
        "id": "evt_cross_proj_attack",
        "type": "payment_intent.succeeded",
        "data": {
            "object": {
                "id": "pi_proj_b_001",
                "amount_received": 5000,
                "currency": "usd",
                "metadata": { "intent_id": intent_b.to_string() }
            }
        }
    })
    .to_string();
    let sig_a = sign_stripe_header(whsec_a, now, cross_proj_body.as_bytes()).expect("sign a");
    let mut hdr_a = HeaderMap::new();
    hdr_a.insert("stripe-signature", HeaderValue::from_str(&sig_a).expect("hdr"));
    let cross_err = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "stripe",
        &hdr_a,
        cross_proj_body.as_bytes(),
        now,
    )
    .await
    .expect_err("Project A secret must NOT settle Project B intent");
    assert!(
        matches!(
            cross_err,
            ApiError::NotFound(_)
                | ApiError::Typed {
                    kind: ApiErrorKind::NotFound,
                    ..
                }
        ),
        "got {cross_err:?}"
    );

    // 4. Finding #2: Project B Adyen webhook CANNOT settle Project B's Stripe intent (cross-provider).
    let sign_adyen = |body: &str| {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let mut mac = Hmac::<Sha256>::new_from_slice(&hex::decode(adyen_b_hex).expect("hex")).expect("mac");
        mac.update(body.as_bytes());
        let sig = STANDARD.encode(mac.finalize().into_bytes());
        let mut h = HeaderMap::new();
        h.insert("x-adyen-hmac-signature", HeaderValue::from_str(&sig).expect("hdr"));
        h
    };
    let cross_prov_body = json!({
        "notificationItems": [{
            "NotificationRequestItem": {
                "pspReference": "ADYEN_CROSS_PROV_1",
                "merchantReference": intent_b.to_string(),
                "amount": { "currency": "USD", "value": 5000 },
                "eventCode": "AUTHORISATION",
                "success": "true"
            }
        }]
    })
    .to_string();
    let cross_prov_err = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "adyen",
        &sign_adyen(&cross_prov_body),
        cross_prov_body.as_bytes(),
        now,
    )
    .await
    .expect_err("adyen webhook must NOT settle stripe intent");
    assert!(matches!(
        cross_prov_err,
        ApiError::Coded {
            status: 409,
            code: "payment_provider_mismatch",
            ..
        }
    ));

    // 5. Finding #3: Adyen CANCELLATION with success="true" marks an Adyen intent failed, NEVER succeeded.
    let adyen_intent = seed_form_and_payment_intent(
        &scratch.db,
        seeded.workspace_id,
        project_b,
        json!({ "amount_minor": 3000, "currency": "USD" }),
        "adyen",
        "adyen_ref_001",
        "1 hour",
    )
    .await;
    let cancel_body = json!({
        "notificationItems": [{
            "NotificationRequestItem": {
                "pspReference": "ADYEN_CANCEL_1",
                "merchantReference": adyen_intent.to_string(),
                "amount": { "currency": "USD", "value": 3000 },
                "eventCode": "CANCELLATION",
                "success": "true"
            }
        }]
    })
    .to_string();
    let cancel_res = process_inbound_webhook(
        &scratch.db,
        &ring,
        seeded.workspace_id,
        "adyen",
        &sign_adyen(&cancel_body),
        cancel_body.as_bytes(),
        now,
    )
    .await
    .expect("adyen cancellation processed as failed");
    assert_eq!(cancel_res.status, "failed");

    #[derive(FromQueryResult)]
    struct IntentRow {
        status: String,
        has_paid_at: bool,
    }
    let adyen_state = IntentRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT status, (paid_at IS NOT NULL) AS has_paid_at FROM form_payment_intents WHERE id = $1",
        vec![adyen_intent.into()],
    ))
    .one(&scratch.db)
    .await
    .expect("query")
    .expect("exists");
    assert_eq!(adyen_state.status, "failed");
    assert!(!adyen_state.has_paid_at);

    // 6. Finding #9a: Concurrent duplicate identical webhooks ALL succeed idempotently (zero 409).
    let sig_b = sign_stripe_header(whsec_b, now, cross_proj_body.as_bytes()).expect("sign b");
    let mut hdr_b = HeaderMap::new();
    hdr_b.insert("stripe-signature", HeaderValue::from_str(&sig_b).expect("hdr"));
    let futs = (0..6).map(|_| {
        process_inbound_webhook(
            &scratch.db,
            &ring,
            seeded.workspace_id,
            "stripe",
            &hdr_b,
            cross_proj_body.as_bytes(),
            now,
        )
    });
    let results = futures_util::future::join_all(futs).await;
    let mut fresh_count = 0usize;
    let mut idem_count = 0usize;
    for res in results {
        let settled = res.expect("concurrent duplicate webhook must return 200 OK, not 409");
        assert_eq!(settled.status, "settled");
        if settled.idempotent {
            idem_count += 1;
        } else {
            fresh_count += 1;
        }
    }
    assert_eq!(fresh_count, 1);
    assert_eq!(idem_count, 5);

    // 7. Finding #5: Concurrent plugin job claimers never double-claim or overshoot MAX_CONCURRENT_JOBS_PER_WORKSPACE.
    for i in 0..12 {
        jobs::enqueue_job(
            &scratch.db,
            EnqueuePluginJob {
                workspace_id: seeded.workspace_id,
                installation_id: inst_b,
                job_key: "race_test".to_string(),
                event_type: "order.created".to_string(),
                idempotency_key: format!("race-{i}"),
                payload: json!({"i": i}),
                max_attempts: Some(3),
            },
        )
        .await
        .expect("enqueue race job");
    }
    let claim_futs = (0..4).map(|_| jobs::claim_due_jobs(&scratch.db, 10));
    let claim_results = futures_util::future::join_all(claim_futs).await;
    let mut seen_ids = std::collections::HashSet::new();
    for batch in claim_results {
        for job in batch.expect("claim ok") {
            assert!(seen_ids.insert(job.id), "job {} was double-claimed!", job.id);
            assert_eq!(job.attempts, 1, "job {} attempts incremented more than once!", job.id);
        }
    }
    assert_eq!(
        i64::try_from(seen_ids.len()).expect("len"),
        MAX_CONCURRENT_JOBS_PER_WORKSPACE,
        "concurrent claimers overshot workspace concurrency cap"
    );

    // 8. Finding #13: `providers::put_cached` rejects cross-workspace installation_id.
    let qhash = providers::compute_query_hash("rates", &json!({"c": "USD"})).expect("hash");
    let cache_err = providers::put_cached(
        &scratch.db,
        Uuid::new_v4(),
        inst_b,
        "rates",
        &qhash,
        json!({"rate": 1.0}),
        60,
        &[],
    )
    .await
    .expect_err("cross-workspace put_cached must fail");
    assert!(
        matches!(
            cache_err,
            ApiError::NotFound(_)
                | ApiError::Typed {
                    kind: ApiErrorKind::NotFound,
                    ..
                }
        ),
        "got {cache_err:?}"
    );

    scratch.close().await;
}
