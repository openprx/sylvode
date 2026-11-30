#![cfg(test)]
use super::super::fix1::{first_submission, form, scenario};
use super::*;
use axum::response::IntoResponse;

fn simple_orders() -> Value {
    let mut schema = order_schema();
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .retain(|f| f["type"] != "relation");
    schema
}

#[tokio::test]
async fn b4_fix1_upgraded_address_preserves_site_mask() {
    scenario("b4_address_mask", async |s, _, tenant| {
        let mask = json!({"keep_last":2,"char":"*","outlets":["site"]});
        let f = form(
            s,
            tenant,
            "customers",
            json!({"fields":[
            {"field_id":"fld_owner","key":"buyer","type":"owner","owner_can":{"read":true}},
            {"field_id":"fld_address","key":"address","type":"\u{00a0}address\t","mask":mask}]}),
        )
        .await;
        let site = site(s, &f).await;
        bind(s, &site, &f, &["address"], &[]).await;
        let (visitor, id) = visitor(s, &site, &f).await;
        s.db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_records SET values=values || $2 WHERE id=$1",
            [id.into(), json!({"address":"Old Street"}).into()],
        ))
        .await
        .unwrap();
        s.db.execute_unprepared("DROP TABLE form_payment_intents")
            .await
            .unwrap();
        s.db.execute_unprepared(include_str!("../../../../../migrations/0162_form_payment_intents.sql"))
            .await
            .unwrap();
        let stored = find_record(s, id).await.unwrap();
        assert_eq!(stored.values["address"], json!({"line1":"Old Street"}));
        assert_eq!(
            crate::forms::record_export::export_field_text("address", &stored.values["address"], "en"),
            "Old Street"
        );
        assert_eq!(find_form(s, f.id).await.unwrap().schema["fields"][1]["mask"], mask);
        assert_eq!(
            get(s, &site, &f, visitor, id).await.unwrap()["values"]["address"],
            "********et"
        );
    })
    .await;
}

#[tokio::test]
async fn b4_fix1_only_one_runnable_expiry_per_payment_machine() {
    scenario("b4_expiry", async |s, u, tenant| {
        let validate = |schema: &Value| crate::forms::schema::ensure_valid_schema(schema, None);
        for patch in [
            json!({"to":"cancelled"}),
            json!({"guard":"false"}),
            json!({"requires":["quantity"]}),
        ] {
            let mut schema = order_schema();
            schema["fields"][1]["transitions"][2]
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(matches!(
                validate(&schema),
                Err(ApiError::Coded {
                    code: "schema_invalid",
                    ..
                })
            ));
        }
        let mut schema = order_schema();
        let mut duplicate = schema["fields"][2].clone();
        duplicate["key"] = json!("second");
        duplicate["field_id"] = json!("fld_second");
        schema["fields"].as_array_mut().unwrap().push(duplicate);
        assert!(validate(&schema).is_err());
        let mut schema = order_schema();
        let mut competing = schema["fields"][1]["transitions"][2].clone();
        competing["key"] = json!("also_due");
        schema["fields"][1]["transitions"]
            .as_array_mut()
            .unwrap()
            .push(competing);
        assert!(validate(&schema).is_err());
        let mut schema = order_schema();
        schema["fields"][1]["transitions"][2]["key"] = json!("release_reservation");
        validate(&schema).unwrap();
        let sku_form = form(
            s,
            tenant,
            "products",
            json!({"fields":[{"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}}]}),
        )
        .await;
        let sku = create(s, &sku_form, u, json!({"stock":1})).await.unwrap().id;
        let orders = form(s, tenant, "orders", schema).await;
        let order = create(s, &orders, u, json!({"product":sku,"quantity":1,"total":"9.00"}))
            .await
            .unwrap();
        assert_eq!(find_record(s, sku).await.unwrap().values["stock"]["value"], 0);
        assert_eq!(
            payments::TEST_MOCK_ENABLED.scope((), start(s, u, order.id)).await["data"]["status"],
            "pending"
        );
        let now =
            platform::timestamp::Timestamp::from_unix_timestamp(order.created_at.unix_timestamp() + 901, 0).unwrap();
        let mut cursor = None;
        for count in [1, 0] {
            assert_eq!(
                crate::forms::run_timed_transitions(s, now, &mut cursor).await.unwrap(),
                count
            );
            assert_eq!(find_record(s, sku).await.unwrap().values["stock"]["value"], 1);
        }
        assert_eq!(
            find_record(s, order.id).await.unwrap().values["payment"]["status"],
            "expired"
        );
    })
    .await;
}

#[tokio::test]
async fn b4_fix1_start_snapshots_computed_price_and_refreshes_parent() {
    scenario("b4_snapshot", snapshot_case).await;
}

async fn snapshot_case(s: &AppState, u: Uuid, tenant: (Uuid, Uuid)) {
    let mut schema = simple_orders();
    schema["fields"][3] = json!({"field_id":"fld_total","key":"total","type":"computed","computed":{
            "result":"int","cel":"record.payment.status == 'pending' ? 29 : 19"}});
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"field_id":"fld_batch","key":"batch","type":"relation",
            "relation":{"form_key":"batches","reverse":{"key":"orders","display":"list"}}}));
    let orders = form(s, tenant, "orders", schema).await;
    let batches = form(s,tenant,"batches",json!({"fields":[{"field_id":"fld_pending","key":"pending","type":"formula",
            "formula":{"op":"rollup_count","reverse":"orders","where":"record.payment.status == 'pending'","scale":0}}]})).await;
    let batch = create(s, &batches, u, json!({})).await.unwrap().id;
    let order = create(s, &orders, u, json!({"batch":batch})).await.unwrap();
    assert_eq!(order.values["total"], 19);
    payments::TEST_MOCK_ENABLED
        .scope((), async {
            assert_eq!(start(s, u, order.id).await["data"]["status"], "pending");
            assert_eq!(find_record(s, order.id).await.unwrap().values["total"], 29);
            let query = Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT amount FROM form_payment_intents WHERE record_id=$1",
                [order.id.into()],
            );
            let amount: Value =
                s.db.query_one(query)
                    .await
                    .unwrap()
                    .unwrap()
                    .try_get("", "amount")
                    .unwrap();
            assert_eq!(amount, 19);
            assert_eq!(find_record(s, batch).await.unwrap().values["pending"], "1");
            assert_eq!(
                settle(s, u, order.id, Outcome::Success).await.unwrap()["status"],
                "succeeded"
            );
            assert_eq!(find_record(s, batch).await.unwrap().values["pending"], "0");
        })
        .await;
}

