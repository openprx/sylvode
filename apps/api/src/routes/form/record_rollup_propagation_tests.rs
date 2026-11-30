#![cfg(test)]

use super::*;
use crate::forms::relation_v2::{Family, PendingRefresh, Reader, Source, plan_write};

#[tokio::test]
async fn rollup_batch_import_and_single_edit_keep_mixed_ancestor_totals() {
    run_case("rollup_import", async |s| {
        let user = create_user(s, "writer").await;
        let tenant = create_tenant(s, "imports", user, "owner").await;
        let nodes = create_form(s, tenant, "nodes", json!({
            "fields":[
                {"field_id":"fld_name","key":"name","type":"text"},
                {"field_id":"fld_quantity","key":"qty","type":"integer"},
                {"field_id":"fld_subtotal","key":"subtotal","type":"number","formula":{"op":"child_sum","relation_key":"children","field":"qty"}},
                {"field_id":"fld_report","key":"report","type":"relation","relation":{"form_key":"reports","reverse":{"key":"nodes","display":"list"}}}
            ],
            "unique":[{"fields":["name"],"on_conflict":"merge:qty"}]
        })).await;
        let nodes = find_form(s, nodes).await.unwrap();
        let reports = form(s, tenant, "reports", json!([
            {"field_id":"fld_total","key":"total","type":"formula","formula":{"op":"rollup_sum","reverse":"nodes","field":"subtotal","scale":0}},
            {"field_id":"fld_quantity","key":"qty","type":"formula","formula":{"op":"rollup_sum","reverse":"nodes","field":"qty","scale":0}}
        ])).await;
        for child_first in [true, false] {
            let report = create(s, &reports, user, json!({})).await.unwrap().id;
            let node = async |name: &str, qty: i64| {
                create(s, &nodes, user, json!({"name":format!("{name}-{report}"),"qty":qty}))
                    .await.unwrap().id
            };
            let parent = node("parent", 4).await;
            let child = node("child", 2).await;
            link(s, user, parent, link_request(&child, "children")).await.unwrap();

            edit(s, user, parent, json!({"report":report})).await.unwrap();
            edit(s, user, child, json!({"report":report})).await.unwrap();
            let totals = async || find_record(s, report).await.unwrap();
            let baseline = totals().await;
            assert_eq!(baseline.values["qty"], "6");
            assert_eq!(baseline.values["total"], "2");

            let row = |name: &str, qty: i64| json!({"values":{"name":format!("{name}-{report}"),"qty":qty}});
            let mut rows = [row("child", 3), row("parent", 7)];
            if !child_first {
                rows.reverse();
            }
            let request = serde_json::from_value(json!({"rows":rows})).unwrap();
            let response = session(user).scope(Box::pin(crate::routes::form::import_form_records(
                State(s.clone()), Extension(claims_for(user)), None, Path(nodes.id), Json(request),
            ))).await.unwrap();
            let body = data(response.into_response()).await;
            assert_eq!(body["invalid_rows"], 0, "{body}");
            assert_eq!(body["records"].as_array().unwrap().len(), 2);
            assert_eq!(find_record(s, child).await.unwrap().values["qty"]["value"], 5);
            assert_eq!(find_record(s, parent).await.unwrap().values["subtotal"]["decimal"], "5");
            let imported = totals().await;
            assert_eq!(imported.values["total"], "5");
            assert_eq!(imported.values["qty"], "16");

            edit(s, user, parent, json!({"qty":12})).await.unwrap();
            let edited = totals().await;
            assert_eq!(edited.values["qty"], "17");
            assert_eq!(edited.values["total"], "5");
            edit(s, user, parent, json!({"qty":12})).await.unwrap();
            assert_eq!(totals().await.updated_at, edited.updated_at);
            edit(s, user, child, json!({"qty":8})).await.unwrap();
            let edited = totals().await;
            assert_eq!(edited.values["total"], "8");
            assert_eq!(edited.values["qty"], "20");
        }
    }).await;
}

