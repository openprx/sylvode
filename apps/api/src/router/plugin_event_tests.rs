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

#[tokio::test]
async fn membership_replacement_ends_the_old_stream_before_queued_delivery() {
    let Some(r) = Rig::new("pe1_rejoin").await else { return };
    let mut stream = r.stream(r.api.bob).await;
    r.status("paid").await;
    exec(
        &r.api.db,
        "DELETE FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
        vec![r.api.ws.into(), r.api.bob.into()],
    )
    .await;
    r.status("open").await;
    r.status("paid").await;
    exec(
        &r.api.db,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'member')",
        vec![r.api.ws.into(), r.api.bob.into()],
    )
    .await;
    // If the pump saw the removal before re-entry it already sent revoked.
    let bytes = tokio::time::timeout(Duration::from_secs(4), stream.next())
        .await
        .expect("terminal deadline")
        .expect("terminal event")
        .expect("body");
    let text = std::str::from_utf8(&bytes).expect("utf8");
    assert!(
        text.starts_with("event: lagged\n") || text.starts_with("event: revoked\n"),
        "{text}"
    );
    assert!(stream.next().await.is_none());
    r.api.finish().await;
}

#[tokio::test]
async fn atomic_membership_replacement_is_caught_by_the_version_comparison() {
    let Some(r) = Rig::new("pe1_replace").await else { return };
    let mut stream = r.stream(r.api.bob).await;
    // Removal and re-entry commit together, so no poll can observe the absence: only the
    // membership row version tells the replacement apart.
    let tx = r.api.db.begin().await.expect("begin");
    for (sql, values) in [
        (
            "DELETE FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
            vec![r.api.ws.into(), r.api.bob.into()],
        ),
        (
            "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'member')",
            vec![r.api.ws.into(), r.api.bob.into()],
        ),
    ] {
        tx.execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
            .await
            .expect("replace");
    }
    tx.commit().await.expect("commit");
    let terminal = loop {
        let bytes = tokio::time::timeout(Duration::from_secs(4), stream.next())
            .await
            .expect("terminal deadline")
            .expect("terminal event")
            .expect("body");
        let text = std::str::from_utf8(&bytes).expect("utf8").to_owned();
        if !text.starts_with("event: resync\n") && !text.starts_with("event: reset\n") {
            break text;
        }
    };
    assert!(terminal.starts_with("event: lagged\n"), "{terminal}");
    assert!(stream.next().await.is_none());
    r.api.finish().await;
}

