#![cfg(test)]

use super::*;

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
