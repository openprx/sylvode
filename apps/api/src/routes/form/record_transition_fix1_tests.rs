#![cfg(test)]

use super::*;
use axum::response::IntoResponse;
use std::time::Duration;

async fn run_case(label: &str, case: impl AsyncFn(&AppState)) {
    let db = scratch_or_skip!(label);
    let state = state_for(&db);
    tokio::time::timeout(Duration::from_secs(180), Box::pin(case(&state)))
        .await
        .expect("bounded B3 scenario");
    db.drop_self().await;
}

async fn form(s: &AppState, tenant: (Uuid, Uuid), key: &str, fields: Value) -> FormResponse {
    let id = create_form(s, tenant, key, json!({"fields":fields})).await;
    find_form(s, id).await.unwrap()
}

fn customer() -> Value {
    json!({"field_id":"fld_customer","key":"customer","type":"owner","owner_can":{"read":true,"transitions":["cancel"]}})
}

async fn inventory(s: &AppState) -> (Uuid, (Uuid, Uuid), FormResponse, FormResponse, Uuid) {
    let user = create_user(s, "writer").await;
    let tenant = create_tenant(s, "shop", user, "owner").await;
    let products = form(
        s,
        tenant,
        "products",
        json!([{"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}}]),
    )
    .await;
    let orders = form(
        s,
        tenant,
        "orders",
        json!([customer(),status(),
        {"field_id":"fld_tracking","key":"tracking","type":"text"},
        {"field_id":"fld_quantity","key":"quantity","type":"integer"},
        {"field_id":"fld_product","key":"product","type":"relation","relation":{"form_key":"products"},
         "effects":[{"when":"create","target_field":"stock","delta":"-record.quantity"},
                    {"when":"state:cancelled","target_field":"stock","delta":"record.quantity"}]}]),
    )
    .await;
    let sku = create(s, &products, user, json!({"stock":10})).await.unwrap().id;
    (user, tenant, products, orders, sku)
}

#[tokio::test]
async fn b3_fix1_reverse_restores_recorded_product_and_quantity() {
    run_case("b3_receipt", async |s| {
        let (u, _, products, orders, sku) = inventory(s).await;
        let other = create(s, &products, u, json!({"stock":10})).await.unwrap().id;
        let order = create(s, &orders, u, json!({"quantity":1,"product":sku}))
            .await
            .unwrap();
        assert_eq!(stock(s, sku).await, 9);
        edit(s, u, order.id, json!({"quantity":3,"product":other}))
            .await
            .unwrap();
        edit(s, u, order.id, json!({"status":"cancelled"})).await.unwrap();
        assert_eq!((stock(s, sku).await, stock(s, other).await), (10, 10));
    })
    .await;
}

#[tokio::test]
async fn b3_fix1_effect_refreshes_legacy_child_sum() {
    run_case("b3_child_sum",async |s| {
        let (u,tenant,_,orders,sku) = inventory(s).await;
        let warehouses = form(s,tenant,"warehouses",json!([{"field_id":"fld_total","key":"total","type":"number","formula":{"op":"child_sum","relation_key":"items","field":"stock"}}])).await;
        let warehouse = create(s,&warehouses,u,json!({})).await.unwrap().id;
        link(s,u,warehouse,link_request(&sku,"items")).await.unwrap();
        let total = async || find_record(s,warehouse).await.unwrap().values["total"]["decimal"].clone();
        assert_eq!(total().await,"10");
        create(s,&orders,u,json!({"quantity":1,"product":sku})).await.unwrap();
        assert_eq!(stock(s,sku).await,9);
        assert_eq!(total().await,"9");
    }).await;
}

#[tokio::test]
async fn b3_fix1_guard_sees_stored_product() {
    run_case("b3_prior", async |s| {
        let (u, tenant, _, _, sku) = inventory(s).await;
        let mut machine = status();
        machine["transitions"][0]["guard"] = json!("prior.product != null && prior.product.id == record.product.id");
        let orders = form(
            s,
            tenant,
            "guard_orders",
            json!([customer(),machine,{"field_id":"fld_tracking","key":"tracking","type":"text"},
            {"field_id":"fld_product","key":"product","type":"relation","relation":{"form_key":"products"}}]),
        )
        .await;
        let order = create(s, &orders, u, json!({"product":sku})).await.unwrap();
        edit(s, u, order.id, json!({"status":"cancelled"})).await.unwrap();
        assert_eq!(find_record(s, order.id).await.unwrap().values["status"], "cancelled");
    })
    .await;
}

#[tokio::test]
async fn b3_fix1_import_sets_required_initial_state_and_refuses_explicit_state() {
    run_case("b3_import", async |s| {
        let u = create_user(s, "writer").await;
        let tenant = create_tenant(s, "imports", u, "owner").await;
        let mut machine = status();
        machine["required"] = json!(true);
        let orders = form(
            s,
            tenant,
            "orders",
            json!([machine,{"field_id":"fld_tracking","key":"tracking","type":"text"}]),
        )
        .await;
        let import = async |rows: Value| {
            let req = serde_json::from_value(json!({"rows":rows})).unwrap();
            let response = session(u)
                .scope(Box::pin(crate::routes::form::import_form_records(
                    State(s.clone()),
                    Extension(claims_for(u)),
                    None,
                    Path(orders.id),
                    Json(req),
                )))
                .await
                .unwrap();
            data(response.into_response()).await
        };
        let result = import(json!([{"values":{}},{"values":{"status":"pending"}}])).await;
        assert_eq!(result["invalid_rows"], 1);
        assert_eq!(result["created_count"], 0);
        assert_eq!(result["rows"][0]["valid"], true);
        let result = import(json!([{"values":{}}])).await;
        assert_eq!(result["created_count"], 1);
        assert_eq!(result["records"][0]["values"]["status"], "pending");
    })
    .await;
}

#[tokio::test]
async fn b3_fix1_timer_rechecks_page_two_and_emits_derived_changes() {
    run_case("b3_page_two",async |s| {
        let u = create_user(s,"writer").await;
        let tenant = create_tenant(s,"timers",u,"owner").await;
        let steps: Vec<_> = (0..101).map(|i| json!({"key":format!("t{i:03}"),"from":["pending"],"to":"expired","actors":["system"],"after":"1s","guard":if i==100 {"true"} else {"false"}})).collect();
        let orders = form(s,tenant,"orders",json!([{"key":"status","field_id":"fld_status","type":"single_select","options":["pending","expired"],"initial":"pending","transitions":steps},
            {"field_id":"fld_label","key":"label","type":"computed","computed":{"cel":"record.status","result":"string"}}])).await;
        let order = create(s,&orders,u,json!({})).await.unwrap();
        let now = platform::timestamp::Timestamp::from_unix_timestamp(order.created_at.unix_timestamp()+2,0).unwrap();
        let mut cursor=None;
        assert_eq!(crate::forms::run_timed_transitions(s,now,&mut cursor).await.unwrap(),0);
        assert_eq!(cursor.as_ref().map(|p| p.1.as_str()),Some("t099"));
        assert_eq!(crate::forms::run_timed_transitions(s,now,&mut cursor).await.unwrap(),1);
        assert_eq!(find_record(s,order.id).await.unwrap().values["label"],"expired");
        let row = s.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT metadata FROM business_events WHERE aggregate_id=$1 AND event_type='form.record.updated'",[order.id.to_string().into()])).await.unwrap().unwrap();
        assert_eq!(row.try_get::<Value>("","metadata").unwrap()["changed_fields"],json!(["label","status"]));
    }).await;
}

#[tokio::test]
async fn b3_fix1_ordinary_rule_allows_long_textarea_repair() {
    run_case("b3_text",async |s| {
        let u = create_user(s,"writer").await;
        let tenant = create_tenant(s,"plain",u,"owner").await;
        let notes = form(s,tenant,"notes",json!([{"key":"note","field_id":"fld_note","type":"textarea"},
            {"key":"marker","field_id":"fld_marker","type":"text","rules":{"validate":[{"code":"marker_empty","cel":"value != ''"}]}}])).await;
        let note = create(s,&notes,u,json!({"note":"x".repeat(65_537)})).await.unwrap();
        edit(s,u,note.id,json!({"note":"ok","marker":"fixed"})).await.unwrap();
        let row = find_record(s,note.id).await.unwrap();
        assert_eq!(row.values["note"],"ok");
        assert_eq!(row.values["marker"],"fixed");
    }).await;
}

#[tokio::test]
async fn b3_fix1_named_transition_requires_binding_write_authority() {
    run_case("b3_site_grant", async |s| {
        let u = create_user(s, "writer").await;
        let tenant = create_tenant(s, "shop", u, "owner").await;
        let orders = form(
            s,
            tenant,
            "orders",
            json!([customer(),status(),{"field_id":"fld_tracking","key":"tracking","type":"text"}]),
        )
        .await;
        let shop = site(s, &orders).await;
        bind(s, &shop, &orders, &["status"], &["status"]).await;
        let (cookie, order) = visitor(s, &shop, &orders).await;
        store::replace_binding(
            &s.db,
            shop.id,
            &orders.key,
            orders.id,
            &json!({"visitor":{"read":{"fields":["status"],"scope":"own"}}}),
        )
        .await
        .unwrap()
        .unwrap();
        let denied = public::transition_record(
            State(s.clone()),
            Extension(shop.clone()),
            cookie,
            Path((shop.slug, orders.key, order, "cancel".into())),
        )
        .await
        .unwrap_err();
        assert_eq!(denied.code(), "field_not_allowed");
        assert_eq!(find_record(s, order).await.unwrap().values["status"], "pending");
    })
    .await;
}

#[path = "record_transition_final_tests.rs"]
mod final_review;

#[path = "record_rollup_propagation_tests.rs"]
mod rollup_propagation;
