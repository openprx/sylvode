//! Real action route, signed guest, authorized issue handler and durable effects on `PostgreSQL`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use std::collections::BTreeMap;
use std::time::Duration;

use axum::{
    Extension, Json, Router,
    body::to_bytes,
    extract::{Path, State},
    http::StatusCode,
    middleware,
    response::IntoResponse,
    routing::post,
};
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::extensions::{dispatch::TEST_ROUTER, install::invoke::invoke_action};
use crate::routes::context::tenant_fixture::{Tenant, claims_for, count, exec, seed_tenant, state_for};
use crate::scratch_or_skip;

const OP: &str = "work_items.items.create";
const COMPONENT: &str = "contents/components/receipt.wasm";

struct Fixture {
    state: AppState,
    tenant: Tenant,
    installation: Uuid,
    router: Router,
}

impl Fixture {
    async fn new(db: &DatabaseConnection) -> Self {
        let tenant = seed_tenant(db, "PA").await;
        let state = state_for(db.clone());
        let installation = seed_package(db, &tenant).await;
        let router = Router::new()
            .route(
                "/api/v1/projects/{project_id}/issues",
                post(crate::routes::issue::create_issue).route_layer(middleware::from_fn_with_state(
                    state.clone(),
                    crate::middleware::bot_auth::bot_or_user_auth_middleware,
                )),
            )
            .layer(middleware::from_fn(crate::catalogue::guard::guard))
            .with_state(state.clone());
        Self {
            state,
            tenant,
            installation,
            router,
        }
    }

    fn input(&self, title: &str) -> Value {
        json!({"path": {"project_id": self.tenant.project_id}, "body": {"title": title}})
    }

    async fn invoke(&self, action: &str, key: Option<&str>, input: Value) -> (StatusCode, Value) {
        let body = serde_json::from_value(json!({"input":input, "idempotency_key":key})).expect("valid body");
        let run = invoke_action(
            State(self.state.clone()),
            Extension(claims_for(self.tenant.member_id)),
            Path((self.installation, action.to_owned())),
            Json(body),
        );
        let response = TEST_ROUTER.scope(self.router.clone(), run).await.into_response();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 2 << 20).await.expect("body");
        (status, serde_json::from_slice(&bytes).expect("envelope"))
    }

    async fn issues(&self) -> i64 {
        count(
            &self.state.db,
            "SELECT count(*) AS count FROM work_items WHERE project_id=$1",
            vec![self.tenant.project_id.into()],
        )
        .await
    }

    async fn guest_runs(&self) -> i64 {
        count(
            &self.state.db,
            "SELECT count(*) AS count FROM extension_invocations WHERE installation_id=$1",
            vec![self.installation.into()],
        )
        .await
    }

    async fn slow_writes(&self) {
        self.state
            .db
            .execute_unprepared(
                "CREATE FUNCTION delay_issue() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN PERFORM pg_sleep(2.5); RETURN NEW; END $$;
            CREATE TRIGGER delay_issue BEFORE INSERT ON work_items FOR EACH ROW EXECUTE FUNCTION delay_issue();",
            )
            .await
            .expect("delay the real write inside its transaction");
    }

    fn check_effect(&self, receipt: &Value) {
        let effects = receipt["effects"].as_array().expect("effects");
        assert_eq!(effects.len(), 1, "{receipt}");
        let effect = &effects[0];
        assert_eq!(effect["state"], "ok");
        assert_eq!(effect["call_index"], 1);
        assert_eq!(effect["op"], OP);
        assert_eq!(effect["target_ids"], json!({"project_id": self.tenant.project_id}));
        assert!(
            effect["created_id"]
                .as_str()
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
        );
    }
}