#[tokio::test]
async fn a_version_change_after_the_snapshot_discards_the_whole_batch() {
    let Some(r) = Rig::new("pe1_discard").await else { return };
    assert_eq!(r.check().await.data()["items"][0]["allowed"], true);
    // The writer changes the record (not its authorization) and holds `form_permissions`, which
    // the batch reads only after its snapshot query; it commits once the batch waits on it, so
    // the snapshot predates the change and the fresh comparison sees it.
    let writer = r.api.db.begin().await.expect("begin");
    for sql in [
        "UPDATE form_records SET title='Table 7b' WHERE id=$1",
        "LOCK TABLE form_permissions IN ACCESS EXCLUSIVE MODE",
    ] {
        let values = if sql.contains("$1") {
            vec![r.record.into()]
        } else {
            vec![]
        };
        writer
            .execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
            .await
            .expect("writer");
    }
    let release = async {
        for _ in 0..400 {
            let waiting = r
                .api
                .db
                .query_one(Statement::from_string(
                    DbBackend::Postgres,
                    "SELECT count(*)::bigint AS n FROM pg_locks l JOIN pg_class c ON c.oid=l.relation
                     WHERE c.relname='form_permissions' AND NOT l.granted",
                ))
                .await
                .expect("locks")
                .expect("row")
                .try_get::<i64>("", "n")
                .expect("n");
            if waiting > 0 {
                writer.commit().await.expect("commit");
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        writer.rollback().await.expect("rollback");
        false
    };
    let (answer, released) = tokio::join!(r.check(), release);
    assert!(released, "the batch never reached the held table");
    assert_eq!(answer.data()["items"], json!([{"allowed":false}]), "{}", answer.body);
    assert_eq!(r.check().await.data()["items"][0]["allowed"], true);
    r.api.finish().await;
}

#[tokio::test]
async fn last_binding_withdrawn_at_full_queue_ends_the_stream() {
    let Some(r) = Rig::new("pe1_queue_full").await else {
        return;
    };
    let mut slow = r.stream(r.api.bob).await;
    let mut observer = r.stream(r.api.alice).await;
    // Extra serial distinguishes all 64 NOTIFY payloads within this transaction.
    exec(
        &r.api.db,
        "SELECT pg_notify('sv_plugin_resync',jsonb_build_object('w',$1::uuid,'u',$2::uuid,'serial',i)::text)
         FROM generate_series(1,64) i",
        vec![r.api.ws.into(), r.api.bob.into()],
    )
    .await;
    exec(
        &r.api.db,
        "UPDATE form_plugin_bindings SET grants='{}',generation=generation+1 WHERE project_id=$1 AND key=$2",
        vec![r.api.project.into(), KEY.into()],
    )
    .await;
    assert_eq!(next(&mut observer, "bindings_changed").await["key"], KEY);
    assert_eq!(next(&mut slow, "lagged").await, json!({}));
    assert!(slow.next().await.is_none());
    drop(observer);
    r.api.finish().await;
}

/// A request with an explicit bearer and JSON body; the envelope or `null`.
async fn send(r: &Rig, method: &str, uri: &str, bearer: Option<&str>, body: Value) -> Value {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = r
        .api
        .router
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("response");
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}
/// One console sign-in of bob through the real login route: (access, refresh).
async fn console_login(r: &Rig) -> (String, String) {
    let email = format!("bob-{}@items.test", r.api.bob);
    let reply = send(
        r,
        "POST",
        "/api/v1/auth/login",
        None,
        json!({"email": email, "password": "console-password-1"}),
    )
    .await;
    assert_eq!(reply["code"], 0, "{reply}");
    let tokens = &reply["data"]["tokens"];
    (
        tokens["access_token"].as_str().expect("access").to_owned(),
        tokens["refresh_token"].as_str().expect("refresh").to_owned(),
    )
}
async fn stream_as(r: &Rig, access: &str) -> BodyDataStream {
    let response = r.raw(Some(("authorization", format!("Bearer {access}")))).await;
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().into_data_stream()
}

#[tokio::test]
async fn ordinary_logout_ends_only_that_sessions_stream_and_refresh() {
    let Some(r) = Rig::new("pe1_logout").await else { return };
    let hash = bcrypt::hash("console-password-1", 4).expect("hash");
    exec(
        &r.api.db,
        "UPDATE users SET password_hash=$1 WHERE id=$2",
        vec![hash.into(), r.api.bob.into()],
    )
    .await;
    let (gone, gone_refresh) = console_login(&r).await;
    let (kept, kept_refresh) = console_login(&r).await;
    let mut ended = stream_as(&r, &gone).await;
    let mut open = stream_as(&r, &kept).await;
    let reply = send(&r, "POST", "/api/v1/auth/logout", Some(&gone), json!({})).await;
    assert_eq!(reply["code"], 0, "{reply}");
    assert_eq!(next(&mut ended, "revoked").await, json!({"reason":"session"}));
    assert!(ended.next().await.is_none());
    let again = r.raw(Some(("authorization", format!("Bearer {gone}")))).await;
    assert_eq!(again.status(), StatusCode::UNAUTHORIZED);
    let refused = send(
        &r,
        "POST",
        "/api/v1/auth/refresh",
        None,
        json!({"refresh_token": gone_refresh}),
    )
    .await;
    assert_ne!(refused["code"], 0, "{refused}");
    // The other sign-in outlives at least one 2 s boundary check and still refreshes.
    if let Ok(Some(chunk)) = tokio::time::timeout(Duration::from_millis(2500), open.next()).await {
        let bytes = chunk.expect("bytes");
        let text = std::str::from_utf8(&bytes).expect("utf8");
        assert!(
            !text.starts_with("event: revoked") && !text.starts_with("event: lagged"),
            "{text}"
        );
    }
    let renewed = send(
        &r,
        "POST",
        "/api/v1/auth/refresh",
        None,
        json!({"refresh_token": kept_refresh}),
    )
    .await;
    assert_eq!(renewed["code"], 0, "{renewed}");
    let access = renewed["data"]["tokens"]["access_token"].as_str().expect("access");
    drop(stream_as(&r, access).await);
    assert_eq!(
        r.api
            .db_count("SELECT session_version AS n FROM users WHERE id=$1", r.api.bob)
            .await,
        0
    );
    drop(open);
    r.api.finish().await;
}

#[tokio::test]
async fn mixed_check_preserves_order_denial_shape_and_batch_limit() {
    let Some(r) = Rig::new("pe1_mixed").await else { return };
    r.policy(json!({"record_scope":"own"})).await;
    let owned = Uuid::new_v4();
    exec(
        &r.api.db,
        "INSERT INTO form_records(id,workspace_id,project_id,form_id,title,values,created_by)
         VALUES($1,$2,$3,$4,'Mine','{}',$5)",
        vec![
            owned.into(),
            r.api.ws.into(),
            r.api.project.into(),
            r.form.into(),
            r.api.bob.into(),
        ],
    )
    .await;
    let tuple = |record: Uuid| {
        json!({
            "project_id": r.api.project, "key": KEY, "package_id": r.package,
            "generation": 2, "rule": r.rule, "record_id": record,
        })
    };
    let pattern = [tuple(owned), tuple(Uuid::new_v4()), tuple(r.record), tuple(owned)];
    let mut batch: Vec<_> = pattern.iter().cycle().take(16).cloned().collect();
    let reply = r.api.post(&r.path("check"), r.api.bob, json!({"items":batch})).await;
    let allowed = json!({"allowed":true,"title":"Mine","values":{}});
    let denied = json!({"allowed":false});
    let expected: Vec<_> = [allowed.clone(), denied.clone(), denied, allowed]
        .into_iter()
        .cycle()
        .take(16)
        .collect();
    assert_eq!(reply.data()["items"], json!(expected), "{}", reply.body);
    batch.push(tuple(owned));
    let refused = r.api.post(&r.path("check"), r.api.bob, json!({"items":batch})).await;
    assert_eq!(refused.body["error_code"], "invalid_update", "{}", refused.body);
    r.api.finish().await;
}

#[tokio::test]
async fn settings_only_restores_currently_authorized_hidden_bindings() {
    let Some(r) = Rig::new("pe1_hidden").await else { return };
    let path = format!("/api/v1/workspaces/{}/plugin-background", r.api.ws);
    let settings = format!("{path}?include_hidden=true");
    exec(
        &r.api.db,
        "INSERT INTO form_plugin_user_preferences(user_id,project_id,key,contribution_id,hidden)
         VALUES($1,$2,'alerts','alerts',true)",
        vec![r.api.bob.into(), r.api.project.into()],
    )
    .await;
    assert_eq!(r.api.get(&path, r.api.bob).await.data()["items"], json!([]));
    let answer = r.api.get(&settings, r.api.bob).await;
    assert_eq!(answer.data()["items"][0]["preference"]["hidden"], true);
    r.policy(json!({"actions":{"form.view":false}})).await;
    assert_eq!(r.api.get(&settings, r.api.bob).await.data()["items"], json!([]));
    r.api.finish().await;
}

async fn add_second_subscription(r: &Rig) -> Uuid {
    let second = Uuid::max();
    exec(
        &r.api.db,
        "INSERT INTO project_forms(id,workspace_id,project_id,key,name,schema)
         SELECT $1,workspace_id,project_id,'private','Private',schema FROM project_forms WHERE id=$2",
        vec![second.into(), r.form.into()],
    )
    .await;
    let read = json!([{"id":"private","form_key":"private","fields":["status"]}]);
    let sub = json!([{"id":"private_events","read":"private","on":["changed"],"fields":["status"]}]);
    let kind = json!([{"key":"secret","label":{"en":"Private"},"subscription":"private_events","sound":"bell","templates":[{"id":"default","en":"Private"}]}]);
    exec(
        &r.api.db,
        "UPDATE form_plugin_packages SET manifest=manifest || jsonb_build_object('reads',$2::jsonb || (manifest->'reads'),
           'events',$3::jsonb || (manifest->'events'),
           'kinds',$4::jsonb || (manifest->'kinds')) WHERE id=$1",
        vec![r.package.into(),read.into(),sub.into(),kind.into()],
    ).await;
    second
}

#[tokio::test]
async fn discovery_and_entry_agree_when_only_one_granted_form_is_readable() {
    let Some(r) = Rig::new("pe1_grants").await else { return };
    let second = add_second_subscription(&r).await;
    exec(
        &r.api.db,
        "UPDATE form_plugin_bindings SET grants=grants || ARRAY['read:private','events:private_events'],generation=generation+1 WHERE project_id=$1",
        vec![r.api.project.into()],
    ).await;
    exec(
        &r.api.db,
        "INSERT INTO form_permissions(workspace_id,project_id,form_id,subject_type,subject_id,policy)
         VALUES($1,$2,$3,'role','member',$4)",
        vec![
            r.api.ws.into(),
            r.api.project.into(),
            second.into(),
            json!({"actions":{"form.view":false}}).into(),
        ],
    )
    .await;
    let item = r
        .api
        .get(&format!("/api/v1/workspaces/{}/plugin-background", r.api.ws), r.api.bob)
        .await;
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
    let grants = item.data()["items"][0]["grants"].as_array().expect("visible grants");
    assert!(grants.contains(&json!("read:orders")));
    assert!(!grants.contains(&json!("read:private")));
    assert_eq!(json!(grants), entry.data()["item"]["grants"]);
    r.api.finish().await;
}

#[tokio::test]
async fn bind_and_rule_save_lock_both_forms_in_id_order() {
    let Some(r) = Rig::new("pe1_form_order").await else {
        return;
    };
    let second = add_second_subscription(&r).await;
    for bind in [true, false] {
        let held = api::locks::begin(&r.api.db, r.api.ws, api::locks::WsMode::Key)
            .await
            .expect("workspace key")
            .forms(&[second], false, true)
            .await
            .expect("later form");
        let write = async {
            if bind {
                let path = format!("/api/v1/projects/{}/plugin-packages/{KEY}/binding", r.api.project);
                let request = json!({
                    "package_id": r.package, "expected_generation": 2, "request_id": Uuid::new_v4(),
                    "grants": ["ui.display","ui.notify","events:order_events","read:orders","events:private_events","read:private"],
                });
                r.api.post(&path, r.api.alice, request).await
            } else {
                let mut private = rule("changed");
                private["subscription"] = json!("private_events");
                private["kind"] = json!("secret");
                r.api
                    .put(
                        &rules_url(&r.api, KEY),
                        r.api.alice,
                        save(3, vec![private, rule("changed")]),
                    )
                    .await
            }
        };
        let release = async {
            let wait = Statement::from_sql_and_values(DbBackend::Postgres,
                "SELECT 1 FROM pg_locks waiting JOIN pg_locks first ON first.pid=waiting.pid
                 WHERE waiting.locktype='advisory' AND NOT waiting.granted AND pg_backend_pid()=ANY(pg_blocking_pids(waiting.pid))
                 AND first.locktype='advisory' AND first.granted
                 AND first.classid = (hashtextextended($1,19019) >> 32)::int::oid
                 AND first.objid = (hashtextextended($1,19019) & 4294967295)::oid",
                [r.form.to_string().into()],
            );
            while held
                .tx()
                .query_one(wait.clone())
                .await
                .expect("lock observer")
                .is_none()
            {
                tokio::task::yield_now().await;
            }
            held.commit().await.expect("release forms");
        };
        let (answer, ()) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(write, release) })
            .await
            .expect("ordered form locks");
        assert_eq!(answer.code(), Some(0), "{}", answer.body);
    }
    r.api.finish().await;
}
