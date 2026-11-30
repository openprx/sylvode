#![cfg(test)]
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
    // The same creator is now restricted to owned shipments. Both orders remain readable.
    set_member_policy(s, tenant, shipment.id, json!({"record_scope":"owned"})).await;
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE workspace_members SET role='member' WHERE workspace_id=$1 AND user_id=$2",
        [tenant.0.into(), staff.into()],
    ))
    .await
    .unwrap();
    let member_create = |form, values| {
        let req = serde_json::from_value(json!({"values":values})).unwrap();
        session(staff).scope(Box::pin(create_record_for_form(s, form, staff, "member", false, req)))
    };
    let own_order = member_create(&orders, json!({})).await.unwrap();
    let own = member_create(&shipment, json!({"order":own_order.id})).await.unwrap();
    assert_eq!(own.values["recipient"], json!({"kind":"user","id":staff}));
    let denied = member_create(&shipment, json!({"order":order})).await;
    assert!(
        matches!(denied, Err(ApiError::Forbidden(ref message)) if message == "form record ownership policy denied access")
    );
    let count =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT count(*) AS count FROM form_records WHERE form_id=$1",
            [shipment.id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count.try_get::<i64>("", "count").unwrap(), 2);
}

#[tokio::test]
async fn b2_two_visitors_adding_the_same_variant_keep_separate_rows() {
    let db = scratch_or_skip!("b2_two_visitors");
    let s = state_for(&db);
    let staff = create_user(&s, "staff").await;
    let tenant = create_tenant(&s, "shop", staff, "owner").await;
    let owner = json!({"field_id":"fld_owner","key":"customer","type":"owner","owner_can":{"read":true,"update":true}});
    // The SKU is a shared product identifier. An own-scoped relation target belongs to one visitor.
    let schema = json!({"fields":[owner,
        {"field_id":"fld_variant","key":"variant","type":"text"},
        {"field_id":"fld_order","key":"order","type":"text"},
        {"field_id":"fld_quantity","key":"quantity","type":"integer"}],
        "unique":[{"fields":["customer","variant","order"],"on_conflict":"merge:quantity"}]});
    let cart = find_form(&s, create_form(&s, tenant, "lines", schema).await)
        .await
        .unwrap();
    let site = site(&s, &cart).await;
    bind(&s, &site, &cart, &["quantity"], &["variant", "quantity"]).await;
    // Each first submission mints its own visitor cookie and assigns that visitor to the line.
    let add_line = |qty| {
        add(
            &s,
            &site,
            &cart,
            HeaderMap::new(),
            json!({"variant":"SKU-7","quantity":qty}),
        )
    };
    let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(add_line(2), add_line(3))
    })
    .await
    .unwrap();
    let line = |response: Value| serde_json::from_value::<Uuid>(response["id"].clone()).unwrap();
    let a = find_record(&s, line(a.unwrap())).await.unwrap();
    let b = find_record(&s, line(b.unwrap())).await.unwrap();
    assert_ne!(a.id, b.id);
    assert_ne!(a.values["customer"], b.values["customer"]);
    for (record, quantity) in [(a, 2), (b, 3)] {
        assert_eq!(record.values["customer"]["kind"], "site_visitor");
        assert_eq!(record.values["quantity"]["value"], quantity);
        assert_eq!(record.values["variant"], "SKU-7");
    }
    db.drop_self().await;
}

#[tokio::test]
async fn b2_visitor_delete_checks_binding_owner_and_current_cel() {
    use axum::response::IntoResponse as _;
    let db = scratch_or_skip!("b2_delete");
    let s = state_for(&db);
    let staff = create_user(&s, "staff").await;
    let tenant = create_tenant(&s, "shop", staff, "owner").await;
    let schema = json!({"fields":[
        {"field_id":"fld_owner","key":"customer","type":"owner","owner_can":{"read":true,"delete":"record.status == null"}},
        {"field_id":"fld_status","key":"status","type":"text"}]});
    let cart = find_form(&s, create_form(&s, tenant, "lines", schema).await)
        .await
        .unwrap();
    let site = site(&s, &cart).await;
    bind(&s, &site, &cart, &["status"], &["status"]).await;
    let (owner, id) = visitor(&s, &site, &cart).await;
    let (other, _) = visitor(&s, &site, &cart).await;
    let closed = add(&s, &site, &cart, owner.clone(), json!({"status":"closed"}))
        .await
        .unwrap();
    let closed = serde_json::from_value(closed["id"].clone()).unwrap();
    store::insert_binding(
        &s.db,
        site.id,
        "readonly",
        cart.id,
        &json!({"visitor":{"read":{"scope":"own","fields":["status"]}}}),
    )
    .await
    .unwrap()
    .unwrap();
    let delete = |headers, binding: &str, record| {
        public::delete_record(
            State(s.clone()),
            Extension(site.clone()),
            headers,
            Path((site.slug.clone(), binding.to_owned(), record)),
        )
    };
    for (headers, binding, target) in [
        (other, cart.key.as_str(), id),
        (owner.clone(), cart.key.as_str(), closed),
        (owner.clone(), cart.key.as_str(), Uuid::new_v4()),
        (owner.clone(), "readonly", id),
        (HeaderMap::new(), cart.key.as_str(), id),
    ] {
        let response = delete(headers, binding, target).await.unwrap_err().into_response();
        assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
        let body: Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(body, json!({"code":404,"error_code":"not_found","message":"not found"}));
    }
    assert!(find_record(&s, closed).await.unwrap().archived_at.is_none());
    assert!(find_record(&s, id).await.unwrap().archived_at.is_none());
    assert_eq!(
        delete(owner.clone(), &cart.key, id).await.unwrap().status(),
        axum::http::StatusCode::OK
    );
    assert!(find_record(&s, id).await.unwrap().archived_at.is_some());
    assert_eq!(delete(owner, &cart.key, id).await.unwrap_err().code(), "not_found");
    db.drop_self().await;
}