async fn seed_package(db: &DatabaseConnection, tenant: &Tenant) -> Uuid {
    let component = wat::parse_str(include_str!("guest.wat")).expect("guest");
    let key = sv_package::keypair_from_pkcs8(&sv_package::generate_pkcs8().expect("key bytes")).expect("key");
    let mut manifest: Value = serde_json::from_str(
        &include_str!("../../../../../examples/plugins/api-probe/sv-package.json")
            .replace("__REQUESTS__", &json!({"id": OP}).to_string()),
    )
    .expect("manifest");
    manifest["actions"] = json!(
        ["call", "before", "after", "echo"].map(|name| json!({"name":name,"world":"action","component":COMPONENT}))
    );
    let zip =
        sv_package::pack(manifest, &BTreeMap::from([(COMPONENT.to_owned(), component)]), &key).expect("signed package");
    let package = sv_package::unpack(&zip, &sv_package::Limits::default()).expect("package");
    let publisher = Uuid::new_v4();
    let package_id = Uuid::new_v4();
    let install = Uuid::new_v4();
    let generation = Uuid::new_v4();
    let actor = tenant.member_id;
    let workspace = tenant.workspace_id;
    exec(
        db,
        "INSERT INTO publisher_keys(id,workspace_id,publisher,key_id,public_key) VALUES($1,$2,'qa',$3,$4)",
        vec![
            publisher.into(),
            workspace.into(),
            package.manifest.publisher.key_id.clone().into(),
            sv_package::public_key(&key).into(),
        ],
    )
    .await;
    exec(
        db,
        "INSERT INTO package_blobs(blob_digest,size,bytes) VALUES($1,octet_length($2::bytea),$2)",
        vec![package.blob_digest.clone().into(), zip.into()],
    )
    .await;
    exec(db, "INSERT INTO packages(id,workspace_id,digest,blob_digest,package_key,version,kind,publisher_key_id,manifest,files,custom_code,tier,created_by)
        VALUES($1,$2,$3,$4,'qa/api-probe','1.0.0','plugin',$5,$6,'[]',true,'private',$7)",
        vec![package_id.into(),workspace.into(),package.digest.clone().into(),package.blob_digest.clone().into(),publisher.into(),package.manifest_value.clone().into(),actor.into()]).await;
    exec(
        db,
        "INSERT INTO installations(id,workspace_id,scope_kind,project_id,package_key,status,created_by_kind,created_by)
        VALUES($1,$2,'project',$3,'qa/api-probe','pending','user',$4)",
        vec![install.into(), workspace.into(), tenant.project_id.into(), actor.into()],
    )
    .await;
    exec(db, "INSERT INTO installation_generations(id,installation_id,generation,package_row_id,status,requested_capabilities,requested_by_kind,requested_by,reviewed_by,reviewed_at,request_digest)
        VALUES($1,$2,1,$3,'approved',ARRAY[$4],'user',$5,$5,now(),'')",
        vec![generation.into(),install.into(),package_id.into(),OP.into(),actor.into()]).await;
    exec(
        db,
        "UPDATE installations SET status='active', active_generation=1 WHERE id=$1",
        vec![install.into()],
    )
    .await;
    exec(db, "INSERT INTO capability_ids(id,risk,plugin_exposed,plugin_ops_digest) VALUES($1,'write',true,'sha256:' || repeat('a',64)) ON CONFLICT(id) DO NOTHING",vec![OP.into()]).await;
    exec(
        db,
        "INSERT INTO installation_grants(generation_id,capability,plugin_ops_digest,granted_by)
        SELECT $1,id,plugin_ops_digest,$3 FROM capability_ids WHERE id=$2",
        vec![generation.into(), OP.into(), actor.into()],
    )
    .await;
    install
}

#[tokio::test]
async fn r1_deadline_after_a_committed_write_is_partial() {
    let scratch = scratch_or_skip!("receipt_r1");
    let fixture = Fixture::new(&scratch.db).await;
    let (http, reply) = fixture.invoke("after", None, fixture.input("partial")).await;
    assert_eq!(http, StatusCode::CONFLICT, "{reply}");
    assert_eq!(reply["error_code"], "plugin_action_partial");
    let receipt = &reply["details"]["receipt"];
    assert_eq!(receipt["status"], "partial");
    fixture.check_effect(receipt);
    assert_eq!(fixture.issues().await, 1);
    assert_eq!(
        count(
            &scratch.db,
            "SELECT count(*) AS count FROM extension_invocations WHERE error_code='plugin_deadline_exceeded'",
            vec![]
        )
        .await,
        1
    );
    scratch.drop_self().await;
}

#[tokio::test]
async fn r2_write_inside_admission_margin_has_no_effect() {
    let scratch = scratch_or_skip!("receipt_r2");
    let fixture = Fixture::new(&scratch.db).await;
    let (_, reply) = fixture.invoke("before", None, fixture.input("late")).await;
    assert_eq!(reply["error_code"], "plugin_deadline_exceeded", "{reply}");
    assert_eq!(reply["details"]["receipt"]["status"], "failed");
    assert_eq!(reply["details"]["receipt"]["effects"], json!([]));
    assert_eq!(fixture.issues().await, 0);
    // A guest stopped before reaching the host would leave no audited attempt.
    assert_eq!(count(&scratch.db, "SELECT count(*) AS count FROM extension_invocation_calls WHERE op=$1 AND error_code='plugin_deadline_exceeded'", vec![OP.into()]).await, 1);
    scratch.drop_self().await;
}

