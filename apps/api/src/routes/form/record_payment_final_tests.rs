#![cfg(test)]
//! Final review: no accepted payment configuration can leave its expiry write refusable.
use super::*;

#[test]
fn b4_final_expiry_destination_cannot_be_refused_by_state_rules_or_uniqueness() {
    let validate = |schema: &Value| crate::forms::schema::ensure_valid_schema(schema, None);
    validate(&order_schema()).expect("the base payment machine stays valid");
    // The reviewer's case: a state validation rule that admits the outcomes but not `expired`.
    let mut enum_rule = order_schema();
    enum_rule["fields"][1]["rules"] =
        json!({"validate":[{"rule":"enum","values":["pending","paid","cancelled","refunded"]}]});
    // A CEL rule cannot be decided at save, even one that admits every option.
    let mut any_rule = order_schema();
    any_rule["fields"][1]["rules"] = json!({"validate":[{"cel":"value != ''"}]});
    let mut unique_state = order_schema();
    unique_state["unique"] = json!([{"fields":["customer","status"],"on_conflict":"refuse"}]);
    for (case, schema) in [("enum", &enum_rule), ("cel", &any_rule), ("unique", &unique_state)] {
        // Each schema is valid without the payment, so the refusal below is the expiry guarantee.
        let mut unpaid = schema.clone();
        unpaid["fields"]
            .as_array_mut()
            .unwrap()
            .retain(|f| f["type"] != "payment");
        validate(&unpaid).unwrap_or_else(|e| panic!("{case} without payment: {e:?}"));
        assert!(
            matches!(
                validate(schema),
                Err(ApiError::Coded {
                    code: "schema_invalid",
                    ..
                })
            ),
            "{case}: {:?}",
            validate(schema)
        );
    }
    let mut empty_rules = order_schema();
    empty_rules["fields"][1]["rules"] = json!({"validate":[]});
    validate(&empty_rules).expect("an empty rule list refuses nothing");
    // A built-in rule that admits the expiry option is provably harmless to the timer.
    let mut admits_expiry = order_schema();
    admits_expiry["fields"][1]["rules"] =
        json!({"validate":[{"rule":"enum","values":["pending","cancelled","expired","refunded"]}]});
    validate(&admits_expiry).expect("the expiry option passes every built-in rule");
}

#[tokio::test]
async fn b4_final_visitor_cancel_closes_the_intent_and_releases_stock_once() {
    let db = scratch_or_skip!("b4_final_cancel");
    let s = state_for(&db);
    let u = create_user(&s, "staff").await;
    let tenant = create_tenant(&s, "shop", u, "owner").await;
    let products = create_form(
        &s,
        tenant,
        "products",
        json!({"fields":[{"field_id":"fld_customer","key":"customer","type":"owner","owner_can":{"read":true}},
            {"field_id":"fld_stock","key":"stock","type":"integer","default":{"value":1},"counter":{"min":0,"max":1}}]}),
    )
    .await;
    let products = find_form(&s, products).await.unwrap();
    // The owner may cancel a pending order; the same transition is the payment's failure outcome.
    let mut schema = order_schema();
    schema["fields"][0]["owner_can"]["transitions"] = json!(["refund", "cancel"]);
    schema["fields"][1]["transitions"][1]["actors"] = json!(["system", "owner"]);
    crate::forms::schema::ensure_valid_schema(&schema, None).expect("owner cancellation is a valid payment machine");
    let orders = create_form(&s, tenant, "orders", schema).await;
    let orders = find_form(&s, orders).await.unwrap();
    let site = site(&s, &orders).await;
    bind(&s, &site, &products, &["stock"], &[]).await;
    bind(
        &s,
        &site,
        &orders,
        &["status", "payment", "total", "quantity", "product"],
        &["total", "quantity", "product", "status"],
    )
    .await;
    let (buyer, sku) = visitor(&s, &site, &products).await;
    let stock = async || find_record(&s, sku).await.unwrap().values["stock"]["value"].clone();
    let row = add(
        &s,
        &site,
        &orders,
        buyer.clone(),
        json!({"product":sku,"quantity":1,"total":"9.00"}),
    )
    .await
    .unwrap();
    let id: Uuid = serde_json::from_value(row["id"].clone()).unwrap();
    assert_eq!(stock().await, 0);
    let path = |field: &str| Path((site.slug.clone(), orders.key.clone(), id, field.to_owned()));
    payments::TEST_MOCK_ENABLED
        .scope((), async {
            let started = public::payment_start(
                State(s.clone()),
                Extension(site.clone()),
                buyer.clone(),
                path("payment"),
            )
            .await
            .unwrap();
            assert_eq!(data(started).await["status"], "pending");
            let cancelled =
                public::transition_record(State(s.clone()), Extension(site.clone()), buyer.clone(), path("cancel"))
                    .await
                    .expect("the advertised owner cancellation succeeds");
            assert_eq!(cancelled.status().as_u16(), 200);
            assert_eq!(stock().await, 1, "the reservation is released through its receipt");
            let late = public::payment_mock(
                State(s.clone()),
                Extension(site.clone()),
                buyer.clone(),
                path("payment"),
                SiteJson(Callback {
                    outcome: Outcome::Success,
                }),
            )
            .await
            .expect("a settled intent answers a replay with its terminal state");
            assert_eq!(
                data(late).await["status"],
                "failed",
                "a closed intent is never fulfilled later"
            );
        })
        .await;
    let values = find_record(&s, id).await.unwrap().values;
    assert_eq!(values["status"], "cancelled");
    assert_eq!(stock().await, 1, "released exactly once");
    let row =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT (SELECT status FROM form_payment_intents WHERE record_id=$1) AS intent,
                (SELECT count(*) FROM form_counter_applications WHERE subject_id=$1 AND reversed) AS reversed",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<String>("", "intent").unwrap(), "failed");
    assert_eq!(row.try_get::<i64>("", "reversed").unwrap(), 1);
    db.drop_self().await;
}