#[tokio::test]
async fn b2_watching_and_legacy_plugin_use_owner_for_owned_scope() {
    use crate::{nav::handlers::watching, routes::plugin_package::extension::record_contributions};
    use axum::response::IntoResponse as _;
    // Run the real feature-gated route, without changing the environment of parallel tests.
    if std::env::var_os(TEST_DATABASE_URL_ENV).is_some()
        && ["SV_FORM_PLUGIN_PACKAGES_ENABLED", "SV_FORM_PLUGIN_EXTENSIONS_ENABLED"]
            .iter()
            .any(|key| std::env::var(key).as_deref() != Ok("1"))
    {
        let result = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["b2_watching_and_legacy_plugin_use_owner_for_owned_scope", "--nocapture"])
            .env("SV_FORM_PLUGIN_PACKAGES_ENABLED", "1")
            .env("SV_FORM_PLUGIN_EXTENSIONS_ENABLED", "1")
            .status()
            .await
            .unwrap();
        assert!(result.success());
        return;
    }
    let db = scratch_or_skip!("b2_watching_plugin");
    let s = state_for(&db);
    let (workspace, record, owner, creator) = owned_member_record(&s).await;
    for user in [owner, creator] {
        s.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "INSERT INTO nav_watch_items(user_id,workspace_id,target_kind,target_id,position) VALUES($1,$2,'record',$3,0)",
            [user.into(),workspace.into(),record.into()])).await.unwrap();
        let watched = data(
            watching::list(State(s.clone()), Extension(claims_for(user)), Path(workspace))
                .await
                .unwrap()
                .into_response(),
        )
        .await;
        let plugin = record_contributions(State(s.clone()), Extension(claims_for(user)), Path(record)).await;
        assert_eq!(watched.as_array().unwrap().len(), 1);
        if user == owner {
            assert_eq!(watched[0]["id"], json!(record));
            assert!(watched[0]["href"].as_str().unwrap().contains(&record.to_string()));
            assert_eq!(data(plugin.unwrap().into_response()).await["items"], json!([]));
        } else {
            assert_eq!(watched[0], json!({"kind":"record","id":record,"accessible":false}));
            assert!(matches!(plugin, Err(ApiError::Forbidden(_))));
        }
    }
    db.drop_self().await;
}

async fn owned_member_record(s: &AppState) -> (Uuid, Uuid, Uuid, Uuid) {
    let owner = create_user(s, "owner").await;
    let creator = create_user(s, "creator").await;
    let tenant = create_tenant(s, "watch", owner, "owner").await;
    let schema = json!({"fields":[{"field_id":"fld_customer","key":"customer","type":"owner"}]});
    let form = find_form(s, create_form(s, tenant, "orders", schema).await)
        .await
        .unwrap();
    let record = create(s, &form, owner, json!({})).await.unwrap();
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET created_by=$2 WHERE id=$1",
        [record.id.into(), creator.into()],
    ))
    .await
    .unwrap();
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE workspace_members SET role='member' WHERE workspace_id=$1 AND user_id=$2",
        [tenant.0.into(), owner.into()],
    ))
    .await
    .unwrap();
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'member')",
        [tenant.0.into(), creator.into()],
    ))
    .await
    .unwrap();
    set_member_policy(s, tenant, form.id, json!({"record_scope":"owned"})).await;
    (tenant.0, record.id, owner, creator)
}

#[tokio::test]
async fn b2_mentions_owned_record_is_readable_by_its_owner() {
    use crate::services::mentions::{ReadableItem, can_read_item_now};
    let db = scratch_or_skip!("b2_mentions");
    let s = state_for(&db);
    let (_, record, owner, creator) = owned_member_record(&s).await;
    let item = ReadableItem::FormRecord(record);
    assert!(can_read_item_now(&s.db, owner, item).await.unwrap());
    assert!(!can_read_item_now(&s.db, creator, item).await.unwrap());
    db.drop_self().await;
}

#[path = "record_owner_fix1_tests.rs"]
mod fix1;

#[path = "record_transition_tests.rs"]
mod transition_tests;

#[path = "record_payment_tests.rs"]
mod payment_tests;
