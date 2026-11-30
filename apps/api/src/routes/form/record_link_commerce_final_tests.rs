#![cfg(test)]
//! Regressions for the B1b final review: the operator write list of a checkout claim, live lookup
//! metadata over a stored snapshot, an order-total snapshot at checkout and the parent rule set.
use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest as _, Sha256};

/// A site operator session for a new workspace `member`; the cookie header that carries it.
async fn operator(s: &AppState, site: &SiteRow, workspace: Uuid) -> (Uuid, HeaderMap) {
    let user = create_user(s, "operator").await;
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
        [workspace.into(), user.into()],
    ))
    .await
    .expect("membership");
    store::upsert_role(&s.db, site.id, user, "site_operator")
        .await
        .unwrap()
        .expect("site role");
    let bytes = *Uuid::new_v4().as_bytes();
    let secret = [bytes, bytes].concat();
    store::insert_session(&s.db, &Sha256::digest(&secret), site.id, user, 0, 3_600)
        .await
        .expect("operator session");
    let mut headers = HeaderMap::new();
    let cookie = format!("sv_site_op={}", URL_SAFE_NO_PAD.encode(&secret));
    headers.insert(header::COOKIE, cookie.parse().unwrap());
    (user, headers)
}

#[tokio::test]
async fn b1b_final_operator_claim_honours_role_exclusion() {
    let db = scratch_or_skip!("claim_operator_exclusion");
    let s = state_for(&db);
    let (_, _, lines, orders) = setup(&s, false).await;
    // The claim predicate reads only a field the role keeps, so the write list alone decides.
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE project_forms SET schema=jsonb_set(schema,'{fields,0,relation,claim,match}','\"record.status == null\"') WHERE id=$1",
        [lines.id.into()],
    ))
    .await
    .expect("claim predicate");
    let lines = find_form(&s, lines.id).await.unwrap();
    let site = site(&s, &orders).await;
    let (member, headers) = operator(&s, &site, orders.workspace_id).await;
    let lines_projection = json!({"operator":{"read":{"fields":["order","quantity","status"],"scope":"all"},"update":{"fields":["order"]}}});
    store::insert_binding(&s.db, site.id, &lines.key, lines.id, &lines_projection)
        .await
        .unwrap()
        .unwrap();
    let orders_projection =
        json!({"visitor":{"submit":{"fields":[]}},"operator":{"read":{"fields":["total"],"scope":"all"}}});
    store::insert_binding(&s.db, site.id, &orders.key, orders.id, &orders_projection)
        .await
        .unwrap()
        .unwrap();
    set_member_policy(
        &s,
        (lines.workspace_id, lines.project_id),
        lines.id,
        json!({"fields":{"order":{"read":false}}}),
    )
    .await;
    let request = serde_json::from_value(json!({"values":{"quantity":1}})).expect("line request");
    let line = session(member)
        .scope(Box::pin(create_record_for_form(
            &s, &lines, member, "member", false, request,
        )))
        .await
        .expect("operator's own line");
    let refusal = submit(&s, &site, &orders, headers.clone())
        .await
        .expect_err("the role excludes the claim relation");
    assert_eq!(refusal.code(), "relation_not_writable");
    assert_eq!(link_count(&s, line.id).await, 0);
    let row =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT count(*) AS count FROM form_records WHERE form_id=$1",
            [orders.id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "count").unwrap(), 0);
    s.db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "DELETE FROM form_permissions WHERE form_id=$1 AND subject_id='member'",
        [lines.id.into()],
    ))
    .await
    .unwrap();
    submit(&s, &site, &orders, headers)
        .await
        .expect("without the exclusion the operator checks out");
    assert_eq!(link_count(&s, line.id).await, 1);
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_final_live_lookup_of_snapshot_keeps_its_type() {
    let db = scratch_or_skip!("lookup_snapshot_metadata");
    let s = state_for(&db);
    let (_, _, lines, orders) = setup(&s, false).await;
    let orders = add_field(
        &s,
        &orders,
        json!({"field_id":"fld_line","key":"line","type":"relation","relation":{"form_key":"lines"}}),
    )
    .await;
    let orders = add_field(&s,&orders,json!({"field_id":"fld_unit_copy","key":"unit_copy","type":"lookup","lookup":{"mode":"live","via":"line","field":"unit"}})).await;
    let site = site(&s, &orders).await;
    bind_scoped(&s, &site, &orders, "public", &["line", "unit_copy"], &[]).await;
    // The captured price is published; the product form has no binding at all.
    bind_scoped(&s, &site, &lines, "public", &["unit"], &[]).await;
    let listed = fields(&s, &site, &orders).await;
    let copy = listed
        .iter()
        .find(|f| f["key"] == "unit_copy")
        .unwrap_or_else(|| panic!("live lookup of a readable snapshot is listed: {listed:?}"));
    let unit = fields(&s, &site, &lines).await;
    let unit = unit.iter().find(|f| f["key"] == "unit").expect("snapshot listed");
    assert_eq!(copy["type"], unit["type"]);
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_final_checkout_snapshots_order_total() {
    let db = scratch_or_skip!("checkout_total_snapshot");
    let s = state_for(&db);
    let (u, products, lines, orders) = setup(&s, false).await;
    let lines = add_field(&s,&lines,json!({"field_id":"fld_order_total","key":"order_total","type":"lookup","lookup":{"mode":"snapshot","snapshot_on":"link","via":"order","field":"total"}})).await;
    let product = create(&s, &products, u, json!({"price":"2.50"})).await.unwrap();
    let line = create(&s, &lines, u, json!({"quantity":2,"product":product.id}))
        .await
        .unwrap();
    let order = create(&s, &orders, u, json!({})).await.expect("acyclic total snapshot");
    assert_eq!(order.values["total"], "5.00");
    let stored = find_record(&s, line.id).await.unwrap().values;
    assert_eq!(stored["subtotal"], "5.00");
    assert_eq!(stored["order_total"], order.values["total"]);
    db.drop_self().await;
}

#[tokio::test]
async fn b1b_final_parent_refresh_uses_parent_rule_set() {
    let db = scratch_or_skip!("parent_rule_set");
    let s = state_for(&db);
    let (u, products, lines, orders) = setup(&s, false).await;
    let product = create(&s, &products, u, json!({"price":"2.50"})).await.unwrap();
    let line = create(&s, &lines, u, json!({"quantity":2,"product":product.id}))
        .await
        .unwrap();
    let order = create(&s, &orders, u, json!({})).await.unwrap();
    // Only the parent names this plugin rule; no installation provides it.
    add_field(&s,&orders,json!({"field_id":"fld_gross","key":"gross","type":"number","formula":{"op":"add","args":["total","1"],"scale":2},
        "rules":{"normalize":[{"plugin":{"package":"qa/parent-only","rule":"round"}}]}})).await;
    let refused = edit(&s, u, line.id, json!({"quantity":3}))
        .await
        .expect_err("the parent's rule refuses");
    let detail = format!("{refused:?}");
    // The parent's own prepared entry answers, not a missing entry of the line's rule set.
    assert!(detail.contains("installation_not_active"), "{detail}");
    assert!(!detail.contains("plugin_failed"), "{detail}");
    assert_eq!(
        find_record(&s, line.id).await.unwrap().values["quantity"],
        json!({"type":"integer","value":2})
    );
    assert_eq!(find_record(&s, order.id).await.unwrap().values["total"], "5.00");
    db.drop_self().await;
}