#[tokio::test]
async fn b4_fix1_gallery_refuses_separate_attachments() {
    scenario("b4_attachment", async |s, u, tenant| {
        let f = form(
            s,
            tenant,
            "photos",
            json!({"fields":[{"field_id":"fld_images","key":"images","type":"image","multiple":true}]}),
        )
        .await;
        let req =
            serde_json::from_value(json!({"field_key":"images","file_name":"photo.png","storage_key":"photo.png"}))
                .unwrap();
        let result = session(u)
            .scope(crate::routes::form::create_form_attachment(
                State(s.clone()),
                Extension(claims_for(u)),
                None,
                Path(f.id),
                Json(req),
            ))
            .await;
        assert!(matches!(
            result,
            Err(ApiError::Coded {
                code: "gallery_attachment",
                ..
            })
        ));
    })
    .await;
}

#[tokio::test]
async fn b4_fix1_concurrent_success_and_replay_emit_one_paid_event() {
    scenario("b4_single_paid", async |s, u, tenant| {
        let orders = form(s, tenant, "orders", simple_orders()).await;
        let order = create(s, &orders, u, json!({"total":"8.00"})).await.unwrap().id;
        payments::TEST_MOCK_ENABLED
            .scope((), async {
                assert_eq!(start(s, u, order).await["data"]["status"], "pending");
                let (a, b) = tokio::join!(
                    settle(s, u, order, Outcome::Success),
                    settle(s, u, order, Outcome::Success)
                );
                let paid = a.unwrap();
                assert_eq!(paid["status"], "succeeded");
                assert_eq!(b.unwrap(), paid);
                assert_eq!(settle(s, u, order, Outcome::Success).await.unwrap(), paid);
            })
            .await;
        let events =
            s.db.query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT count(*) AS paid FROM form_events WHERE record_id=$1 AND event_type='form.record.transitioned'
             AND payload#>>'{values,status,to}'='paid'",
                [order.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(events.try_get::<i64>("", "paid").unwrap(), 1);
    })
    .await;
}

#[tokio::test]
async fn b4_fix1_site_payment_validation_returns_generic_error() {
    scenario("b4_site_error", async |s, _, tenant| {
        let mut schema = simple_orders();
        schema["fields"][1]["rules"] =
            json!({"validate":[{"rule":"enum","values":["pending","cancelled","expired","refunded"]}]});
        let orders = form(s, tenant, "orders", schema).await;
        let site = site(s, &orders).await;
        bind(s, &site, &orders, &["payment", "total"], &["total"]).await;
        let (cookie, row) = first_submission(s, &site, &orders, json!({"total":"7.50"})).await;
        let id = serde_json::from_value(row["id"].clone()).unwrap();
        let path = || Path((site.slug.clone(), orders.key.clone(), id, "payment".to_string()));
        payments::TEST_MOCK_ENABLED
            .scope((), async {
                let start = public::payment_start(State(s.clone()), Extension(site.clone()), cookie.clone(), path())
                    .await
                    .unwrap();
                assert_eq!(data(start).await["status"], "pending");
                let error = public::payment_mock(
                    State(s.clone()),
                    Extension(site.clone()),
                    cookie,
                    path(),
                    SiteJson(Callback {
                        outcome: Outcome::Success,
                    }),
                )
                .await
                .unwrap_err()
                .into_response();
                assert_eq!(error.status(), 422);
                let body: Value = serde_json::from_slice(&to_bytes(error.into_body(), 65536).await.unwrap()).unwrap();
                assert_eq!(body["error_code"], "validation_failed");
                assert_eq!(body["message"], "payment action failed");
                assert!(body["details"].is_null());
                assert_eq!(find_record(s, id).await.unwrap().values["payment"]["status"], "pending");
            })
            .await;
    })
    .await;
}
