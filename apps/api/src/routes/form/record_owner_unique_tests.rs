//! Bounded writes through the public site and console record handlers.
use super::*;

async fn data(response: Response) -> Value {
    serde_json::from_slice::<Value>(&axum::body::to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()["data"]
        .clone()
}

async fn visitor(s: &AppState, site: &SiteRow, form: &FormResponse) -> (HeaderMap, Uuid) {
    let response = submit(s, site, form, HeaderMap::new())
        .await
        .expect("visitor creates variant");
    let mut headers = HeaderMap::new();
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    headers.insert(header::COOKIE, cookie.parse().unwrap());
    let id = serde_json::from_value(data(response).await["id"].clone()).unwrap();
    (headers, id)
}
async fn add(
    s: &AppState,
    site: &SiteRow,
    form: &FormResponse,
    headers: HeaderMap,
    values: Value,
) -> Result<Value, crate::site::http::SiteError> {
    let response = public::submit_record(
        State(s.clone()),
        Extension(site.clone()),
        Extension(ClientAddress("b2-cart".into())),
        headers,
        Path((site.slug.clone(), form.key.clone())),
        SiteJson(serde_json::from_value(json!({"values":values})).unwrap()),
    )
    .await?;
    Ok(data(response).await)
}
async fn get(
    s: &AppState,
    site: &SiteRow,
    form: &FormResponse,
    h: HeaderMap,
    id: Uuid,
) -> Result<Value, crate::site::http::SiteError> {
    let response = public::get_record(
        State(s.clone()),
        Extension(site.clone()),
        h,
        Query(crate::forms::relation_v2::ReversePage::default()),
        Path((site.slug.clone(), form.key.clone(), id)),
    )
    .await?;
    Ok(data(response).await)
}

#[tokio::test]
async fn b2_concurrent_cart_merge_owner_scope_and_inherited_shipment() {
    let db = scratch_or_skip!("b2_cart");
    let s = state_for(&db);
    tokio::time::timeout(std::time::Duration::from_secs(30), Box::pin(cart_and_shipment(&s)))
        .await
        .expect("bounded concurrent cart scenario");
    db.drop_self().await;
}

async fn cart_and_shipment(s: &AppState) {
    let staff = create_user(s, "staff").await;
    let tenant = create_tenant(s, "shop", staff, "owner").await;
    let owner = json!({"field_id":"fld_owner","key":"customer","type":"owner","owner_can":{"read":true,"update":"record.order == null"}});
    let variants = create_form(s, tenant, "variants", json!({"fields":[owner]})).await;
    let variants = find_form(s, variants).await.unwrap();
    let orders = create_form(s, tenant, "orders", json!({"fields":[owner]})).await;
    let orders = find_form(s, orders).await.unwrap();
    let cart = create_form(
        s,
        tenant,
        "lines",
        json!({"fields":[owner,
            {"field_id":"fld_variant","key":"variant","type":"relation","relation":{"form_key":"variants"}},
            {"field_id":"fld_order","key":"order","type":"relation","relation":{"form_key":"orders"}},
            {"field_id":"fld_quantity","key":"quantity","type":"integer"}],
            "unique":[{"fields":["customer","variant","order"],"on_conflict":"merge:quantity"}]}),
    )
    .await;
    let cart = find_form(s, cart).await.unwrap();
    let site = site(s, &cart).await;
    bind(s, &site, &variants, &[], &[]).await;
    bind(s, &site, &orders, &[], &[]).await;
    bind(s, &site, &cart, &["quantity"], &["variant", "quantity"]).await;
    let (a, variant) = visitor(s, &site, &variants).await;
    let (b, _) = visitor(s, &site, &variants).await;
    let (one, two) = tokio::join!(
        add(s, &site, &cart, a.clone(), json!({"variant":variant,"quantity":2})),
        add(s, &site, &cart, a.clone(), json!({"variant":variant,"quantity":3}))
    );
    let id = one.expect("first add")["id"].clone();
    assert_eq!(two.expect("second add")["id"], id);
    let id = serde_json::from_value(id).unwrap();
    let stored = find_record(s, id).await.unwrap();
    assert_eq!(stored.values["quantity"]["value"], 5);
    let count =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT count(*) AS count FROM form_records WHERE form_id=$1",
            [cart.id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count.try_get::<i64>("", "count").unwrap(), 1);
    assert!(get(s, &site, &cart, a.clone(), id).await.is_ok());
    assert_eq!(
        get(s, &site, &cart, b.clone(), id).await.unwrap_err().code(),
        "not_found"
    );
    for (headers, allowed) in [(b.clone(), false), (a.clone(), true)] {
        let result = public::update_record(
            State(s.clone()),
            Extension(site.clone()),
            headers,
            Path((site.slug.clone(), cart.key.clone(), id)),
            SiteJson(
                serde_json::from_value(json!({"values":{"quantity":7},"expected_updated_at":stored.updated_at}))
                    .unwrap(),
            ),
        )
        .await;
        if allowed {
            result.expect("owner update");
        } else {
            assert_eq!(result.unwrap_err().code(), "not_found");
        }
    }
    assert_eq!(find_record(s, id).await.unwrap().values["quantity"]["value"], 7);
    let order = add(s, &site, &orders, a.clone(), json!({})).await.unwrap()["id"].clone();
    let shipment = create_form(
        s,
        tenant,
        "shipments",
        json!({"fields":[
            {"field_id":"fld_order","key":"order","type":"relation","relation":{"form_key":"orders"}},
            {"field_id":"fld_owner","key":"recipient","type":"owner","inherit":"order","owner_can":{"read":true}}]}),
    )
    .await;
    let shipment = find_form(s, shipment).await.unwrap();
    bind(s, &site, &shipment, &["recipient"], &[]).await;
    let event = create(s, &shipment, staff, json!({"order":order}))
        .await
        .expect("staff shipment");
    assert_eq!(event.values["recipient"], stored.values["customer"]);
    assert_eq!(event.created_by, Some(staff));
    assert!(get(s, &site, &shipment, a, event.id).await.is_ok());
    assert_eq!(
        get(s, &site, &shipment, b, event.id).await.unwrap_err().code(),
        "not_found"
    );
}
