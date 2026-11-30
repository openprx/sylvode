#![cfg(test)]
use super::*;
use crate::forms::relation_v2::check_reverse_keys;
use crate::routes::context::tenant_fixture::{Tenant, seed_bot_user};
use crate::routes::form::{IdempotencyQuery, delete_form_record, restore_form_record};
use crate::site::{
    SiteRow,
    http::{ClientAddress, SiteJson},
    public, store,
};
use axum::{
    extract::Query,
    http::{HeaderMap, header},
    response::Response,
};
use sea_orm::TransactionTrait;

async fn add_field(state: &AppState, form: &FormResponse, field: Value) -> FormResponse {
    state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE project_forms SET schema=jsonb_set(schema,'{fields}',(schema->'fields') || jsonb_build_array($2::jsonb)) WHERE id=$1",
        [form.id.into(),field.into()])).await.expect("extend fixture");
    find_form(state, form.id).await.unwrap()
}

async fn site(state: &AppState, form: &FormResponse) -> SiteRow {
    let id = Uuid::new_v4();
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sites(id,workspace_id,project_id,slug,title,status) VALUES ($1,$2,$3,'shop','{}','published')",
            [id.into(), form.workspace_id.into(), form.project_id.into()],
        ))
        .await
        .expect("site");
    store::load_site(&state.db, id).await.unwrap().unwrap()
}

async fn bind(s: &AppState, site: &SiteRow, form: &FormResponse, read: &[&str], write: &[&str]) {
    bind_scoped(s, site, form, "own", read, write).await;
}

async fn bind_scoped(s: &AppState, site: &SiteRow, form: &FormResponse, scope: &str, read: &[&str], write: &[&str]) {
    store::insert_binding(
        &s.db,
        site.id,
        &form.key,
        form.id,
        &json!({"visitor":{"read":{"fields":read,"scope":scope},"submit":{"fields":write}}}),
    )
    .await
    .unwrap()
    .unwrap();
}

async fn fields(s: &AppState, site: &SiteRow, form: &FormResponse) -> Vec<Value> {
    let response = public::fields(
        State(s.clone()),
        Extension(site.clone()),
        HeaderMap::new(),
        Path((site.slug.clone(), form.key.clone())),
    )
    .await
    .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 32768).await.unwrap();
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    parsed["data"]["fields"].as_array().expect("site field list").clone()
}

async fn submit(
    s: &AppState,
    site: &SiteRow,
    form: &FormResponse,
    headers: HeaderMap,
) -> Result<Response, crate::site::http::SiteError> {
    public::submit_record(
        State(s.clone()),
        Extension(site.clone()),
        Extension(ClientAddress("fixture".into())),
        headers,
        Path((site.slug.clone(), form.key.clone())),
        SiteJson(serde_json::from_value(json!({"values":{}})).unwrap()),
    )
    .await
}

