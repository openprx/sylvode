#![cfg(test)]

use super::*;
use sea_orm::sqlx::postgres::PgListener;
use std::time::Duration;

async fn subscribe(state: &AppState, form: &FormResponse, user: Uuid) -> PgListener {
    let fields: Vec<_> = form.schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|field| field["type"] == "single_select")
        .map(|field| &field["key"])
        .collect();
    let package = Uuid::new_v4();
    let manifest = json!({"contributions":[{"id":"alerts","slot":"workspace.background"}],
        "reads":[{"id":"orders","form_key":form.key,"fields":fields}],
        "events":[{"id":"updates","read":"orders","on":["changed"],"fields":fields}]});
    state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres, "INSERT INTO form_plugin_packages(id,project_id,key,version,manifest,package_sha256,wasm_bytes,html,installed_by)
        VALUES($1,$2,'alerts','1.0.0',$3,repeat('0',64),'','x',$4)",
        vec![package.into(),form.project_id.into(),manifest.into(),user.into()])).await.unwrap();
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO form_plugin_bindings(project_id,key,package_id,generation,grants)
        VALUES($1,'alerts',$2,1,ARRAY['ui.display','events:updates','read:orders','ui.notify'])",
            vec![form.project_id.into(), package.into()],
        ))
        .await
        .unwrap();
    state.db.execute(Statement::from_sql_and_values(DbBackend::Postgres, "INSERT INTO form_plugin_event_rules
        (project_id,key,binding_generation,form_id,subscription,write,field,field_id,field_type,field_options,kind,sound,position)
        SELECT project_id,'alerts',1,id,'updates','changed',f->>'key',f->>'field_id',f->>'type',f->'options','notice','bell',n::smallint
        FROM project_forms CROSS JOIN LATERAL jsonb_array_elements(schema->'fields') WITH ORDINALITY AS t(f,n)
        WHERE id=$1 AND f->>'type'='single_select'",vec![form.id.into()])).await.unwrap();
    let mut listener = PgListener::connect_with(state.db.get_postgres_connection_pool())
        .await
        .unwrap();
    listener.listen("sv_plugin_event").await.unwrap();
    listener
}

// PostgreSQL delivers notifications in commit order, including this separate marker transaction.
async fn notices(state: &AppState, listener: &mut PgListener, record: Uuid) -> Vec<(String, Value, Value)> {
    state
        .db
        .execute_unprepared("SELECT pg_notify('sv_plugin_event','done')")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = Vec::new();
        loop {
            let notice = listener.recv().await.unwrap();
            if notice.payload() == "done" {
                seen.sort_by(|a: &(String, Value, Value), b| a.0.cmp(&b.0));
                return seen;
            }
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            assert_eq!(event["record_id"], json!(record), "{event}");
            assert_eq!(event["write"], "changed");
            seen.push((
                event["field"].as_str().unwrap().to_owned(),
                event["to"].clone(),
                event.get("transition").unwrap().clone(),
            ));
        }
    })
    .await
    .unwrap()
}

fn test_schema() -> Value {
    let mut schema = order_schema();
    schema["fields"][0]["owner_can"]["transitions"] = json!(["refund", "pack", "approve"]);
    let fields = schema["fields"].as_array_mut().unwrap();
    fields.retain(|f| f["type"] != "relation");
    for (field, key) in [("packed", "pack"), ("reviewed", "approve")] {
        fields.push(json!({"key":field,"field_id":format!("fld_{field}"),"type":"single_select",
            "options":["no","yes"],"initial":"no","transitions":[{"key":key,"from":["no"],"to":"yes","actors":["admin","owner","member"]}]}));
    }
    fields.push(json!({"key":"priority","field_id":"fld_priority","type":"single_select","options":["low","high"]}));
    schema
}

