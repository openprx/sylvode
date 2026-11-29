//! Real-router event boundaries against a migrated scratch `PostgreSQL` database.
#![allow(
    clippy::indexing_slicing,
    clippy::print_stderr,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::large_futures
)]
use crate::item_api_tests::{Answer, Api, exec};
use axum::{
    body::{Body, BodyDataStream, to_bytes},
    http::{Request, StatusCode},
    response::Response,
};
use futures_util::StreamExt as _;
use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

struct Rig {
    api: Api,
    form: Uuid,
    package: Uuid,
    rule: Uuid,
    record: Uuid,
}
const KEY: &str = "alerts";

fn rule(write: &str) -> Value {
    json!({"subscription":"order_events","write":write,"field":"status","from":null,"to":["paid"],"kind":"paid","sound":"bell","notify_actor":false,"enabled":true})
}
fn save(generation: i64, rules: Vec<Value>) -> Value {
    json!({"request_id":Uuid::new_v4(),"expected_generation":generation,"rules":Value::Array(rules)})
}
fn rules_url(api: &Api, key: &str) -> String {
    format!("/api/v1/projects/{}/plugin-packages/{key}/event-rules", api.project)
}
async fn binding(api: &Api, key: &str) -> Uuid {
    let id = Uuid::new_v4();
    let manifest = json!({"schema_version":"sylvode.plugin.v3","key":key,"name":"Alerts","version":"1.0.0","publisher":"Test","host_protocol":{"min":3,"max":3},
        "profile":"ui","bridge_version":2,"entry":{"path":"panel.html","size":1,"sha256":"0".repeat(64)},"capabilities":[],
        "contributions":[{"id":"alerts","kind":"background","slot":"workspace.background","label":"Alerts","view":"background"}],
        "reads":[{"id":"orders","form_key":"order","fields":["status","name"]}],
        "events":[{"id":"order_events","read":"orders","on":["created","changed"],"fields":["status"]}],
        "kinds":[{"key":"paid","label":{"en":"Paid"},"subscription":"order_events","sound":"bell","templates":[{"id":"default","en":"Paid {name}"}]}]});
    exec(&api.db,"INSERT INTO form_plugin_packages(id,project_id,key,version,manifest,package_sha256,wasm_bytes,html,installed_by)
          VALUES($1,$2,$3,'1.0.0',$4,repeat('0',64),'','x',$5)",vec![id.into(),api.project.into(),key.into(),manifest.into(),api.alice.into()]).await;
    exec(
        &api.db,
        "INSERT INTO form_plugin_bindings(project_id,key,package_id,generation,grants) VALUES($1,$2,$3,1,
          ARRAY['ui.display','events:order_events','read:orders','ui.notify'])",
        vec![api.project.into(), key.into(), id.into()],
    )
    .await;
    id
}
impl Rig {
    async fn new(label: &str) -> Option<Self> {
        if std::env::var("SV_FORM_PLUGIN_EXTENSIONS_ENABLED").as_deref() != Ok("1")
            || std::env::var("SV_FORM_PLUGIN_PACKAGES_ENABLED").as_deref() != Ok("1")
        {
            eprintln!("SKIPPED: enable both protocol 3 plugin switches to exercise the event routes");
            return None;
        }
        let api = Api::new(label).await?;
        let form = Uuid::new_v4();
        let schema = json!({"fields":[{"key":"status","field_id":"fld_status","type":"single_select","label":"Status","options":["open","paid"]},
          {"key":"name","field_id":"fld_order_name","type":"text","label":"Name"}]});
        exec(
            &api.db,
            "INSERT INTO project_forms(id,workspace_id,project_id,key,name,schema,title_template)
         VALUES($1,$2,$3,'order','Order',$4,'{name}')",
            vec![form.into(), api.ws.into(), api.project.into(), schema.into()],
        )
        .await;
        let package = binding(&api, KEY).await;
        let result = api
            .put(
                &rules_url(&api, KEY),
                api.alice,
                save(1, vec![rule("created"), rule("changed")]),
            )
            .await;
        assert_eq!(result.code(), Some(0), "{}", result.body);
        let rule = Uuid::parse_str(result.data()["rules"][1]["id"].as_str().expect("rule id")).expect("uuid");
        let record = Uuid::new_v4();
        exec(
            &api.db,
            "INSERT INTO form_records(id,workspace_id,project_id,form_id,title,values,created_by)
         VALUES($1,$2,$3,$4,'Table 7','{\"name\":\"Table 7\",\"status\":\"open\"}',$5)",
            vec![
                record.into(),
                api.ws.into(),
                api.project.into(),
                form.into(),
                api.alice.into(),
            ],
        )
        .await;
        Some(Self {
            api,
            form,
            package,
            rule,
            record,
        })
    }
    fn path(&self, suffix: &str) -> String {
        format!("/api/v1/workspaces/{}/plugin-events/{suffix}", self.api.ws)
    }
    async fn raw(&self, header: Option<(&str, String)>) -> Response {
        let mut builder = Request::builder().uri(self.path("stream"));
        if let Some((name, value)) = header {
            builder = builder.header(name, value);
        }
        self.api
            .router
            .clone()
            .oneshot(builder.body(Body::empty()).expect("request"))
            .await
            .expect("response")
    }
    async fn stream(&self, user: Uuid) -> BodyDataStream {
        let response = self
            .raw(Some(("authorization", format!("Bearer {}", Api::token(user)))))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        response.into_body().into_data_stream()
    }
    async fn check(&self) -> Answer {
        let tuple = json!({"project_id":self.api.project,"key":KEY,"package_id":self.package,"generation":2,"rule":self.rule,"record_id":self.record});
        self.api
            .post(&self.path("check"), self.api.bob, json!({"items":[tuple]}))
            .await
    }
    async fn status(&self, value: &str) {
        exec(
            &self.api.db,
            "UPDATE form_records SET values=jsonb_set(values,'{status}',to_jsonb($2::text)),updated_by=$3 WHERE id=$1",
            vec![self.record.into(), value.into(), self.api.alice.into()],
        )
        .await;
    }
    async fn policy(&self, value: Value) {
        exec(&self.api.db,"INSERT INTO form_permissions(workspace_id,project_id,form_id,subject_type,subject_id,policy) VALUES($1,$2,$3,'role','member',$4)
            ON CONFLICT(form_id,subject_type,subject_id) DO UPDATE SET policy=excluded.policy",vec![self.api.ws.into(),self.api.project.into(),self.form.into(),value.into()]).await;
    }
}
async fn next(stream: &mut BodyDataStream, name: &str) -> Value {
    let chunk = tokio::time::timeout(Duration::from_secs(4), stream.next())
        .await
        .expect("bounded SSE frame")
        .expect("open")
        .expect("bytes");
    let text = std::str::from_utf8(&chunk).expect("utf8");
    assert!(text.starts_with(&format!("event: {name}\n")), "{text}");
    serde_json::from_str(text.lines().find_map(|s| s.strip_prefix("data: ")).expect("data")).expect("json")
}
async fn fence(r: &Rig) {
    exec(
        &r.api.db,
        "SELECT pg_notify('sv_plugin_resync',jsonb_build_object('w',$1::uuid,'u',$2::uuid)::text)",
        vec![r.api.ws.into(), r.api.bob.into()],
    )
    .await;
}

#[tokio::test]
async fn delivery_checks_policy_even_for_already_queued_events() {
    let Some(r) = Rig::new("pe1_delivery").await else {
        return;
    };
    let discovery = r
        .api
        .get(&format!("/api/v1/workspaces/{}/plugin-background", r.api.ws), r.api.bob)
        .await;
    let item = &discovery.data()["items"][0];
    assert_eq!(item["subscriptions"], json!([{"id":"order_events","read":"orders"}]));
    assert_eq!(item["kinds"][0]["templates"][0]["en"], "Paid {name}");
    let entry = r
        .api
        .get(
            &format!(
                "/api/v1/projects/{}/plugin-contributions/alerts/alerts/entry",
                r.api.project
            ),
            r.api.bob,
        )
        .await;
    assert_eq!(
        entry.data()["item"]["contribution"]["slot"],
        "workspace.background",
        "{}",
        entry.body
    );
    let mut stream = r.stream(r.api.bob).await;
    r.status("paid").await;
    assert_eq!(next(&mut stream, "plugin_event").await["to"], "paid");
    r.status("open").await;
    r.status("paid").await;
    r.policy(json!({"fields":{"status":{"read":false}}})).await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    r.status("open").await;
    r.status("paid").await;
    fence(&r).await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    drop(stream);
    r.api.finish().await;
}
#[tokio::test]
async fn check_redacts_templates_and_denies_changed_authority() {
    let Some(r) = Rig::new("pe1_check").await else {
        return;
    };
    assert_eq!(
        r.check().await.data()["items"][0],
        json!({"allowed":true,"title":"Table 7","values":{"name":"Table 7"}})
    );
    r.policy(json!({"fields":{"name":{"read":false}}})).await;
    let got = r.check().await;
    assert_eq!(got.data()["items"][0]["allowed"], true);
    assert_eq!(got.data()["items"][0]["values"], json!({}));
    assert_ne!(got.data()["items"][0]["title"], "Table 7");
    let email_url = "/api/v1/auth/me/preferences";
    let sound_url = "/api/v1/me/notification-prefs/plugin-sound";
    let email = json!({"notification_prefs":{"email_notification":false,"daily_digest":false,"mention_only":true,"language":"zh"}});
    assert_eq!(
        r.api.get(email_url, r.api.bob).await.data()["notification_prefs"]["plugin_sound"],
        json!({"muted":false,"volume":70})
    );
    assert_eq!(
        r.api
            .call(
                axum::http::Method::PATCH,
                sound_url,
                r.api.bob,
                Some(json!({"volume":40}))
            )
            .await
            .code(),
        Some(0)
    );
    assert_eq!(
        r.api.put(email_url, r.api.bob, email).await.data()["notification_prefs"]["plugin_sound"],
        json!({"muted":false,"volume":40})
    );
    assert_eq!(
        r.api
            .call(
                axum::http::Method::PATCH,
                sound_url,
                r.api.bob,
                Some(json!({"muted":true}))
            )
            .await
            .data(),
        &json!({"muted":true,"volume":40})
    );
    let prefs = r.api.get(email_url, r.api.bob).await;
    assert_eq!(prefs.data()["notification_prefs"]["mention_only"], true);
    for policy in [
        json!({"record_scope":"own"}),
        json!({"fields":{"status":{"read":false}}}),
        json!({"actions":{"form.view":false}}),
    ] {
        r.policy(policy).await;
        assert_eq!(r.check().await.data()["items"], json!([{"allowed":false}]));
    }
    exec(
        &r.api.db,
        "DELETE FROM workspace_members WHERE user_id=$1 AND workspace_id=$2",
        vec![r.api.bob.into(), r.api.ws.into()],
    )
    .await;
    assert_eq!(r.check().await.data()["items"], json!([{"allowed":false}]));
    r.api.finish().await;
}
#[tokio::test]
async fn revocation_invalidates_queued_binding_and_closes_session() {
    let Some(r) = Rig::new("pe1_revoke").await else {
        return;
    };
    let mut stream = r.stream(r.api.bob).await;
    r.status("paid").await;
    exec(
        &r.api.db,
        "UPDATE form_plugin_bindings SET grants=ARRAY['ui.display'],generation=generation+1 WHERE project_id=$1",
        vec![r.api.project.into()],
    )
    .await;
    let changed = next(&mut stream, "bindings_changed").await;
    assert_eq!(changed["key"], KEY);
    assert_eq!(r.check().await.data()["items"], json!([{"allowed":false}]));
    exec(
        &r.api.db,
        "UPDATE users SET session_version=session_version+1 WHERE id=$1",
        vec![r.api.bob.into()],
    )
    .await;
    assert_eq!(next(&mut stream, "revoked").await, json!({"reason":"session"}));
    assert!(stream.next().await.is_none());
    r.api.finish().await;
}
#[tokio::test]
async fn console_only_returns_raw_status_and_caps_the_fifth_stream() {
    let Some(r) = Rig::new("pe1_exposure").await else {
        return;
    };
    api::catalogue::boot::check(crate::router::ROUTER_SOURCES, &r.api.db)
        .await
        .expect("catalogue agrees with real router");
    for (header, status, code) in [
        (None, 401, "unauthenticated"),
        (
            Some(("cookie", "sv_site_v=visitor".to_owned())),
            403,
            "console_session_required",
        ),
        (
            Some((
                "authorization",
                format!("Bearer {}{}", platform::BOT_TOKEN_PREFIX, "0".repeat(64)),
            )),
            403,
            "console_session_required",
        ),
        (
            Some(("authorization", "Bearer sva_delegated".to_owned())),
            403,
            "console_session_required",
        ),
        (
            Some(("authorization", format!("Bearer {}", Api::token(r.api.carol)))),
            403,
            "not_a_member",
        ),
    ] {
        let response = r.raw(header).await;
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()["content-type"], "application/json");
        let body = to_bytes(response.into_body(), 1024).await.expect("refusal");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("json"),
            json!({"code":code})
        );
    }
    let mut streams = Vec::new();
    for _ in 0..4 {
        streams.push(r.stream(r.api.bob).await);
    }
    let refusal = r
        .raw(Some(("authorization", format!("Bearer {}", Api::token(r.api.bob)))))
        .await;
    assert_eq!(refusal.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(refusal.headers().contains_key("retry-after"));
    drop(streams);
    r.api.finish().await;
}
#[tokio::test]
async fn overflow_and_reset_have_no_identifiers_and_skip_hidden_bindings() {
    let Some(r) = Rig::new("pe1_overflow").await else {
        return;
    };
    let mut stream = r.stream(r.api.bob).await;
    let overflow = || {
        exec(
            &r.api.db,
            "INSERT INTO form_records(workspace_id,project_id,form_id)
             SELECT $1,$2,$3 FROM generate_series(1,257)",
            vec![r.api.ws.into(), r.api.project.into(), r.form.into()],
        )
    };
    overflow().await;
    assert_eq!(next(&mut stream, "reset").await, json!({}));
    r.policy(json!({"fields":{"status":{"read":false}}})).await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    exec(
        &r.api.db,
        "UPDATE form_records SET values=jsonb_set(values,'{status}','\"paid\"')
         WHERE id IN (SELECT id FROM form_records WHERE form_id=$1 ORDER BY id LIMIT 40)",
        vec![r.form.into()],
    )
    .await;
    assert_eq!(next(&mut stream, "reset").await, json!({}));
    exec(&r.api.db,"INSERT INTO form_plugin_user_preferences(user_id,project_id,key,contribution_id,hidden) VALUES($1,$2,'alerts','alerts',true)",vec![r.api.bob.into(),r.api.project.into()]).await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    overflow().await;
    fence(&r).await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    drop(stream);
    r.api.finish().await;
}
#[tokio::test]
async fn logical_create_fires_once_and_rollback_is_silent() {
    let Some(r) = Rig::new("pe1_creation").await else {
        return;
    };
    let mut stream = r.stream(r.api.bob).await;
    let id = Uuid::new_v4();
    let tx = r.api.db.begin().await.expect("transaction");
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO form_records(id,workspace_id,project_id,form_id,created_by) VALUES($1,$2,$3,$4,$5)",
        vec![
            id.into(),
            r.api.ws.into(),
            r.api.project.into(),
            r.form.into(),
            r.api.alice.into(),
        ],
    ))
    .await
    .expect("insert");
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET values='{\"status\":\"paid\"}' WHERE id=$1",
        vec![id.into()],
    ))
    .await
    .expect("initialization");
    tx.commit().await.expect("commit");
    let got = next(&mut stream, "plugin_event").await;
    assert_eq!(got["write"], "created");
    assert_eq!(got["record_id"], json!(id));
    assert_eq!(got["to"], "paid");
    let tx = r.api.db.begin().await.expect("transaction");
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET values='{\"status\":\"paid\"}' WHERE id=$1",
        vec![r.record.into()],
    ))
    .await
    .expect("change");
    tx.rollback().await.expect("rollback");
    fence(&r).await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    drop(stream);
    r.api.finish().await;
}
#[tokio::test]
async fn replacement_field_with_same_options_stales_rule() {
    let Some(r) = Rig::new("pe1_stale").await else {
        return;
    };
    let mut stream = r.stream(r.api.bob).await;
    exec(
        &r.api.db,
        "UPDATE project_forms SET schema=jsonb_set(schema,'{fields,0,field_id}','\"fld_replacement\"') WHERE id=$1",
        vec![r.form.into()],
    )
    .await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    let result = r.api.get(&rules_url(&r.api, KEY), r.api.alice).await;
    assert_eq!(result.data()["rules"][1]["stale"], true);
    assert_eq!(r.check().await.data()["items"], json!([{"allowed":false}]));
    r.status("paid").await;
    fence(&r).await;
    assert_eq!(next(&mut stream, "resync").await, json!({}));
    drop(stream);
    r.api.finish().await;
}
#[tokio::test]
async fn two_bindings_competing_for_last_rule_slot_serialize() {
    let Some(r) = Rig::new("pe1_budget").await else {
        return;
    };
    binding(&r.api, "right").await;
    binding(&r.api, "last").await;
    let left = rules_url(&r.api, KEY);
    let right = rules_url(&r.api, "right");
    let last = rules_url(&r.api, "last");
    assert_eq!(
        r.api
            .put(&left, r.api.alice, save(2, vec![rule("changed"); 32]))
            .await
            .code(),
        Some(0)
    );
    assert_eq!(
        r.api
            .put(&right, r.api.alice, save(1, vec![rule("changed"); 31]))
            .await
            .code(),
        Some(0)
    );
    let request = save(1, vec![]);
    let first = r.api.put(&last, r.api.alice, request.clone()).await;
    assert_eq!(first.code(), Some(0));
    assert_eq!(
        r.api.put(&last, r.api.alice, request.clone()).await.data(),
        first.data()
    );
    let mut reused = request;
    reused["expected_generation"] = json!(2);
    assert_eq!(
        r.api.put(&last, r.api.alice, reused).await.body["code"],
        "request_id_reused"
    );
    assert_eq!(
        r.api.put(&last, r.api.alice, save(1, vec![])).await.body["code"],
        "stale_binding"
    );
    let (a, b) = tokio::join!(
        r.api.put(&right, r.api.alice, save(2, vec![rule("changed"); 32])),
        r.api.put(&last, r.api.alice, save(2, vec![rule("changed")]))
    );
    assert!(
        (a.code() == Some(0) && b.body["code"] == "rule_budget_exceeded")
            || (b.code() == Some(0) && a.body["code"] == "rule_budget_exceeded"),
        "{} {}",
        a.body,
        b.body
    );
    assert_eq!(
        r.api
            .db_count(
                "SELECT count(*) AS n FROM form_plugin_event_rules WHERE form_id=$1 AND enabled",
                r.form
            )
            .await,
        64
    );
    r.api.finish().await;
}
