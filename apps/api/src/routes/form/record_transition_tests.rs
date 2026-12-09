#![cfg(test)]

//! Real concurrent creates and state writes through both public record surfaces.
use super::*;

fn status() -> Value {
    json!({"field_id":"fld_status","key":"status","type":"single_select","options":["pending","cancelled","expired","shipped"],
        "initial":"pending","transitions":[
            {"key":"cancel","from":["pending"],"to":"cancelled","actors":["owner"],"guard":"prior.status == 'pending' && record.status == 'cancelled'"},
            {"key":"expire","from":["pending"],"to":"expired","actors":["system"],"after":"15m"},
            {"key":"ship","from":["pending"],"to":"shipped","actors":["owner"],"requires":["tracking"]}]})
}

async fn stock(s: &AppState, id: Uuid) -> i64 {
    find_record(s, id).await.unwrap().values["stock"]["value"]
        .as_i64()
        .unwrap()
}

#[tokio::test]
async fn b3_parallel_last_unit_owner_cancel_and_worker_expiry() {
    let db = scratch_or_skip!("b3_expiry");
    let s = state_for(&db);
    tokio::time::timeout(std::time::Duration::from_secs(45), Box::pin(check_orders(&s)))
        .await
        .unwrap();
    db.drop_self().await;
}

async fn check_orders(s: &AppState) {
    let staff = create_user(s, "staff").await;
    let tenant = create_tenant(s, "shop", staff, "owner").await;
    let owner = json!({"key":"customer","field_id":"fld_customer","type":"owner","owner_can":{"read":true,"transitions":["cancel","ship"]}});
    let product = create_form(
        s,
        tenant,
        "products",
        json!({"fields":[owner,
        {"key":"stock","field_id":"fld_stock","type":"integer","default":{"value":1},"counter":{"min":0,"max":1}}]}),
    )
    .await;
    let product = find_form(s, product).await.unwrap();
    let orders=create_form(s,tenant,"orders",json!({"fields":[owner,status(),
        {"key":"tracking","field_id":"fld_tracking","type":"text"},{"key":"quantity","field_id":"fld_quantity","type":"integer"},
        {"key":"product","field_id":"fld_product","type":"relation","relation":{"form_key":"products"},"effects":[
            {"when":"create","target_field":"stock","delta":"-record.quantity"},
            {"when":"state:cancelled","target_field":"stock","delta":"record.quantity"},
            {"when":"state:expired","target_field":"stock","delta":"record.quantity"}]}]})).await;
    let orders = find_form(s, orders).await.unwrap();
    let site = site(s, &orders).await;
    bind(s, &site, &product, &["stock"], &[]).await;
    bind(
        s,
        &site,
        &orders,
        &["status", "quantity", "product"],
        &["status", "quantity", "product"],
    )
    .await;
    let (a, sku) = visitor(s, &site, &product).await;
    let (b, _) = visitor(s, &site, &product).await;
    let input = json!({"product":sku,"quantity":1});
    let (one, two) = tokio::join!(
        add(s, &site, &orders, a.clone(), input.clone()),
        add(s, &site, &orders, a.clone(), input.clone())
    );
    let (order, refusal) = match (one, two) {
        (Ok(order), Err(error)) | (Err(error), Ok(order)) => (order, error),
        other => panic!("expected one reservation: {other:?}"),
    };
    assert_eq!(refusal.code(), "counter_bound");
    let response = axum::response::IntoResponse::into_response(refusal);
    assert_eq!(response.status().as_u16(), 422);
    let body = axum::body::to_bytes(response.into_body(), 65536).await.unwrap();
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["details"], json!({"record":sku,"field":"stock"}));
    let id: Uuid = serde_json::from_value(order["id"].clone()).unwrap();
    assert_eq!(find_record(s, id).await.unwrap().values["status"], "pending");
    assert_eq!(stock(s, sku).await, 0);
    let count =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT count(*) AS count FROM form_records WHERE form_id=$1",
            [orders.id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count.try_get::<i64>("", "count").unwrap(), 1);
    assert!(matches!(
        edit(s, staff, id, json!({"status":"expired"})).await,
        Err(ApiError::Coded {
            code: "transition_not_allowed",
            ..
        })
    ));
    let transition = |cookie, id, key: &str| {
        public::transition_record(
            State(s.clone()),
            Extension(site.clone()),
            cookie,
            Path((site.slug.clone(), orders.key.clone(), id, key.to_owned())),
        )
    };
    assert_eq!(transition(b, id, "cancel").await.unwrap_err().code(), "not_found");
    assert_eq!(
        transition(a.clone(), id, "ship").await.unwrap_err().code(),
        "transition_not_allowed"
    );
    transition(a.clone(), id, "cancel").await.unwrap();
    assert_eq!(stock(s, sku).await, 1);
    assert_eq!(
        transition(a.clone(), id, "cancel").await.unwrap_err().code(),
        "transition_not_allowed"
    );
    let second = add(s, &site, &orders, a.clone(), input).await.unwrap();
    let id = serde_json::from_value(second["id"].clone()).unwrap();
    let created = find_record(s, id).await.unwrap().created_at.unix_timestamp();
    let at = |seconds| platform::timestamp::Timestamp::from_unix_timestamp(created + seconds, 0).unwrap();
    let mut cursor = None;
    assert_eq!(
        crate::forms::run_timed_transitions(s, at(899), &mut cursor)
            .await
            .unwrap(),
        0
    );
    assert_eq!(stock(s, sku).await, 0);
    let occupied = s.db.begin().await.unwrap();
    crate::locks::lock_record_rows(&occupied, &[sku]).await.unwrap();
    assert_eq!(
        crate::forms::run_timed_transitions(s, at(901), &mut cursor)
            .await
            .unwrap(),
        0
    );
    occupied.rollback().await.unwrap();
    assert_eq!(
        crate::forms::run_timed_transitions(s, at(901), &mut cursor)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        crate::forms::run_timed_transitions(s, at(902), &mut cursor)
            .await
            .unwrap(),
        0
    );
    assert_eq!(find_record(s, id).await.unwrap().values["status"], "expired");
    assert_eq!(stock(s, sku).await, 1);
    let history = s.db.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT payload#>'{values,status}' AS change FROM form_events WHERE record_id=$1 AND event_type='form.record.transitioned'",
        [id.into()],
    )).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].try_get::<Value>("", "change").unwrap(),
        json!({"key":"expire","from":"pending","to":"expired"})
    );
    assert_eq!(
        transition(a, id, "cancel").await.unwrap_err().code(),
        "transition_not_allowed"
    );
}