#[tokio::test]
async fn r3_slow_write_returns_the_created_issue_to_the_guest() {
    let scratch = scratch_or_skip!("receipt_r3");
    let fixture = Fixture::new(&scratch.db).await;
    fixture.slow_writes().await;
    let started = std::time::Instant::now();
    let (http, reply) = fixture.invoke("call", None, fixture.input("slow")).await;
    assert_eq!(http, StatusCode::OK, "{reply}");
    assert!(started.elapsed() >= Duration::from_millis(2500));
    let data = &reply["data"];
    assert_eq!(data["receipt"]["status"], "ok", "{reply}");
    fixture.check_effect(&data["receipt"]);
    assert_eq!(data["output"]["id"], data["receipt"]["effects"][0]["created_id"]);
    assert_eq!(fixture.issues().await, 1);
    scratch.drop_self().await;
}

#[tokio::test]
async fn r4_key_replays_the_complete_success_response() {
    let scratch = scratch_or_skip!("receipt_r4");
    let fixture = Fixture::new(&scratch.db).await;
    let first = fixture.invoke("call", Some("replay"), fixture.input("once")).await;
    let second = fixture.invoke("call", Some("replay"), fixture.input("once")).await;
    assert_eq!(first, second);
    assert_eq!(first.1["data"]["receipt"]["status"], "ok", "{first:?}");
    fixture.check_effect(&first.1["data"]["receipt"]);
    assert_eq!(fixture.issues().await, 1);
    assert_eq!(fixture.guest_runs().await, 1);
    let special = json!({"field": "prefix\0suffix"});
    let echo = fixture.invoke("echo", Some("json"), special.clone()).await;
    assert_eq!(echo.1["data"]["output"], special);
    assert_eq!(fixture.invoke("echo", Some("json"), special).await, echo);
    scratch.drop_self().await;
}

#[tokio::test]
async fn r5_five_requests_win_one_claim() {
    let scratch = scratch_or_skip!("receipt_r5");
    let fixture = Fixture::new(&scratch.db).await;
    fixture.slow_writes().await;
    let replies = futures_util::future::join_all(
        (0..5).map(|_| fixture.invoke("call", Some("race"), fixture.input("one winner"))),
    )
    .await;
    let winner = replies
        .iter()
        .find(|(_, body)| body["data"]["receipt"]["status"] == "ok")
        .expect("winner");
    fixture.check_effect(&winner.1["data"]["receipt"]);
    for reply in &replies {
        if reply != winner {
            assert_eq!(reply.0, StatusCode::CONFLICT);
            assert_eq!(reply.1["error_code"], "plugin_action_in_progress");
            assert_eq!(reply.1["details"]["receipt_id"], winner.1["data"]["receipt"]["id"]);
        }
    }
    assert_eq!(fixture.issues().await, 1);
    assert_eq!(fixture.guest_runs().await, 1);
    scratch.drop_self().await;
}

#[tokio::test]
async fn r6_changed_input_cannot_reuse_the_key() {
    let scratch = scratch_or_skip!("receipt_r6");
    let fixture = Fixture::new(&scratch.db).await;
    let first = fixture.invoke("call", Some("same"), fixture.input("first")).await;
    assert_eq!(first.1["data"]["receipt"]["status"], "ok", "{first:?}");
    let (http, reply) = fixture.invoke("call", Some("same"), fixture.input("changed")).await;
    assert_eq!(http, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply["error_code"], "idempotency_key_reused");
    assert_eq!(fixture.issues().await, 1);
    assert_eq!(fixture.guest_runs().await, 1);
    scratch.drop_self().await;
}

