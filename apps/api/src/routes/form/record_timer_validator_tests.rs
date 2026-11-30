#![cfg(test)]
//! System timer writes skip installed legacy plugin field validators (owner decision 2026-11-30).
use super::super::fix1::{form, scenario};
use super::*;

/// A legacy plugin whose field validator rejects every value it sees.
fn deny_all_wasm() -> Vec<u8> {
    wat::parse_str(
        r#"
        (module
          (memory (export "memory") 1)
          (global $heap (mut i32) (i32.const 4096))
          (data (i32.const 1024) "{\"ok\":false,\"error\":\"no\"}")
          (func (export "sylvode_plugin_abi_version") (result i32) i32.const 1)
          (func (export "sylvode_alloc") (param $len i32) (result i32)
            (local $ptr i32)
            global.get $heap
            local.set $ptr
            global.get $heap
            local.get $len
            i32.add
            global.set $heap
            local.get $ptr)
          (func (export "sylvode_invoke") (param $ptr i32) (param $len i32) (result i64)
            i64.const 1024
            i64.const 32
            i64.shl
            i64.const 25
            i64.or))
        "#,
    )
    .expect("validator module")
}

#[tokio::test]
async fn timer_expiry_skips_installed_validators_and_restores_stock_once() {
    scenario("timer_skip_validators", async |s, u, tenant| {
        let products = form(
            s,
            tenant,
            "products",
            json!({"fields":[{"field_id":"fld_stock","key":"stock","type":"integer","counter":{"min":0}}]}),
        )
        .await;
        let sku = create(s, &products, u, json!({"stock":1})).await.unwrap().id;
        let orders = form(s, tenant, "orders", order_schema()).await;
        let order = create(s, &orders, u, json!({"product":sku,"quantity":1,"total":"9.00"}))
            .await
            .unwrap();
        let stock = async || find_record(s, sku).await.unwrap().values["stock"]["value"].clone();
        assert_eq!(stock().await, 0);
        assert_eq!(
            payments::TEST_MOCK_ENABLED.scope((), start(s, u, order.id)).await["data"]["status"],
            "pending"
        );
        // Installed after the order exists: every later field value is rejected.
        s.db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO plugins (workspace_id,project_id,key,name,version,manifest,wasm_bytes,status)
             VALUES ($1,$2,'deny_all','Deny all','1',$3,$4,'active')",
            [
                tenant.0.into(),
                tenant.1.into(),
                json!({"schema_version":"sylvode.plugin.v1","key":"deny_all","name":"Deny all","version":"1",
                    "capabilities":{"hooks":[{"kind":"field_validator"}]}})
                .into(),
                deny_all_wasm().into(),
            ],
        ))
        .await
        .unwrap();
        let refused = edit(s, u, order.id, json!({"quantity":2}))
            .await
            .expect_err("an ordinary write still runs the validator");
        assert!(
            format!("{refused:?}").contains("legacy_plugin_validation_failed"),
            "{refused:?}"
        );

        let now =
            platform::timestamp::Timestamp::from_unix_timestamp(order.created_at.unix_timestamp() + 901, 0).unwrap();
        let mut cursor = None;
        for count in [1, 0] {
            assert_eq!(
                crate::forms::run_timed_transitions(s, now, &mut cursor).await.unwrap(),
                count
            );
            assert_eq!(stock().await, 1, "restored exactly once");
        }
        let values = find_record(s, order.id).await.unwrap().values;
        assert_eq!(values["status"], "expired");
        assert_eq!(values["payment"]["status"], "expired");
        let marked = s
            .db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT count(*) FILTER (WHERE record_id=$1) AS orders, count(*) FILTER (WHERE record_id=$2) AS products
                 FROM form_events WHERE event_type='form.record.updated'
                   AND source->>'plugin_validators'='skipped_for_system_timer'",
                [order.id.into(), sku.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                marked.try_get::<i64>("", "orders").unwrap(),
                marked.try_get::<i64>("", "products").unwrap()
            ),
            (1, 1),
            "both timer writes record the skipped validators"
        );
    })
    .await;
}
