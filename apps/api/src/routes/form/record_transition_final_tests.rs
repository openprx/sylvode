#![cfg(test)]
//! Final-review regressions: one canonical field-key spelling for effects, receipts, locks and
//! legacy refresh, and ordinary forms keeping their pre-B3 write path.
use super::*;

async fn receipts(s: &AppState) -> (i64, i64) {
    let row =
        s.db.query_one(Statement::from_string(
            DbBackend::Postgres,
            "SELECT count(*) AS total, count(*) FILTER (WHERE reversed) AS reversed FROM form_counter_applications",
        ))
        .await
        .unwrap()
        .unwrap();
    (row.try_get("", "total").unwrap(), row.try_get("", "reversed").unwrap())
}

#[tokio::test]
async fn b3_final_indexed_reverse_spelling_undoes_the_recorded_receipt_once() {
    run_case("b3_final_indexed", async |s| {
        let u = create_user(s, "writer").await;
        let tenant = create_tenant(s, "shop", u, "owner").await;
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
                        {"when":"state:cancelled","target_field":"Stock","delta":"record['quantity']"}]}]),
        )
        .await;
        let sku = create(s, &products, u, json!({"stock":10})).await.unwrap().id;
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
        assert_eq!(receipts(s).await, (1, 1), "one receipt, reversed once");

        // A state effect on the same counter that is not the create effect's opposite would
        // re-derive a fresh delta, so the schema refuses it.
        let unpaired = json!({"fields":[status(),
            {"field_id":"fld_quantity","key":"quantity","type":"integer"},
            {"field_id":"fld_product","key":"product","type":"relation","relation":{"form_key":"products"},
             "effects":[{"when":"create","target_field":"stock","delta":"-record.quantity"},
                        {"when":"state:cancelled","target_field":"stock","delta":"1"}]}]});
        let issues = crate::forms::rules::check_schema(&unpaired, None);
        assert!(issues.errors.iter().any(|i| i.path.ends_with("/effects")), "{issues:?}");
    })
    .await;
}

#[tokio::test]
async fn b3_final_archived_claim_line_with_indexed_reverse_restores_by_receipt() {
    run_case("b3_final_archived", async |s| {
        let (u, products, lines, orders) = setup(s, false).await;
        let products = add_field(
            s,
            &products,
            json!({"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}}),
        )
        .await;
        let orders = add_field(s,&orders,json!({"field_id":"fld_status","key":"status","type":"single_select","options":["pending","done"],"initial":"pending","transitions":[{"key":"finish","from":["pending"],"to":"done","actors":["member","owner"]}]})).await;
        let mut schema = lines.schema.clone();
        schema["fields"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|f| f["key"] == "product")
            .unwrap()["effects"] = json!([{"when":"link","target_field":"stock","delta":"-record.quantity"},
                                           {"when":"state:done","target_field":"stock","delta":"record['quantity']"}]);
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
        let lines = find_form(s, lines.id).await.unwrap();
        let orders = find_form(s, orders.id).await.unwrap();
        let sku = create(s, &products, u, json!({"price":"2","stock":2})).await.unwrap();
        let line = create(s, &lines, u, json!({"product":sku.id,"quantity":2}))
            .await
            .unwrap();
        let order = create(s, &orders, u, json!({})).await.unwrap();
        assert_eq!(stock(s, sku.id).await, 0);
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
        assert_eq!(stock(s, sku.id).await, 2, "the archived line follows its receipt");
        assert_eq!(receipts(s).await, (1, 1));
    })
    .await;
}

#[tokio::test]
async fn b3_final_effect_refreshes_legacy_parent_with_mixed_case_key() {
    run_case("b3_final_items", async |s| {
        let (u, tenant, _, orders, sku) = inventory(s).await;
        let warehouses = form(
            s,
            tenant,
            "warehouses",
            json!([{"field_id":"fld_total","key":"total","type":"number","formula":{"op":"child_sum","relation_key":"Items","field":"stock"}}]),
        )
        .await;
        let warehouse = create(s, &warehouses, u, json!({})).await.unwrap().id;
        link(s, u, warehouse, link_request(&sku, "items")).await.unwrap();
        let total = async || find_record(s, warehouse).await.unwrap().values["total"]["decimal"].clone();
        assert_eq!(total().await, "10");
        create(s, &orders, u, json!({"quantity":1,"product":sku}))
            .await
            .unwrap();
        assert_eq!(stock(s, sku).await, 9);
        assert_eq!(total().await, "9");
    })
    .await;
}

#[tokio::test]
async fn b3_final_ordinary_edit_ignores_deep_legacy_ancestors() {
    run_case("b3_final_ordinary", async |s| {
        let u = create_user(s, "writer").await;
        let tenant = create_tenant(s, "plain", u, "owner").await;
        let leaves = form(
            s,
            tenant,
            "leaves",
            json!([{"field_id":"fld_quantity","key":"qty","type":"integer"},{"field_id":"fld_status","key":"status","type":"single_select","options":["a","b"]}]),
        )
        .await;
        let nodes = form(
            s,
            tenant,
            "nodes",
            json!([{"field_id":"fld_count","key":"count","type":"number","formula":{"op":"child_count","relation_key":"children"}}]),
        )
        .await;
        let leaf = create(s, &leaves, u, json!({"qty":1,"status":"a"})).await.unwrap().id;
        let mut child = leaf;
        // One more ancestor than the relation planner may explore.
        let depth = crate::forms::reader_context::MAX_EXPLORED_FORMS + 1;
        for _ in 0..depth {
            let node = create(s, &nodes, u, json!({})).await.unwrap().id;
            link(s, u, node, link_request(&child, "children")).await.unwrap();
            child = node;
        }
        edit(s, u, leaf, json!({"qty":2,"status":"b"}))
            .await
            .expect("an ordinary edit keeps its pre-B3 write path");
        let values = find_record(s, leaf).await.unwrap().values;
        assert_eq!((values["qty"]["value"].clone(), values["status"].clone()), (json!(2), json!("b")));
        assert_eq!(receipts(s).await, (0, 0));
    })
    .await;
}
