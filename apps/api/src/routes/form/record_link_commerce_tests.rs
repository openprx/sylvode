#![cfg(test)]
//! Bounded checkout regressions through the credential-scoped native writers.
use std::collections::BTreeSet;

use super::*;
use crate::routes::form::{
    FormResponse, RecordResponse, create_record_for_form, find_form, find_record, update_form_record,
};

fn session(user: Uuid) -> WriteCredential {
    WriteCredential::Session {
        subject: user.to_string(),
        version: 0,
        expires: None,
        session: Uuid::new_v4(),
    }
}
async fn create(state: &AppState, form: &FormResponse, user: Uuid, values: Value) -> Result<RecordResponse, ApiError> {
    let req = serde_json::from_value(json!({"values":values})).expect("request");
    session(user)
        .scope(Box::pin(create_record_for_form(state, form, user, "owner", false, req)))
        .await
}
async fn edit(state: &AppState, user: Uuid, id: Uuid, values: Value) -> Result<(), ApiError> {
    let req = serde_json::from_value(json!({"values":values})).expect("request");
    session(user)
        .scope(Box::pin(update_form_record(
            State(state.clone()),
            Extension(claims_for(user)),
            None,
            Path(id),
            Json(req),
        )))
        .await
        .map(|_| ())
}
async fn setup(state: &AppState, hidden: bool) -> (Uuid, FormResponse, FormResponse, FormResponse) {
    let user = create_user(state, "writer").await;
    let tenant = create_tenant(state, "shop", user, "owner").await;
    let products = create_form(
        state,
        tenant,
        "products",
        json!({"fields":[{"field_id":"fld_price","key":"price","type":"number"}]}),
    )
    .await;
    let mut order = json!({"field_id":"fld_order","key":"order","type":"relation","relation":{"form_key":"orders","reverse":{"key":"lines","display":"list"},"claim":{"form_key":"lines","scope":"own","min":1,"max":100,"match":"record.order == null"}}});
    if hidden {
        order["conditional"] = json!({"hidden_when":{"field":"status","equals":"closed"}});
    }
    // Cart lines and orders carry the record owner (F7): a claim matches the caller's own lines.
    // A visitor's claim updates its cart line, which the owner may do until the line is ordered.
    let line_owner = json!({"field_id":"fld_customer","key":"customer","type":"owner","owner_can":{"read":true,"update":"record.order == null"}});
    let owner = json!({"field_id":"fld_customer","key":"customer","type":"owner","owner_can":{"read":true}});
    let line_schema = json!({"fields":[order, line_owner,
        {"field_id":"fld_status","key":"status","type":"text"},
        {"field_id":"fld_product","key":"product","type":"relation","relation":{"form_key":"products"}},
        {"field_id":"fld_quote","key":"quote","type":"lookup","lookup":{"via":"product","field":"price","mode":"live"}},
        {"field_id":"fld_quantity","key":"quantity","type":"integer"},
        {"field_id":"fld_subtotal","key":"subtotal","type":"formula","formula":{"op":"multiply","args":["quantity","unit"],"scale":2}},
        {"field_id":"fld_unit","key":"unit","type":"lookup","lookup":{"via":"product","field":"price","mode":"snapshot","snapshot_on":"link"}}
    ]});
    let order_schema = json!({"fields":[{
        "field_id":"fld_total","key":"total","type":"formula",
        "formula":{"op":"rollup_sum","reverse":"lines","field":"subtotal","scale":2}
    }, owner]});
    let lines = create_form(state, tenant, "lines", line_schema).await;
    let orders = create_form(state, tenant, "orders", order_schema).await;
    (
        user,
        find_form(state, products).await.expect("products"),
        find_form(state, lines).await.expect("lines"),
        find_form(state, orders).await.expect("orders"),
    )
}

