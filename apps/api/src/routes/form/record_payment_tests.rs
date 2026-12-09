#![cfg(test)]
use super::*;
use crate::forms::payments::{self, Callback, Outcome};
use axum::{
    body::{Body, to_bytes},
    http::Request,
    routing::post,
};
use tower::ServiceExt;

async fn start(s: &AppState, u: Uuid, id: Uuid) -> Value {
    let app = axum::Router::new()
        .route(
            "/api/v1/form-records/{record_id}/fields/{field}/payment/start",
            post(payments::start),
        )
        .with_state(s.clone())
        .layer(Extension(claims_for(u)));
    let request = Request::post(format!("/api/v1/form-records/{id}/fields/payment/payment/start"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"amount":"0.01"}"#))
        .unwrap();
    let response = session(u).scope(app.oneshot(request)).await.unwrap();
    serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
}
async fn settle(s: &AppState, u: Uuid, id: Uuid, outcome: Outcome) -> Result<Value, ApiError> {
    session(u)
        .scope(Box::pin(payments::settle(
            State(s.clone()),
            Extension(claims_for(u)),
            Path((id, "payment".into())),
            Json(Callback { outcome }),
        )))
        .await
        .map(|r| r.0.data.unwrap())
}
fn order_schema() -> Value {
    json!({"version":"sv.form.schema.v2","fields":[
        {"field_id":"fld_customer","key":"customer","type":"owner","owner_can":{"read":true,"transitions":["refund"]}},
        {"field_id":"fld_status","key":"status","type":"single_select","options":["pending","paid","cancelled","expired","refunded"],"initial":"pending","transitions":[
            {"key":"paid","to":"paid","from":["pending"],"actors":["system"]},
            {"key":"cancel","to":"cancelled","from":["pending"],"actors":["system"]},
            {"key":"expire","to":"expired","from":["pending"],"actors":["system"],"after":"15m"},
            {"key":"refund","to":"refunded","from":["paid"],"actors":["admin","owner","member"]}]},
        {"field_id":"fld_payment","key":"payment","type":"payment","payment":{"provider":"mock","amount":"total","on_success":"paid","on_failure":"cancel","expires":"15m"}},
        {"field_id":"fld_total","key":"total","type":"amount","amount":{"currency":"USD","scale":2}},
        {"field_id":"fld_quantity","key":"quantity","type":"integer"},
        {"field_id":"fld_product","key":"product","type":"relation","relation":{"form_key":"products"},"effects":[
            {"when":"create","target_field":"stock","delta":"-record.quantity"},
            {"when":"state:cancelled","target_field":"stock","delta":"record.quantity"},
            {"when":"state:expired","target_field":"stock","delta":"record.quantity"}]}]})
}

#[tokio::test]
async fn b4_mock_payment_uses_stored_amount_and_b3_receipts() {
    let db = scratch_or_skip!("b4_payment");
    let s = state_for(&db);
    let u = create_user(&s, "buyer").await;
    let tenant = create_tenant(&s, "shop", u, "owner").await;
    let other = create_user(&s, "other").await;
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES ($1,$2,'owner')",
        [tenant.0.into(), other.into()],
    ))
    .await
    .unwrap();
    let product = create_form(
        &s,
        tenant,
        "products",
        json!({"fields":[{"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}}]}),
    )
    .await;
    let product = find_form(&s, product).await.unwrap();
    let sku = create(&s, &product, u, json!({"stock":3})).await.unwrap();
    let schema = order_schema();
    crate::forms::schema::validate_schema(&schema).unwrap();
    let form = create_form(&s, tenant, "orders", schema).await;
    let form = find_form(&s, form).await.unwrap();
    let input = json!({"product":sku.id,"quantity":1,"total":"19.95"});
    let mut forged = input.clone();
    forged["payment"] = json!({"status":"succeeded"});
    assert!(create(&s, &form, u, forged).await.is_err());
    let paid = create(&s, &form, u, input.clone()).await.unwrap();
    assert!(edit(&s, u, paid.id, json!({"payment":null})).await.is_err());
    assert_eq!(start(&s, u, paid.id).await["error_code"], "payment_provider_disabled");
    payments::TEST_MOCK_ENABLED
        .scope(
            (),
            Box::pin(check_outcomes(&s, u, other, paid.id, sku.id, &form, input)),
        )
        .await;
    payments::TEST_MOCK_ENABLED
        .scope((), Box::pin(site_payment(&s, &form)))
        .await;
    db.drop_self().await;
}
async fn site_payment(state: &AppState, orders: &FormResponse) {
    let mut schema = orders.schema.clone();
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .retain(|f| f["type"] != "relation");
    let id = create_form(
        state,
        (orders.workspace_id, orders.project_id),
        "visitor_orders",
        schema,
    )
    .await;
    let orders = &find_form(state, id).await.unwrap();
    let site = site(state, orders).await;
    bind(state, &site, orders, &["payment", "status", "total"], &["total"]).await;
    let (buyer, _) = visitor(state, &site, orders).await;
    let (other, _) = visitor(state, &site, orders).await;
    // The order belongs to a site visitor. Only the stored record sets the price.
    let row = add(state, &site, orders, buyer.clone(), json!({"total":"7.50"}))
        .await
        .unwrap();
    let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
    let path = || Path((site.slug.clone(), orders.key.clone(), id, "payment".to_owned()));
    let start = |cookie| public::payment_start(State(state.clone()), Extension(site.clone()), cookie, path());
    let settle = |cookie| {
        public::payment_mock(
            State(state.clone()),
            Extension(site.clone()),
            cookie,
            path(),
            SiteJson(Callback {
                outcome: Outcome::Success,
            }),
        )
    };
    let capabilities = |cookie| get(state, &site, orders, cookie, id);
    assert_eq!(
        capabilities(buyer.clone()).await.unwrap()["capabilities"]["payment_fields"],
        json!(["payment"])
    );
    assert_eq!(start(other.clone()).await.unwrap_err().code(), "not_found");
    assert_eq!(data(start(buyer.clone()).await.unwrap()).await["status"], "pending");
    assert_eq!(
        capabilities(buyer.clone()).await.unwrap()["capabilities"]["payment_fields"],
        json!([])
    );
    assert_eq!(settle(other).await.unwrap_err().code(), "not_found");
    assert_eq!(data(settle(buyer.clone()).await.unwrap()).await["status"], "succeeded");
    assert_eq!(
        get(state, &site, orders, buyer, id).await.unwrap()["values"]["status"],
        "paid"
    );
}
async fn check_outcomes(s: &AppState, u: Uuid, other: Uuid, paid: Uuid, sku: Uuid, form: &FormResponse, input: Value) {
    assert_ne!(start(s, other, paid).await["code"], 0);
    let pending = start(s, u, paid).await;
    assert_eq!(pending["data"]["status"], "pending", "{pending}");
    assert_eq!(start(s, u, paid).await, pending);
    assert!(settle(s, other, paid, Outcome::Success).await.is_err());
    let amount: Value =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT amount FROM form_payment_intents WHERE record_id=$1",
            [paid.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "amount")
        .unwrap();
    assert_eq!(amount["decimal"], "19.95");
    let (a, b) = tokio::join!(
        settle(s, u, paid, Outcome::Success),
        settle(s, u, paid, Outcome::Success)
    );
    let a = a.unwrap();
    assert_eq!(a["status"], "succeeded");
    assert_eq!(b.unwrap(), a);
    let row = find_record(s, paid).await.unwrap();
    assert_eq!(row.values["status"], "paid");
    assert_eq!(settle(s, u, paid, Outcome::Failure).await.unwrap(), a);
    assert_eq!(find_record(s, paid).await.unwrap().updated_at, row.updated_at);
    let refund = crate::routes::form::transition_form_record(
        State(s.clone()),
        Extension(claims_for(u)),
        None,
        Path((paid, "refund".to_owned())),
    );
    session(u).scope(Box::pin(refund)).await.unwrap();
    assert_eq!(
        find_record(s, paid).await.unwrap().values["payment"]["status"],
        "refunded"
    );
    let failed = create(s, form, u, input.clone()).await.unwrap();
    assert_eq!(start(s, u, failed.id).await["code"], 0);
    let fail = settle(s, u, failed.id, Outcome::Failure).await.unwrap();
    assert_eq!(fail["status"], "failed");
    assert_eq!(settle(s, u, failed.id, Outcome::Failure).await.unwrap(), fail);
    assert_eq!(find_record(s, failed.id).await.unwrap().values["status"], "cancelled");
    assert_eq!(find_record(s, sku).await.unwrap().values["stock"]["value"], 2);
    let expired = create(s, form, u, input).await.unwrap();
    assert_eq!(start(s, u, expired.id).await["code"], 0);
    let at =
        |n| platform::timestamp::Timestamp::from_unix_timestamp(expired.created_at.unix_timestamp() + n, 0).unwrap();
    let mut cursor = None;
    for (n, count) in [(899, 0), (901, 1), (902, 0)] {
        assert_eq!(
            crate::forms::run_timed_transitions(s, at(n), &mut cursor)
                .await
                .unwrap(),
            count
        );
    }
    assert_eq!(
        settle(s, u, expired.id, Outcome::Success).await.unwrap()["status"],
        "expired"
    );
    assert_eq!(find_record(s, expired.id).await.unwrap().values["status"], "expired");
    assert_eq!(find_record(s, sku).await.unwrap().values["stock"]["value"], 2);
    for id in [failed.id, expired.id] {
        let receipt=s.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,"SELECT count(*) FILTER (WHERE reversed) AS restored FROM form_counter_applications WHERE subject_id=$1",[id.into()])).await.unwrap().unwrap();
        assert_eq!(receipt.try_get::<i64>("", "restored").unwrap(), 1);
    }
}

#[tokio::test]
async fn b4_fix1_gallery_uses_published_dimensions_and_enforces_address_parts() {
    super::fix1::scenario("b4_fields", fields_case).await;
}

async fn fields_case(s: &AppState, u: Uuid, tenant: (Uuid, Uuid)) {
    let schema = json!({"fields":[{"field_id":"fld_owner","key":"buyer","type":"owner","owner_can":{"read":true}},{"field_id":"fld_address","key":"address","type":"address","address":{"required":{"line1":true,"country":true}}},
        {"field_id":"fld_gallery","key":"photos","type":"image","multiple":true}]});
    let id = create_form(s, tenant, "products", schema).await;
    let form = find_form(s, id).await.unwrap();
    assert!(
        create(s, &form, u, json!({"address":{"line1":"High Street","country":" "}}))
            .await
            .is_err()
    );
    let address = json!({"line1":"20 High Street","country":"GB"});
    let file = Uuid::new_v4();
    let image = json!({"file_id":file,"name":"untrusted","width":32,"height":24});
    assert!(
        create(s, &form, u, json!({"address":address,"photos":[image]}))
            .await
            .is_err()
    );
    let file = crate::routes::upload::slots::publish_gallery_fixture(s, tenant.1, u).await;
    let image = json!({"file_id":file,"name":"untrusted","width":32,"height":24});
    assert!(
        create(s, &form, u, json!({"address":address,"photos":vec![image.clone();13]}))
            .await
            .is_err()
    );
    let row = create(s, &form, u, json!({"address":address,"photos":[image]}))
        .await
        .unwrap();
    assert_eq!(
        row.values["photos"],
        json!([{"file_id":file,"name":"product.png","width":64,"height":48}])
    );
    assert_eq!(
        crate::forms::record_export::export_field_text("address", &row.values["address"], "en"),
        "20 High Street, GB"
    );
    assert!(create(s, &form, u, json!({})).await.is_err());
    assert!(edit(s, u, row.id, json!({"address":null})).await.is_err());
    let site = site(s, &form).await;
    bind(s, &site, &form, &["photos"], &["address"]).await;
    let (visitor, response) = super::fix1::first_submission(s, &site, &form, json!({"address":address})).await;
    let visitor_row = serde_json::from_value(response["id"].clone()).unwrap();
    edit(s, u, visitor_row, json!({"photos":[image]})).await.unwrap();
    // Simulate an older record that still contains writer-provided metadata.
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET values=jsonb_set(values,'{photos}',$2) WHERE id=$1",
        [visitor_row.into(), json!([image]).into()],
    ))
    .await
    .unwrap();
    assert_eq!(
        get(s, &site, &form, visitor, visitor_row).await.unwrap()["values"]["photos"],
        json!([{"file_id":file,"name":"product.png","width":64,"height":48}])
    );
}

#[path = "record_payment_fix1_tests.rs"]
mod fix1_tests;

#[path = "record_payment_final_tests.rs"]
mod final_review;

#[path = "commerce_plugin_event_tests.rs"]
mod plugin_event_tests;

#[path = "record_timer_validator_tests.rs"]
mod timer_validators;