#[tokio::test]
async fn r7_lost_invocation_leaves_a_live_write_and_an_unknown_replay() {
    let scratch = scratch_or_skip!("receipt_r7");
    let fixture = Fixture::new(&scratch.db).await;
    fixture.slow_writes().await;
    let run = fixture.invoke("call", Some("lost"), fixture.input("detached"));
    {
        tokio::pin!(run);
        // Observe a journaled write while the real handler is sleeping inside the INSERT.
        let dispatched = async {
            loop {
                if count(&scratch.db, "SELECT count(*) AS count FROM pg_stat_activity WHERE datname=current_database() AND wait_event='PgSleep'",vec![]).await == 1 { break; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            reply = &mut run => panic!("unexpected completion before cancellation: {reply:?}"),
            result = tokio::time::timeout(Duration::from_secs(8), dispatched) => result.expect("write started"),
        }
    }
    exec(
        &scratch.db,
        "UPDATE extension_action_receipts SET lease_until=now()-interval '1 second' WHERE idempotency_key='lost'",
        vec![],
    )
    .await;
    let first = fixture.invoke("call", Some("lost"), fixture.input("detached")).await;
    assert_eq!(first.0, StatusCode::CONFLICT);
    assert_eq!(first.1["error_code"], "plugin_action_unknown");
    assert_eq!(first.1["details"]["receipt"]["status"], "unknown");
    assert_eq!(first.1["details"]["receipt"]["effects"][0]["state"], "unknown");
    tokio::time::timeout(Duration::from_secs(5), async {
        while count(
            &scratch.db,
            "SELECT count(*) AS count FROM extension_action_receipts WHERE effects->0->>'state'='ok'",
            vec![],
        )
        .await
            == 0
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("detached write committed and finalized its own journal entry");
    assert_eq!(
        fixture.invoke("call", Some("lost"), fixture.input("detached")).await,
        first
    );
    assert_eq!(fixture.issues().await, 1);
    assert_eq!(fixture.guest_runs().await, 0);
    scratch.drop_self().await;
}

/// A business refusal comes back as HTTP 200. A lost acknowledgement comes after
/// the handler committed. Compare both receipts with the actual issue count.
#[tokio::test]
async fn rejected_and_uncertain_writes_have_distinct_receipts() {
    let scratch = scratch_or_skip!("receipt_refusals");
    let mut fixture = Fixture::new(&scratch.db).await;
    let (_, rejected) = fixture.invoke("call", None, fixture.input("")).await;
    assert_eq!(rejected["details"]["receipt"]["status"], "failed", "{rejected}");
    assert_eq!(rejected["details"]["receipt"]["effects"][0]["state"], "rejected");
    assert_eq!(fixture.issues().await, 0);

    fixture.router = fixture.router.layer(middleware::map_response(
        |response: axum::response::Response| async move {
            assert_eq!(response.status(), StatusCode::CREATED);
            crate::error::ApiError::internal().into_response()
        },
    ));
    let reply = fixture
        .invoke("call", Some("lost-ack"), fixture.input("committed"))
        .await;
    assert_eq!(reply.0, StatusCode::CONFLICT);
    assert_eq!(reply.1["error_code"], "plugin_action_unknown");
    assert_eq!(reply.1["details"]["receipt"]["effects"][0]["state"], "unknown");
    assert_eq!(
        fixture
            .invoke("call", Some("lost-ack"), fixture.input("committed"))
            .await,
        reply
    );
    assert_eq!(fixture.issues().await, 1);
    scratch.drop_self().await;
}

/// The handler has committed, but it cannot finalize the journal until after the wait budget.
/// A late settlement must leave the receipt, its journal, and its replay in agreement.
#[tokio::test]
async fn write_ceiling_preserves_the_commit_and_unknown_journal_state() {
    use sea_orm::TransactionTrait;

    let scratch = scratch_or_skip!("receipt_ceiling");
    let mut fixture = Fixture::new(&scratch.db).await;
    let db = scratch.db.clone();
    fixture.router = fixture
        .router
        .layer(middleware::map_response(move |response: axum::response::Response| {
            let db = db.clone();
            async move {
                assert_eq!(response.status(), StatusCode::CREATED);
                let tx = db.begin().await.expect("lock transaction");
                tx.execute_unprepared(
                    "SELECT id FROM extension_action_receipts WHERE idempotency_key='ceiling' FOR UPDATE",
                )
                .await
                .expect("lock receipt");
                // Release the handler immediately and hold its settlement behind the receipt lock.
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(8250)).await;
                    tx.commit().await.expect("release receipt");
                });
                response
            }
        }));
    let reply = fixture
        .invoke("call", Some("ceiling"), fixture.input("committed"))
        .await;
    assert_eq!(reply.0, StatusCode::CONFLICT, "{reply:?}");
    assert_eq!(reply.1["details"]["receipt"]["effects"][0]["state"], "unknown");
    assert_eq!(fixture.issues().await, 1);
    assert_eq!(count(&scratch.db, "SELECT count(*) AS count FROM extension_action_receipts WHERE effects->0->>'state'='unknown' AND status='unknown'", vec![]).await, 1);
    assert_eq!(
        fixture
            .invoke("call", Some("ceiling"), fixture.input("committed"))
            .await,
        reply
    );
    scratch.drop_self().await;
}