#[tokio::test]
async fn b1b_hidden_claim_rolls_back_order_links_and_events() {
    let db = scratch_or_skip!("hidden_claim");
    let s = state_for(&db);
    let (u, _, lines, orders) = setup(&s, true).await;
    let line = create(&s, &lines, u, json!({"status":"closed"})).await.expect("line");
    let result = create(&s, &orders, u, json!({})).await;
    assert!(
        matches!(
            result,
            Err(ApiError::Coded {
                code: "relation_not_writable",
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(link_count(&s, line.id).await, 0);
    let counts = "SELECT (SELECT count(*) FROM form_records WHERE form_id=$1) AS orders,
        (SELECT count(*) FROM business_events WHERE event_type='form.record.relation_changed') AS events";
    let row =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            counts,
            [orders.id.into()],
        ))
        .await
        .expect("query")
        .expect("counts");
    assert_eq!(row.try_get::<i64>("", "orders").unwrap(), 0);
    assert_eq!(row.try_get::<i64>("", "events").unwrap(), 0);
    assert!(find_record(&s, line.id).await.unwrap().values.get("unit").is_none());
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_only_inserted_trigger_captures_snapshot_and_rollup() {
    let db = scratch_or_skip!("snapshot_trigger");
    let s = state_for(&db);
    let (u, products, lines, orders) = setup(&s, false).await;
    let product = create(&s, &products, u, json!({"price":"4.25"}))
        .await
        .expect("product");
    let line = create(&s, &lines, u, json!({"product":product.id,"quantity":2}))
        .await
        .expect("line");
    assert!(line.values.get("unit").is_none());
    edit(&s, u, product.id, json!({"price":"7.50"})).await.expect("price");
    let order = create(&s, &orders, u, json!({})).await.expect("checkout");
    assert_eq!(order.values["total"], "15.00");
    let stored = find_record(&s, line.id).await.expect("line");
    assert_eq!(
        stored.values["unit"],
        find_record(&s, product.id).await.unwrap().values["price"]
    );
    for k in ["product", "order", "quote"] {
        assert!(stored.values.get(k).is_none());
    }
    edit(&s, u, product.id, json!({"price":"12"})).await.expect("new offer");
    edit(&s, u, line.id, json!({"order":order.id}))
        .await
        .expect("same membership");
    let mut displayed = find_record(&s, line.id).await.unwrap().values;
    assert_eq!(displayed["unit"], stored.values["unit"]);
    assert!(
        edit(&s, u, line.id, json!({"unit":stored.values["unit"]}))
            .await
            .is_err()
    );
    assert!(edit(&s, u, line.id, json!({"quote":null})).await.is_err());
    crate::forms::relation_v2::present(
        &s.db,
        &crate::forms::relation_v2::Reader::ConsoleUser { user: u, role: "owner" },
        &lines,
        line.id,
        &mut displayed,
        &BTreeSet::new(),
        &[],
    )
    .await
    .expect("live lookup");
    assert_eq!(
        displayed["quote"],
        find_record(&s, product.id).await.unwrap().values["price"]
    );
    set_member_policy(
        &s,
        (orders.workspace_id, orders.project_id),
        products.id,
        json!({"fields":{"price":{"read":false}}}),
    )
    .await;
    let mut restricted = stored.values.clone();
    crate::forms::relation_v2::present(
        &s.db,
        &crate::forms::relation_v2::Reader::ConsoleUser {
            user: u,
            role: "member",
        },
        &lines,
        line.id,
        &mut restricted,
        &BTreeSet::new(),
        &[],
    )
    .await
    .expect("field policy");
    assert!(restricted["quote"].is_null());
    assert_eq!(restricted["unit"], stored.values["unit"]);
    edit(&s, u, line.id, json!({"quantity":3}))
        .await
        .expect("recalculate parent");
    assert_eq!(find_record(&s, order.id).await.unwrap().values["total"], "22.50");
    edit(&s, u, line.id, json!({"order":null})).await.expect("unlink");
    assert_eq!(find_record(&s, order.id).await.unwrap().values["total"], "0.00");
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_parallel_claims_have_one_winner() {
    let db = scratch_or_skip!("parallel_claim");
    let s = state_for(&db);
    let (u, _, lines, orders) = setup(&s, false).await;
    let line = create(&s, &lines, u, json!({})).await.expect("line");
    let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(create(&s, &orders, u, json!({})), create(&s, &orders, u, json!({})))
    })
    .await
    .expect("bounded claims");
    let (winner, loser) = if a.is_ok() { (a, b) } else { (b, a) };
    assert!(winner.is_ok(), "both claims failed: {winner:?}, {loser:?}");
    assert!(
        matches!(
            loser,
            Err(ApiError::Coded {
                code: "claim_empty",
                ..
            })
        ),
        "{loser:?}"
    );
    assert_eq!(link_count(&s, line.id).await, 1);
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_filtered_rollup_refuses_501_members() {
    let db = scratch_or_skip!("filtered_limit");
    let s = state_for(&db);
    let u = create_user(&s, "owner").await;
    let tenant = create_tenant(&s, "filtered", u, "owner").await;
    let line_schema = json!({"fields":[{
        "field_id":"fld_order","key":"order","type":"relation",
        "relation":{"form_key":"orders","reverse":{"key":"lines","display":"list"}}
    }]});
    let order_schema = json!({"fields":[{
        "field_id":"fld_total","key":"total","type":"formula",
        "formula":{"op":"rollup_count","where":"true","reverse":"lines","scale":0}
    }]});
    let lines = create_form(&s, tenant, "lines", line_schema).await;
    let orders = create_form(&s, tenant, "orders", order_schema).await;
    let order = create_record(&s, tenant, orders, u).await;
    s.db.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "WITH members AS (INSERT INTO form_records(workspace_id,project_id,form_id,created_by) SELECT $1,$2,$3,$4 FROM generate_series(1,500) RETURNING id)
         INSERT INTO form_record_links(workspace_id,project_id,source_record_id,field_id,relation_key,relation_type,target_type,target_id)
         SELECT $1,$2,id,'fld_order','order','relation','form_record',$5 FROM members",
        [tenant.0.into(),tenant.1.into(),lines.into(),u.into(),order.to_string().into()])).await.expect("500 members");
    edit(&s, u, order, json!({})).await.expect("500 accepted");
    assert_eq!(find_record(&s, order).await.unwrap().values["total"], "500");
    let form = find_form(&s, lines).await.unwrap();
    let result = create(&s, &form, u, json!({"order":order})).await;
    assert!(
        matches!(
            result,
            Err(ApiError::Coded {
                code: "relation_work_limit",
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(find_record(&s, order).await.unwrap().values["total"], "500");
    db.drop_self().await;
}

#[path = "record_link_commerce_fix1_tests.rs"]
mod fix1;

#[tokio::test]
async fn b2_computed_shipping_fee_and_decimal_overflow_rollback() {
    let db = scratch_or_skip!("b2_computed");
    let state = state_for(&db);
    let user = create_user(&state, "shipping").await;
    let tenant = create_tenant(&state, "shipping", user, "owner").await;
    let schema = json!({"version":"sv.form.schema.v2","fields":[
        {"field_id":"fld_subtotal","key":"subtotal","type":"number"},
        {"field_id":"fld_shipping_fee","key":"shipping_fee","type":"computed","computed":{
            "cel":"decimal_cmp(record.subtotal,'199.00') >= 0 ? '0.00' : '12.00'","result":"decimal"}},
        {"field_id":"fld_total","key":"total","type":"computed","computed":{
            "cel":"decimal_add(record.subtotal,'1')","result":"decimal"}}
    ]});
    crate::forms::schema::ensure_valid_schema(&schema, None).expect("valid shipping schema");
    let id = create_form(&state, tenant, "shipping", schema).await;
    let form = find_form(&state, id).await.expect("form");
    let record = create(&state, &form, user, json!({"subtotal":"198.99"}))
        .await
        .expect("below threshold");
    assert_eq!(record.values["shipping_fee"], "12.00");
    edit(&state, user, record.id, json!({"subtotal":"199.00"}))
        .await
        .expect("at threshold");
    let previous = find_record(&state, record.id).await.expect("updated");
    assert_eq!(previous.values["shipping_fee"], "0.00");
    let err = edit(
        &state,
        user,
        record.id,
        json!({"subtotal":"79228162514264337593543950335"}),
    )
    .await;
    assert!(
        matches!(
            err,
            Err(ApiError::Coded {
                code: "decimal_overflow",
                ..
            })
        ),
        "{err:?}"
    );
    assert!(
        edit(&state, user, record.id, json!({"shipping_fee":"99"}))
            .await
            .is_err()
    );
    assert_eq!(
        find_record(&state, record.id).await.expect("stored").values,
        previous.values
    );
    db.drop_self().await;
}