#[tokio::test]
async fn b3_claim_link_and_order_state_apply_line_effects() {
    let db = scratch_or_skip!("b3_claim");
    let s = state_for(&db);
    let (u, products, lines, orders) = setup(&s, false).await;
    let products = add_field(
        &s,
        &products,
        json!({"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}}),
    )
    .await;
    let orders=add_field(&s,&orders,json!({"field_id":"fld_status","key":"status","type":"single_select","options":["pending","done"],"initial":"pending","transitions":[{"key":"finish","from":["pending"],"to":"done","actors":["member","owner"]}]})).await;
    let mut schema = lines.schema.clone();
    let product = schema["fields"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|f| f["key"] == "product")
        .unwrap();
    product["effects"] = json!([{"when":"link","target_field":"stock","delta":"-record.quantity"},{"when":"state:done","target_field":"stock","delta":"record.quantity"}]);
    let mut order_schema = orders.schema.clone();
    order_schema["fields"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|f| f["type"] == "owner")
        .unwrap()["owner_can"]["transitions"] = json!(["finish"]);
    for (id, def) in [(lines.id, schema), (orders.id, order_schema)] {
        s.db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE project_forms SET schema=$2 WHERE id=$1",
            [id.into(), def.into()],
        ))
        .await
        .unwrap();
    }
    let lines = find_form(&s, lines.id).await.unwrap();
    let orders = find_form(&s, orders.id).await.unwrap();
    let sku = create(&s, &products, u, json!({"price":"2","stock":1})).await.unwrap();
    let line = create(&s, &lines, u, json!({"product":sku.id,"quantity":1}))
        .await
        .unwrap();
    assert_eq!(stock(&s, sku.id).await, 1);
    let order = create(&s, &orders, u, json!({})).await.unwrap();
    assert_eq!(stock(&s, sku.id).await, 0);
    session(u)
        .scope(Box::pin(delete_form_record(
            State(s.clone()),
            Extension(claims_for(u)),
            None,
            Path(line.id),
            Query(IdempotencyQuery { idempotency_key: None }),
        )))
        .await
        .unwrap();
    let named = crate::routes::form::transition_form_record(
        State(s.clone()),
        Extension(claims_for(u)),
        None,
        Path((order.id, "finish".to_owned())),
    );
    session(u).scope(Box::pin(named)).await.unwrap();
    assert_eq!(stock(&s, sku.id).await, 1);
    db.drop_self().await;
}

#[tokio::test]
async fn b3_existing_ordinary_select_and_integer_remain_writable() {
    let db = scratch_or_skip!("b3_existing");
    let state = state_for(&db);
    let writer = create_user(&state, "writer").await;
    let tenant = create_tenant(&state, "plain", writer, "owner").await;
    let form_id=create_form(&state,tenant,"plain",json!({"fields":[{"field_id":"fld_quantity","key":"qty","type":"integer"},{"field_id":"fld_status","key":"status","type":"single_select","options":["a","b"]}]})).await;
    let form = find_form(&state, form_id).await.unwrap();
    let record = create(&state, &form, writer, json!({"qty":4,"status":"a"}))
        .await
        .unwrap();
    edit(&state, writer, record.id, json!({"qty":-2,"status":"b"}))
        .await
        .unwrap();
    let values = find_record(&state, record.id).await.unwrap().values;
    assert_eq!(values["qty"]["value"], -2);
    assert_eq!(values["status"], "b");
    db.drop_self().await;
}

#[path = "record_transition_fix1_tests.rs"]
mod fix1;