#[tokio::test]
async fn b1b_fix1_site_claim_requires_line_write_grant() {
    let db = scratch_or_skip!("claim_site_write");
    let s = state_for(&db);
    let (_, _, lines, orders) = setup(&s, false).await;
    let site = site(&s, &orders).await;
    bind(&s, &site, &lines, &["order"], &[]).await;
    bind(&s, &site, &orders, &["total"], &[]).await;
    let line = submit(&s, &site, &lines, HeaderMap::new())
        .await
        .expect("new visitor's line");
    let cookie = line.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(header::COOKIE, cookie.parse().unwrap());
    let refusal = submit(&s, &site, &orders, headers.clone())
        .await
        .expect_err("line grant required");
    assert_eq!(refusal.code(), "relation_not_writable");
    let row = s.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT (SELECT count(*) FROM form_records WHERE form_id=$1) AS orders, (SELECT count(*) FROM form_record_links WHERE field_id='fld_order') AS links",
        [orders.id.into()])).await.unwrap().unwrap();
    assert_eq!(
        (
            row.try_get::<i64>("", "orders").unwrap(),
            row.try_get::<i64>("", "links").unwrap()
        ),
        (0, 0)
    );
    store::replace_binding(
        &s.db,
        site.id,
        &lines.key,
        lines.id,
        &json!({"visitor":{"read":{"fields":["order"],"scope":"own"},"submit":{"fields":["order"]}}}),
    )
    .await
    .unwrap()
    .unwrap();
    submit(&s, &site, &orders, headers)
        .await
        .expect("explicit grant permits checkout");
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_fix1_site_formula_keeps_its_input_policy() {
    let db = scratch_or_skip!("site_formula_policy");
    let s = state_for(&db);
    let (_, _, _, orders) = setup(&s, false).await;
    let orders = add_field(&s, &orders, json!({"field_id":"fld_base","key":"base","type":"number"})).await;
    let orders = add_field(&s,&orders,json!({"field_id":"fld_copy","key":"copy","type":"number","formula":{"op":"add","args":["base","1"],"reverse":"lines"}})).await;
    let site = site(&s, &orders).await;
    bind_scoped(&s, &site, &orders, "public", &["copy", "total"], &[]).await;
    let visible = fields(&s, &site, &orders).await;
    assert_eq!(visible.iter().map(|f| &f["key"]).collect::<Vec<_>>(), vec!["total"]);
    // A reverse can sum the stored subtotal. The live product quote has no stored operand.
    let tx = s.db.begin().await.unwrap();
    crate::locks::lock_relation_project(&tx, orders.project_id)
        .await
        .unwrap();
    check_reverse_keys(&tx, orders.project_id, orders.id, &orders.key, &orders.schema)
        .await
        .expect("stored numeric operand");
    let mut invalid = orders.schema.clone();
    invalid["fields"][0]["formula"]["field"] = json!("quote");
    assert!(matches!(
        check_reverse_keys(&tx, orders.project_id, orders.id, &orders.key, &invalid).await,
        Err(ApiError::Coded {
            code: "relation_configuration",
            ..
        })
    ));
    tx.rollback().await.unwrap();
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_fix1_live_lookup_options_follow_each_hop() {
    let db = scratch_or_skip!("lookup_metadata");
    let s = state_for(&db);
    let (_, products, lines, orders) = setup(&s, false).await;
    let products = add_field(
        &s,
        &products,
        json!({"field_id":"fld_tier","key":"tier","type":"single_select","options":["basic","plus"]}),
    )
    .await;
    let lines = add_field(&s,&lines,json!({"field_id":"fld_tier","key":"tier","type":"lookup","lookup":{"mode":"live","via":"product","field":"tier"}})).await;
    let orders = add_field(
        &s,
        &orders,
        json!({"field_id":"fld_line","key":"line","type":"relation","relation":{"form_key":"lines"}}),
    )
    .await;
    let orders = add_field(&s,&orders,json!({"field_id":"fld_tier","key":"tier","type":"lookup","lookup":{"mode":"live","via":"line","field":"tier"}})).await;
    let site = site(&s, &orders).await;
    bind_scoped(&s, &site, &orders, "public", &["line", "tier"], &[]).await;
    bind_scoped(&s, &site, &lines, "public", &["tier", "product"], &[]).await;
    assert!(fields(&s, &site, &orders).await.iter().all(|f| f["key"] != "tier"));
    bind_scoped(&s, &site, &products, "public", &["tier"], &[]).await;
    let allowed = fields(&s, &site, &orders).await;
    assert_eq!(
        allowed.iter().find(|f| f["key"] == "tier").unwrap()["options"],
        json!(["basic", "plus"])
    );
    store::replace_binding(
        &s.db,
        site.id,
        &lines.key,
        lines.id,
        &json!({"visitor":{"read":{"fields":["tier"],"scope":"public"}}}),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(fields(&s, &site, &orders).await.iter().all(|f| f["key"] != "tier"));
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_fix1_claim_snapshots_normalized_order() {
    let db = scratch_or_skip!("checkout_snapshot");
    let s = state_for(&db);
    let (u, _, lines, orders) = setup(&s, false).await;
    let orders = add_field(
        &s,
        &orders,
        json!({"field_id":"fld_reference","key":"reference","type":"text","rules":{"normalize":[{"op":"upper"}]}}),
    )
    .await;
    let lines = add_field(&s,&lines,json!({"field_id":"fld_reference","key":"ref_copy","type":"lookup","lookup":{"mode":"snapshot","snapshot_on":"link","via":"order","field":"reference"}})).await;
    let bot = seed_bot_user(
        &s.db,
        &Tenant {
            workspace_id: orders.workspace_id,
            project_id: orders.project_id,
            member_id: u,
        },
    )
    .await;
    let evidence = s.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "UPDATE workspace_bots SET permissions='[\"read\",\"write\"]' WHERE id=$1 RETURNING encode(sha256(convert_to(token_hash,'UTF8')),'hex') AS fingerprint,transport_surface",
        [bot.into()])).await.unwrap().unwrap();
    let token = WriteCredential::Bot {
        fingerprint: evidence.try_get("", "fingerprint").unwrap(),
        transport: evidence.try_get("", "transport_surface").unwrap(),
    };
    for form in [&lines, &orders] {
        set_member_policy(
            &s,
            (form.workspace_id, form.project_id),
            form.id,
            json!({"record_scope":"owned"}),
        )
        .await;
    }
    let foreign = create(&s, &lines, u, json!({})).await.unwrap();
    let request = |values| serde_json::from_value(json!({"values":values})).expect("create request");
    let line = token
        .clone()
        .scope(Box::pin(create_record_for_form(
            &s,
            &lines,
            bot,
            "member",
            true,
            request(json!({})),
        )))
        .await
        .unwrap();
    assert_eq!(line.created_by, Some(bot));
    let order = token
        .scope(Box::pin(create_record_for_form(
            &s,
            &orders,
            bot,
            "member",
            true,
            request(json!({"reference":"shop"})),
        )))
        .await
        .unwrap();
    assert_eq!(link_count(&s, foreign.id).await, 0);
    assert_eq!(order.values["reference"], "SHOP");
    assert_eq!(
        find_record(&s, line.id).await.unwrap().values["ref_copy"],
        order.values["reference"]
    );
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_fix1_parent_decimal_stays_indexed_after_edit() {
    let db = scratch_or_skip!("parent_index");
    let s = state_for(&db);
    let (u, products, lines, orders) = setup(&s, false).await;
    let orders = add_field(&s,&orders,json!({"field_id":"fld_gross","key":"gross","type":"number","formula":{"op":"add","args":["total","1"],"scale":2}})).await;
    let product = create(&s, &products, u, json!({"price":"2.50"})).await.unwrap();
    let line = create(&s, &lines, u, json!({"quantity":2,"product":product.id}))
        .await
        .unwrap();
    let order = create(&s, &orders, u, json!({})).await.unwrap();
    edit(&s, u, line.id, json!({"quantity":3})).await.unwrap();
    assert_eq!(
        find_record(&s, order.id).await.unwrap().values["gross"],
        json!({"type":"decimal","decimal":"8.50"})
    );
    let row = s.db.query_one(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT record_id FROM form_record_field_index WHERE form_id=$1 AND field_key='gross' AND value_decimal=8.50",
        [orders.id.into()])).await.unwrap().expect("indexed amount");
    assert_eq!(row.try_get::<Uuid>("", "record_id").unwrap(), order.id);
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_fix1_restore_refreshes_order_before_ancestor() {
    let db = scratch_or_skip!("restore_rollup");
    let s = state_for(&db);
    let (u, products, lines, orders) = setup(&s, false).await;
    let ledger = create_form(&s,(orders.workspace_id,orders.project_id),"ledgers",
        json!({"fields":[{"field_id":"fld_book","key":"book","type":"formula","formula":{"op":"rollup_sum","reverse":"orders","field":"total","scale":2}}]})).await;
    let orders = add_field(&s,&orders,json!({"field_id":"fld_ledger","key":"ledger","type":"relation","relation":{"form_key":"ledgers","reverse":{"key":"orders","display":"list"}}})).await;
    let ledger = create(&s, &find_form(&s, ledger).await.unwrap(), u, json!({}))
        .await
        .unwrap();
    let product = create(&s, &products, u, json!({"price":"2.50"})).await.unwrap();
    let line = create(&s, &lines, u, json!({"quantity":2,"product":product.id}))
        .await
        .unwrap();
    let order = create(&s, &orders, u, json!({"ledger":ledger.id})).await.unwrap();
    let query = || Query(IdempotencyQuery { idempotency_key: None });
    session(u)
        .scope(Box::pin(delete_form_record(
            State(s.clone()),
            Extension(claims_for(u)),
            None,
            Path(order.id),
            query(),
        )))
        .await
        .unwrap();
    edit(&s, u, line.id, json!({"quantity":3})).await.unwrap();
    assert_eq!(find_record(&s, ledger.id).await.unwrap().values["book"], "0.00");
    session(u)
        .scope(Box::pin(restore_form_record(
            State(s.clone()),
            Extension(claims_for(u)),
            None,
            Path(order.id),
            query(),
        )))
        .await
        .unwrap();
    assert_eq!(find_record(&s, order.id).await.unwrap().values["total"], "7.50");
    assert_eq!(find_record(&s, ledger.id).await.unwrap().values["book"], "7.50");
    db.drop_self().await;
}

#[path = "record_link_commerce_final_tests.rs"]
mod final_review;

#[path = "record_owner_unique_tests.rs"]
mod owner_unique;
