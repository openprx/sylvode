#![cfg(test)]
use super::*;
use std::time::Duration;

#[tokio::test]
async fn b5_followup_discovery_uses_the_visitors_current_grants() {
    let Some(api) = Api::new("b5_discovery").await else {
        return;
    };
    tokio::time::timeout(Duration::from_secs(30), discovery(&api))
        .await
        .unwrap();
    api.finish().await;
}

async fn discovery(api: &Api) {
    let site = shop(api).await;
    let form = bind(
        api,
        site,
        "private_rows",
        json!([
            {"field_id":"fld_owner","key":"owner","type":"owner","owner_can":{"read":true}},
            {"field_id":"fld_internal","key":"internal","type":"text","help_text":"Private instructions"},
            {"field_id":"fld_name","key":"name","type":"text"}
        ]),
        json!({"visitor":{"read":{"scope":"own","fields":["internal"],"filter":["internal"],"sort":["internal"]}}}),
    )
    .await;
    for (key, projection) in [
        (
            "intake",
            json!({"visitor":{"read":{"scope":"own","fields":["internal"],"filter":["internal"],"sort":["internal"]},"submit":{"fields":["name"]}}}),
        ),
        (
            "catalog",
            json!({"visitor":{"read":{"scope":"public","fields":["name"]}}}),
        ),
    ] {
        let answer = api
            .post(
                &format!("/api/v1/sites/{site}/bindings/{key}"),
                api.alice,
                json!({"form_id":form,"projection":projection}),
            )
            .await;
        assert_eq!(answer.code(), Some(0), "{}", answer.body);
    }
    bind(
        api,
        site,
        "offers",
        json!([{"field_id":"fld_item","key":"item","type":"relation","relation":{"form_key":"private_rows"}}]),
        json!({"visitor":{"read":{"scope":"public","fields":["item"]}}}),
    )
    .await;

    let manifest = request(api, Method::GET, "manifest", "", Value::Null).await;
    let bindings = manifest.data()["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 3);
    assert!(bindings.iter().all(|b| b["key"] != "private_rows"));
    let intake = bindings.iter().find(|b| b["key"] == "intake").unwrap();
    assert_eq!(
        intake["visitor"],
        json!({"scope":null,"read_fields":[],"filter_fields":[],"sort_fields":[],"can_submit":true,"submit_fields":["name"]})
    );
    let catalog = bindings.iter().find(|b| b["key"] == "catalog").unwrap();
    assert_eq!(catalog["visitor"]["read_fields"], json!(["name"]));
    let hidden = request(api, Method::GET, "bindings/private_rows/fields", "", Value::Null).await;
    let missing = request(api, Method::GET, "bindings/absent/fields", "", Value::Null).await;
    assert_eq!((hidden.status, missing.status), (404, 404));
    assert_eq!(hidden.bytes, missing.bytes);
    for key in ["catalog", "intake"] {
        let fields = request(api, Method::GET, &format!("bindings/{key}/fields"), "", Value::Null).await;
        let fields = fields.data()["fields"].as_array().unwrap();
        assert_eq!(fields.iter().map(|f| &f["key"]).collect::<Vec<_>>(), vec!["name"]);
    }
    let offers = request(api, Method::GET, "bindings/offers/fields", "", Value::Null).await;
    assert_eq!(offers.data()["fields"][0]["target_bindings"], json!(["catalog"]));
    let guest = request(
        api,
        Method::POST,
        "bindings/intake/records",
        "",
        json!({"values":{"name":"draft"}}),
    )
    .await
    .cookie();
    let own = request(api, Method::GET, "bindings/private_rows/fields", &guest, Value::Null).await;
    assert_eq!(own.data()["fields"][0]["description"], "Private instructions");
    let manifest = request(api, Method::GET, "manifest", &guest, Value::Null).await;
    assert!(
        manifest.data()["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["key"] == "private_rows" && b["visitor"]["scope"] == "own")
    );
}

#[tokio::test]
async fn b5_followup_sign_in_locks_and_prepares_the_legacy_ancestor() {
    let Some(api) = Api::new("b5_overlap").await else {
        return;
    };
    tokio::time::timeout(Duration::from_secs(30), overlapping_promotion(&api, Uuid::max()))
        .await
        .unwrap();
    api.finish().await;
}

#[tokio::test]
async fn b5_child_first_sign_in_updates_the_grandparent_total() {
    let Some(api) = Api::new("b5_child_first").await else {
        return;
    };
    tokio::time::timeout(Duration::from_secs(30), overlapping_promotion(&api, Uuid::nil()))
        .await
        .unwrap();
    api.finish().await;
}

async fn overlapping_promotion(api: &Api, line: Uuid) {
    let site = shop(api).await;
    let owner = json!({"field_id":"fld_owner","key":"owner","type":"owner","owner_can":{"read":true}});
    let projection = json!({"visitor":{"read":{"scope":"own","fields":["owner"]},"submit":{"fields":[]}}});
    let lines = bind(api, site, "lines", json!([owner,
        {"field_id":"fld_cart","key":"cart","type":"relation","relation":{"form_key":"carts","reverse":{"key":"lines","display":"list"}}},
        {"field_id":"fld_quantity","key":"quantity","type":"integer"},
        {"field_id":"fld_amount","key":"amount","type":"number","formula":{"op":"add","args":["quantity","1"],"scale":0}}
    ]), projection.clone()).await;
    bind(api, site, "carts", json!([owner,
        {"field_id":"fld_units","key":"units","type":"number","formula":{"op":"child_sum","relation_key":"items","field":"quantity"}},
        {"field_id":"fld_total","key":"total","type":"formula","formula":{"op":"rollup_sum","reverse":"lines","field":"amount","scale":0}}
    ]), projection).await;
    let summary = bind(
        api,
        site,
        "summaries",
        json!([
            {"field_id":"fld_count","key":"count","type":"number","formula":{"op":"child_count","relation_key":"carts"},
             "rules":{"normalize":[{"plugin":{"package":"qa/summary","rule":"round"}}]}},
            {"field_id":"fld_units","key":"units","type":"number","formula":{"op":"child_sum","relation_key":"carts","field":"units"}}
        ]),
        json!({"visitor":{"submit":{"fields":[]}}}),
    )
    .await;

    let cart = request(api, Method::POST, "bindings/carts/records", "", json!({"values":{}})).await;
    assert_eq!(cart.status, 201, "{}", cart.json);
    let cookie = cart.cookie();
    let cart_id: Uuid = serde_json::from_value(cart.data()["id"].clone()).unwrap();
    exec(&api.db,
        "WITH assigned AS MATERIALIZED (SELECT set_config('sv.assign_owner',$1::uuid::text,true))
         INSERT INTO form_records(id,workspace_id,project_id,form_id,values)
         SELECT $1,workspace_id,project_id,$2,jsonb_build_object('owner',owner_principal,'quantity',jsonb_build_object('type','integer','value',1))
         FROM form_records,assigned WHERE id=$3",
        vec![line.into(), lines.into(), cart_id.into()]).await;
    let ancestor = Uuid::from_u128(1);
    exec(
        &api.db,
        "INSERT INTO form_records(id,workspace_id,project_id,form_id) VALUES ($1,$2,$3,$4)",
        vec![ancestor.into(), api.ws.into(), api.project.into(), summary.into()],
    )
    .await;
    exec(&api.db, "INSERT INTO form_record_links(workspace_id,project_id,source_record_id,field_id,relation_key,relation_type,target_type,target_id) VALUES
        ($1,$2,$3,'fld_cart','cart','relation','form_record',$4),($1,$2,$5,NULL,'carts','parent_child','form_record',$4),
        ($1,$2,$4::text::uuid,NULL,'items','parent_child','form_record',$3::uuid::text)",
        vec![api.ws.into(),api.project.into(),line.into(),cart_id.to_string().into(),ancestor.into()]).await;
    // In this isolated fixture the untouched ancestor's tuple must already be locked
    // by the promoting transaction when the first owner changes.
    api.db.execute_unprepared("CREATE FUNCTION check_ancestor_lock() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF (SELECT xmax FROM form_records WHERE id='00000000-0000-0000-0000-000000000001') IS DISTINCT FROM pg_current_xact_id()::xid THEN
                RAISE EXCEPTION 'missing ancestor lock before owner change';
            END IF;
            RETURN NEW;
        END $$;
        CREATE TRIGGER check_ancestor_lock BEFORE UPDATE OF values ON form_records FOR EACH ROW
        WHEN (OLD.values->'owner' IS DISTINCT FROM NEW.values->'owner') EXECUTE FUNCTION check_ancestor_lock()").await.unwrap();

    let creds = json!({"email":"owner@example.test","password":"visitor-password"});
    let registration = request(api, Method::POST, "auth/visitor/register", &cookie, creds.clone()).await;
    assert_eq!(registration.status, 202);
    let refused = request(api, Method::POST, "auth/visitor/login", &cookie, creds.clone()).await;
    assert_eq!(refused.status, 422, "{}", refused.json);
    assert!(
        refused.json.to_string().contains("installation_not_active"),
        "{}",
        refused.json
    );
    // The ancestor's prepared rule refused. Retrying with the same guest cookie must
    // still promote both rows after the unavailable rule is removed.
    exec(
        &api.db,
        "UPDATE project_forms SET schema=schema #- '{fields,0,rules}' WHERE id=$1",
        vec![summary.into()],
    )
    .await;
    let login = request(api, Method::POST, "auth/visitor/login", &cookie, creds).await;
    assert_eq!(login.status, 200, "{}", login.json);
    let account = &login.data()["visitor"]["id"];
    let row = api
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT (SELECT count(*) FROM form_records WHERE owner_principal=$1) AS owned,
         (SELECT values->>'total' FROM form_records WHERE id=$2) AS total,
         (SELECT values#>>'{count,decimal}' FROM form_records WHERE id=$3) AS carts,
         (SELECT values#>>'{units,decimal}' FROM form_records WHERE id=$3) AS units",
            [
                json!({"kind":"site_visitor","id":account}).into(),
                cart_id.into(),
                ancestor.into(),
            ],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "owned").unwrap(), 2);
    assert_eq!(row.try_get::<String>("", "total").unwrap(), "2");
    assert_eq!(row.try_get::<String>("", "carts").unwrap(), "1");
    assert_eq!(row.try_get::<String>("", "units").unwrap(), "1");
}