#[tokio::test]
async fn b4_payment_timer_and_record_writes_deliver_scoped_transition_keys() {
    let db = scratch_or_skip!("e4_plugin_events");
    let state = state_for(&db);
    let user = create_user(&state, "buyer").await;
    let tenant = create_tenant(&state, "shop", user, "owner").await;
    let form = create_form(&state, tenant, "order", test_schema()).await;
    let form = find_form(&state, form).await.unwrap();
    let order = create(&state, &form, user, json!({"total":"19.95","priority":"low"}))
        .await
        .unwrap();
    let mut listener = subscribe(&state, &form, user).await;
    payments::TEST_MOCK_ENABLED
        .scope(
            (),
            Box::pin(async {
                assert_eq!(start(&state, user, order.id).await["code"], 0);
                // The updated event is written after the source UPDATE has matched the plugin rule.
                state
                    .db
                    .execute_unprepared(
                        "ALTER TABLE form_events ADD CONSTRAINT fail_after_write
            CHECK (event_type <> 'form.record.updated') NOT VALID",
                    )
                    .await
                    .unwrap();
                assert!(settle(&state, user, order.id, Outcome::Success).await.is_err());
                assert_eq!(find_record(&state, order.id).await.unwrap().values["status"], "pending");
                assert!(notices(&state, &mut listener, order.id).await.is_empty());
                state
                    .db
                    .execute_unprepared("ALTER TABLE form_events DROP CONSTRAINT fail_after_write")
                    .await
                    .unwrap();
                for _ in 0..2 {
                    assert_eq!(
                        settle(&state, user, order.id, Outcome::Success).await.unwrap()["status"],
                        "succeeded"
                    );
                }
                assert_eq!(
                    notices(&state, &mut listener, order.id).await,
                    [("status".into(), json!("paid"), json!("paid"))]
                );
            }),
        )
        .await;
    let expired = create(&state, &form, user, json!({"total":"5.00"})).await.unwrap();
    let due =
        platform::timestamp::Timestamp::from_unix_timestamp(expired.created_at.unix_timestamp() + 901, 0).unwrap();
    assert_eq!(
        crate::forms::run_timed_transitions(&state, due, &mut None)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        notices(&state, &mut listener, expired.id).await,
        [("status".into(), json!("expired"), json!("expire"))]
    );
    edit(&state, user, order.id, json!({"priority":"high"})).await.unwrap();
    assert_eq!(
        notices(&state, &mut listener, order.id).await,
        [("priority".into(), json!("high"), Value::Null)]
    );

    // The ordinary edit runs after the source UPDATE, before the same transaction commits.
    state
        .db
        .execute_unprepared(
            "CREATE FUNCTION mark_low_priority() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
        IF coalesce(current_setting('sv.transition_key', true), '') <> ''
           OR coalesce(current_setting('sv.transition_keys_by_field', true), '') <> '' THEN
          RAISE EXCEPTION 'transition context leaked past the source update';
        END IF;
        UPDATE form_records SET values=jsonb_set(values,'{priority}','\"low\"') WHERE id=NEW.record_id;
        RETURN NULL; END $$;
        CREATE TRIGGER mark_low_priority AFTER INSERT ON form_events FOR EACH ROW
        WHEN (NEW.event_type='form.record.updated') EXECUTE FUNCTION mark_low_priority()",
        )
        .await
        .unwrap();
    let refund = crate::routes::form::transition_form_record(
        State(state.clone()),
        Extension(claims_for(user)),
        None,
        Path((order.id, "refund".to_owned())),
    );
    payments::TEST_MOCK_ENABLED
        .scope((), session(user).scope(Box::pin(refund)))
        .await
        .unwrap();
    assert_eq!(
        notices(&state, &mut listener, order.id).await,
        [
            ("priority".into(), json!("low"), Value::Null),
            ("status".into(), json!("refunded"), json!("refund"))
        ]
    );
    // Two implicit transitions share one UPDATE and each field has its own key.
    edit(&state, user, order.id, json!({"packed":"yes","reviewed":"yes"}))
        .await
        .unwrap();
    assert_eq!(
        notices(&state, &mut listener, order.id).await,
        [
            ("packed".into(), json!("yes"), json!("pack")),
            ("reviewed".into(), json!("yes"), json!("approve"))
        ]
    );
    drop(listener);
    db.drop_self().await;
}

#[tokio::test]
async fn b3_shop_site_notices_identify_the_named_transition() {
    let db = scratch_or_skip!("e4_shop_site");
    let state = state_for(&db);
    let user = create_user(&state, "operator").await;
    let tenant = create_tenant(&state, "shop", user, "owner").await;
    let order: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../packages/builtin/commerce/contents/forms/order.json"
    )))
    .unwrap();
    // Keep B7's owner, payment and state machine. Supply the total directly in this fixture.
    let mut schema = order["schema"].clone();
    let fields = schema["fields"].as_array_mut().unwrap();
    fields.retain(|field| {
        matches!(
            field["key"].as_str(),
            Some("owner" | "tracking_no" | "status" | "payment")
        )
    });
    fields.push(json!({"key":"total","field_id":"fld_total","type":"amount","amount":{"currency":"USD","scale":2}}));
    let id = create_form(&state, tenant, "order", schema).await;
    let form = find_form(&state, id).await.unwrap();
    let site = site(&state, &form).await;
    bind(
        &state,
        &site,
        &form,
        &["total", "status", "payment"],
        &["total", "status"],
    )
    .await;
    let (buyer, _) = visitor(&state, &site, &form).await;
    let mut listener = subscribe(&state, &form, user).await;
    let new_order = || add(&state, &site, &form, buyer.clone(), json!({"total":"10.00"}));
    let paid = serde_json::from_value(new_order().await.unwrap()["id"].clone()).unwrap();
    let payment_path = || Path((site.slug.clone(), form.key.clone(), paid, "payment".into()));
    payments::TEST_MOCK_ENABLED
        .scope(
            (),
            Box::pin(async {
                public::payment_start(
                    State(state.clone()),
                    Extension(site.clone()),
                    buyer.clone(),
                    payment_path(),
                )
                .await
                .unwrap();
                public::payment_mock(
                    State(state.clone()),
                    Extension(site.clone()),
                    buyer.clone(),
                    payment_path(),
                    SiteJson(Callback {
                        outcome: Outcome::Success,
                    }),
                )
                .await
                .unwrap();
            }),
        )
        .await;
    assert_eq!(
        notices(&state, &mut listener, paid).await,
        [("status".into(), json!("paid"), json!("pay"))]
    );
    let cancelled = serde_json::from_value(new_order().await.unwrap()["id"].clone()).unwrap();
    public::transition_record(
        State(state.clone()),
        Extension(site.clone()),
        buyer,
        Path((site.slug, form.key, cancelled, "cancel".into())),
    )
    .await
    .unwrap();
    assert_eq!(
        notices(&state, &mut listener, cancelled).await,
        [("status".into(), json!("cancelled"), json!("cancel"))]
    );
    drop(listener);
    db.drop_self().await;
}