#[tokio::test]
async fn b3_source_and_counter_effect_refresh_their_shared_report_once() {
    run_case("rollup_effect", async |s| {
        let user = create_user(s, "writer").await;
        let tenant = create_tenant(s, "shop", user, "owner").await;
        let products = form(s, tenant, "products", json!([
            {"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}},
            {"field_id":"fld_report","key":"report","type":"relation","relation":{"form_key":"reports","reverse":{"key":"products","display":"list"}}}
        ])).await;
        let orders = form(s, tenant, "orders", json!([
            {"field_id":"fld_quantity","key":"qty","type":"integer"},
            {"field_id":"fld_product","key":"product","type":"relation","relation":{"form_key":"products"},
             "effects":[{"when":"create","target_field":"stock","delta":"-record.qty"}]},
            {"field_id":"fld_report","key":"report","type":"relation","relation":{"form_key":"reports","reverse":{"key":"orders","display":"list"}}}
        ])).await;
        let reports = form(s, tenant, "reports", json!([
            {"field_id":"fld_stock","key":"stock","type":"formula","formula":{"op":"rollup_sum","reverse":"products","field":"stock","scale":0}},
            {"field_id":"fld_sales","key":"sales","type":"formula","formula":{"op":"rollup_count","reverse":"orders","scale":0}}
        ])).await;
        let report = create(s, &reports, user, json!({})).await.unwrap().id;
        let product = create(s, &products, user, json!({"report":report,"stock":10})).await.unwrap().id;
        s.db.execute_unprepared("CREATE TABLE report_updates (values jsonb);
            CREATE FUNCTION capture_report() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN INSERT INTO report_updates VALUES (NEW.values); RETURN NEW; END $$;
            CREATE TRIGGER capture_report AFTER UPDATE OF values ON form_records FOR EACH ROW
            WHEN (NEW.values ? 'sales') EXECUTE FUNCTION capture_report()").await.unwrap();

        create(s, &orders, user, json!({"product":product,"report":report,"qty":3})).await.unwrap();
        let writes = s.db.query_all(Statement::from_string(DbBackend::Postgres, "SELECT values FROM report_updates"))
            .await.unwrap();
        assert_eq!(writes.len(), 1);
        let values: Value = writes[0].try_get("", "values").unwrap();
        assert_eq!(values["sales"], "1");
        assert_eq!(values["stock"], "7");
    }).await;
}

fn child_sum(output: &str, field: &str) -> Value {
    json!({"field_id":format!("fld_{output}"),"key":output,"type":"number",
           "formula":{"op":"child_sum","field":field,"relation_key":"children"}})
}

fn counter_link(name: &str, target: &str, delta: &str) -> Value {
    json!({"field_id":format!("fld_{name}"),"key":name,"type":"relation","relation":{"form_key":target},
           "effects":[{"when":"link","target_field":"stock","delta":delta}]})
}

#[tokio::test]
async fn fix1_edit_locks_and_refreshes_the_legacy_grandparent() {
    run_case("fix1_legacy", check_legacy).await;
}

async fn check_legacy(state: &AppState) {
    let user = create_user(state, "writer").await;
    let tenant = create_tenant(state, "shop", user, "owner").await;
    let products = form(
        state,
        tenant,
        "products",
        json!([{"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}}]),
    )
    .await;
    let leaves=form(state,tenant,"leaves",json!([{"field_id":"fld_quantity","key":"qty","type":"integer"},counter_link("product","products","-record.qty")])).await;
    let parents = form(state, tenant, "parents", json!([child_sum("subtotal", "qty")])).await;
    let summaries = form(state, tenant, "summaries", json!([child_sum("total", "subtotal")])).await;
    let product = create(state, &products, user, json!({"stock":10})).await.unwrap().id;
    let leaf = create(state, &leaves, user, json!({"qty":1})).await.unwrap().id;
    let parent = create(state, &parents, user, json!({})).await.unwrap().id;
    let summary = create(state, &summaries, user, json!({})).await.unwrap().id;
    link(state, user, parent, link_request(&leaf, "children"))
        .await
        .unwrap();
    link(state, user, summary, link_request(&parent, "children"))
        .await
        .unwrap();
    assert_eq!(
        find_record(state, summary).await.unwrap().values["total"]["decimal"],
        "1"
    );
    state.db.execute_unprepared(&format!("CREATE FUNCTION verify_lock() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN IF (SELECT xmax FROM form_records WHERE id='{summary}') IS DISTINCT FROM pg_current_xact_id()::xid
            THEN RAISE EXCEPTION 'grandparent unlocked'; END IF; RETURN NEW; END $$;
            CREATE TRIGGER verify_lock BEFORE UPDATE ON form_records FOR EACH ROW WHEN (NEW.id='{leaf}') EXECUTE FUNCTION verify_lock()")).await.unwrap();
    edit(state, user, leaf, json!({"qty":2,"product":product}))
        .await
        .unwrap();
    assert_eq!(stock(state, product).await, 8);
    assert_eq!(
        find_record(state, parent).await.unwrap().values["subtotal"]["decimal"],
        "2"
    );
    assert_eq!(
        find_record(state, summary).await.unwrap().values["total"]["decimal"],
        "2"
    );
    // The ancestor changes schema after rule preparation, before the next writer locks F.
    let rules = crate::extensions::rules::PreparedRules::prepare(state, tenant.0, tenant.1, &leaves.schema)
        .await
        .unwrap();
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE project_forms SET schema=jsonb_set(schema,'{fields,0,rules}',$2) WHERE id=$1",
            [
                summaries.id.into(),
                json!({"normalize":[{"plugin":{"package":"qa/summary","rule":"round"}}]}).into(),
            ],
        ))
        .await
        .unwrap();
    let tx = state.db.begin().await.unwrap();
    crate::locks::lock_relation_forms(&tx, &[leaves.id, parents.id])
        .await
        .unwrap();
    let patch = json!({"qty":3});
    let plan = plan_write(
        &tx,
        &leaves,
        &Reader::System,
        Source::Edit(leaf, &patch),
        Family::Prepared(&[parent]),
        Some(&patch),
    )
    .await
    .unwrap();
    crate::locks::lock_record_rows(&tx, &plan.records).await.unwrap();
    let result = rules
        .scope(PendingRefresh::from_plan(plan, None).unwrap().finish(&tx, state))
        .await;
    assert!(
        matches!(result, Err(ApiError::VersionConflict("form_schema_version_conflict"))),
        "{result:?}"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn fix1_counter_ancestor_has_one_evaluation_write_and_final_event() {
    run_case("fix1_counter", check_counter).await;
}

async fn check_counter(state: &AppState) {
    let user = create_user(state, "writer").await;
    let tenant = create_tenant(state, "shop", user, "owner").await;
    let counters=form(state,tenant,"counters",json!([{"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}},child_sum("subtotal","stock")])).await;
    let orders = form(
        state,
        tenant,
        "orders",
        json!([
            counter_link("primary", "counters", "-1"),
            counter_link("secondary", "counters", "-1")
        ]),
    )
    .await;
    let source = create(state, &orders, user, json!({})).await.unwrap().id;
    let mut pair = [
        create(state, &counters, user, json!({"stock":10})).await.unwrap().id,
        create(state, &counters, user, json!({"stock":10})).await.unwrap().id,
    ];
    pair.sort();
    let [parent, child] = pair;
    link(state, user, parent, link_request(&child, "children"))
        .await
        .unwrap();
    state.db.execute_unprepared(&format!("CREATE TABLE counter_updates(v jsonb);
            CREATE FUNCTION trace_counter() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN INSERT INTO counter_updates VALUES(NEW.values); RETURN NEW; END $$;
            CREATE TRIGGER trace_counter AFTER UPDATE OF values ON form_records FOR EACH ROW WHEN (NEW.id='{parent}') EXECUTE FUNCTION trace_counter()")).await.unwrap();
    let evaluations = &crate::routes::form::records::TRACK_EVALUATIONS;
    evaluations
        .scope((parent, std::cell::Cell::new(0)), async {
            edit(state, user, source, json!({"primary":parent,"secondary":child}))
                .await
                .unwrap();
            assert_eq!(evaluations.with(|(_, count)| count.get()), 1);
        })
        .await;
    assert_eq!(stock(state, child).await, 9);
    let stored = find_record(state, parent).await.unwrap().values;
    assert_eq!(stored["stock"]["value"], 9);
    assert_eq!(stored["subtotal"]["decimal"], "9");
    for (sql, args) in [
        ("SELECT v FROM counter_updates", vec![]),
        (
            "SELECT payload->'values' AS v FROM form_events WHERE record_id=$1 AND event_type='form.record.updated'",
            vec![parent.into()],
        ),
    ] {
        let rows = state
            .db
            .query_all(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].try_get::<Value>("", "v").unwrap(), stored);
    }
}

#[tokio::test]
async fn fix1_label_edit_on_reciprocal_counts_preserves_peer() {
    run_case("fix1_reciprocal", check_reciprocal).await;
}

async fn check_reciprocal(state: &AppState) {
    let user = create_user(state, "writer").await;
    let tenant = create_tenant(state, "pairs", user, "owner").await;
    let pairs=form(state,tenant,"pairs",json!([{"field_id":"fld_label","key":"label","type":"text"},
            {"field_id":"fld_peer","key":"peer","type":"relation","relation":{"form_key":"pairs","reverse":{"key":"incoming","display":"list"}}},
            {"field_id":"fld_count","key":"count","type":"formula","formula":{"op":"rollup_count","reverse":"incoming","scale":0}}])).await;
    let first = create(state, &pairs, user, json!({"label":"first"})).await.unwrap().id;
    let second = create(state, &pairs, user, json!({"label":"second","peer":first}))
        .await
        .unwrap()
        .id;
    edit(state, user, first, json!({"peer":second})).await.unwrap();
    let before = find_record(state, second).await.unwrap();
    assert_eq!(before.values["count"], "1");
    edit(state, user, first, json!({"label":"changed"})).await.unwrap();
    let after = find_record(state, first).await.unwrap();
    assert_eq!(after.values["count"], "1");
    assert_eq!(after.values["label"], "changed");
    assert_eq!(find_record(state, second).await.unwrap().updated_at, before.updated_at);
}

#[tokio::test]
async fn fix1_shallow_v2_graph_exhausts_the_transaction_budget_before_writing() {
    run_case("fix1_budget", check_budget).await;
}

async fn check_budget(state: &AppState) {
    let user = create_user(state, "writer").await;
    let tenant = create_tenant(state, "budget", user, "owner").await;
    let via = |target: &str| json!({"field_id":"fld_parents","key":"parents","type":"relation","relation":{"form_key":target,"cardinality":"many","reverse":{"key":"children","display":"list"}}});
    let sum = |input: &str| json!({"field_id":"fld_total","key":"total","type":"formula","formula":{"op":"rollup_sum","reverse":"children","field":input,"scale":0}});
    let outer = form(state, tenant, "reports", json!([sum("total")])).await;
    let inner = form(state, tenant, "groups", json!([via("reports"), sum("qty")])).await;
    let leaf = form(
        state,
        tenant,
        "items",
        json!([via("groups"),{"field_id":"fld_quantity","key":"qty","type":"integer"}]),
    )
    .await;
    let id = create(state, &leaf, user, json!({"qty":1})).await.unwrap().id;
    // 10 parents, each with 200 parents, within the per-link cardinality limit.
    state.db.execute_unprepared(&format!("CREATE TABLE fixture AS SELECT i,gen_random_uuid() AS id FROM generate_series(0,2009) i;
            INSERT INTO form_records(id,workspace_id,project_id,form_id) SELECT id,'{}','{}',CASE WHEN i<10 THEN '{}'::uuid ELSE '{}'::uuid END FROM fixture;
            INSERT INTO form_record_links(workspace_id,project_id,source_record_id,target_id,field_id,relation_type,target_type,relation_key)
            SELECT '{}','{}',CASE WHEN f.i<10 THEN '{}'::uuid ELSE (SELECT p.id FROM fixture p WHERE p.i=(f.i-10)/200) END,f.id::text,'fld_parents','relation','form_record','parents' FROM fixture f;
            CREATE FUNCTION forbid_write() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'write before budget check'; END $$;
            CREATE TRIGGER forbid_write BEFORE UPDATE ON form_records FOR EACH ROW EXECUTE FUNCTION forbid_write()",tenant.0,tenant.1,inner.id,outer.id,tenant.0,tenant.1,id)).await.unwrap();
    let error = edit(state, user, id, json!({"qty":2})).await.unwrap_err();
    assert!(
        matches!(
            error,
            ApiError::Coded {
                code: "relation_work_limit",
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(find_record(state, id).await.unwrap().values["qty"]["value"], 1);
}

#[path = "record_rollup_budget_final_tests.rs"]
mod budget_final;
