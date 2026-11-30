#![cfg(test)]
//! Each case exercises a writer or site response against an isolated migrated database.
use super::*;
use crate::routes::form::recalculate_form_record;
use axum::response::IntoResponse;

pub(super) async fn scenario(label: &str, test: impl AsyncFnOnce(&AppState, Uuid, (Uuid, Uuid))) {
    let db = scratch_or_skip!(label);
    let state = state_for(&db);
    let user = create_user(&state, "staff").await;
    let tenant = create_tenant(&state, "shop", user, "owner").await;
    tokio::time::timeout(std::time::Duration::from_secs(30), Box::pin(test(&state, user, tenant)))
        .await
        .expect("bounded record scenario");
    db.drop_self().await;
}

fn copy(key: &str, expr: &str) -> Value {
    json!({"field_id":format!("fld_{key}"),"key":key,"type":"computed","computed":{"cel":expr,"result":"string"}})
}

fn owner() -> Value {
    json!({"field_id":"fld_owner","key":"customer","type":"owner","owner_can":{"read":true,"update":true}})
}

pub(super) async fn form(s: &AppState, tenant: (Uuid, Uuid), name: &str, schema: Value) -> FormResponse {
    find_form(s, create_form(s, tenant, name, schema).await).await.unwrap()
}

pub(super) async fn first_submission(
    s: &AppState,
    site: &SiteRow,
    form: &FormResponse,
    values: Value,
) -> (HeaderMap, Value) {
    let req = serde_json::from_value(json!({"values":values})).unwrap();
    let response = public::submit_record(
        State(s.clone()),
        Extension(site.clone()),
        Extension(ClientAddress("b2-first".into())),
        HeaderMap::new(),
        Path((site.slug.clone(), form.key.clone())),
        SiteJson(req),
    )
    .await
    .unwrap();
    let mut headers = HeaderMap::new();
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    headers.insert(header::COOKIE, cookie.parse().unwrap());
    (headers, data(response).await)
}

#[tokio::test]
async fn b2_fix1_recalculation_checks_final_unique_tuple() {
    scenario("fix1_recalc", async |s, user, tenant| {
        let f = form(
            s,
            tenant,
            "items",
            json!({"fields":[{"field_id":"fld_title","key":"title","type":"text"},copy("copy","record.title")],
            "unique":[{"fields":["copy"],"on_conflict":"refuse"}]}),
        )
        .await;
        let first = create(s, &f, user, json!({"title":"A"})).await.unwrap();
        let second = create(s, &f, user, json!({"title":"B"})).await.unwrap();
        // Historical inputs have changed since this derived value was last calculated.
        s.db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_records SET values=values || $2 WHERE id=$1",
            [second.id.into(), json!({"title":"A"}).into()],
        ))
        .await
        .unwrap();
        let result = session(user)
            .scope(Box::pin(recalculate_form_record(
                State(s.clone()),
                Extension(claims_for(user)),
                None,
                Path(second.id),
            )))
            .await;
        assert!(matches!(
            result,
            Err(ApiError::Coded {
                code: "unique_conflict",
                status: 409,
                ..
            })
        ));
        let parent = session(user)
            .scope(Box::pin(crate::routes::form::records::prepare_parent(
                s, second.id, user, false,
            )))
            .await
            .unwrap();
        let tx = s.db.begin().await.unwrap();
        crate::locks::lock_relation_forms(&tx, &[f.id]).await.unwrap();
        crate::locks::lock_record_rows(&tx, &[second.id]).await.unwrap();
        let parent_result = session(user)
            .scope(Box::pin(crate::routes::form::records::recalculate_parent(
                s, &tx, parent, user, false, None,
            )))
            .await;
        assert!(matches!(
            parent_result,
            Err(ApiError::Coded {
                code: "unique_conflict",
                status: 409,
                ..
            })
        ));
        tx.rollback().await.unwrap();
        assert_eq!(find_record(s, first.id).await.unwrap().values["copy"], "A");
        assert_eq!(find_record(s, second.id).await.unwrap().values["copy"], "B");
    })
    .await;
}

#[tokio::test]
async fn b2_fix1_computed_uses_normalized_create_update_and_preview() {
    scenario("fix1_normalized", normalized_write_and_preview).await;
}

async fn normalized_write_and_preview(s: &AppState, user: Uuid, tenant: (Uuid, Uuid)) {
    let target = form(
        s,
        tenant,
        "targets",
        json!({"fields":[owner(),{"field_id":"fld_title","key":"title","type":"text"}]}),
    )
    .await;
    let target_row = create(s, &target, user, json!({"title":"Related"})).await.unwrap();
    let mut inherited = owner();
    inherited["inherit"] = json!("target");
    inherited["required"] = json!(true);
    let f = form(s,tenant,"items",json!({"fields":[inherited,{"field_id":"fld_target","key":"target","type":"relation","relation":{"form_key":"targets"}},
        {"field_id":"fld_title","key":"title","type":"text","rules":{"normalize":[{"op":"upper"}]}},
        copy("copy","record.title"),copy("principal","record.customer.id"),copy("linked","record.target.title")]})).await;
    let input = json!({"target":target_row.id,"title":"abc"});
    let req = serde_json::from_value(json!({"values":input})).unwrap();
    let preview = session(user)
        .scope(Box::pin(crate::forms::endpoints::validate_form_record(
            State(s.clone()),
            Extension(claims_for(user)),
            None,
            Path(f.id),
            Json(req),
        )))
        .await
        .unwrap();
    let shown = data(preview.into_response()).await;
    assert_eq!(shown["valid"], true, "{shown}");
    let row = create(s, &f, user, input).await.unwrap();
    assert_eq!(shown["normalized"], row.values);
    assert_eq!(row.values["principal"], user.to_string());
    assert_eq!(row.values["linked"], "Related");
    assert_eq!(row.values["copy"], "ABC");
    edit(s, user, row.id, json!({"title":"def"})).await.unwrap();
    let row = find_record(s, row.id).await.unwrap();
    assert_eq!(row.values["copy"], "DEF");
    assert_eq!(row.values["copy"], row.values["title"]);
}

#[tokio::test]
async fn b2_fix1_merge_returns_read_projection_and_changed_keys() {
    scenario("fix1_merge", merge_response).await;
}

async fn merge_response(s: &AppState, _user: Uuid, tenant: (Uuid, Uuid)) {
    let f = form(s,tenant,"items",json!({"fields":[owner(),{"field_id":"fld_quantity","key":"quantity","type":"integer"},
        {"field_id":"fld_note","key":"note","type":"text"}],"unique":[{"fields":["customer"],"on_conflict":"merge:quantity"}]})).await;
    let site = site(s, &f).await;
    bind(s, &site, &f, &["quantity"], &["quantity", "note"]).await;
    let (cookie, first) = first_submission(s, &site, &f, json!({"quantity":2,"note":"packing"})).await;
    assert!(first["values"].get("note").is_none());
    let merged = add(s, &site, &f, cookie, json!({"quantity":3})).await.unwrap();
    assert_eq!(merged["id"], first["id"]);
    assert_eq!(merged["values"].as_object().unwrap().len(), 1);
    assert_eq!(merged["values"]["quantity"]["value"], 5);
    let id: Uuid = serde_json::from_value(merged["id"].clone()).unwrap();
    assert_eq!(find_record(s, id).await.unwrap().values["note"], "packing");
    let event =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT metadata FROM business_events WHERE aggregate_id=$1 AND event_type='form.record.updated'",
            [id.to_string().into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        event.try_get::<Value>("", "metadata").unwrap()["changed_fields"],
        json!(["quantity"])
    );
}

#[tokio::test]
async fn b2_fix1_site_withholds_computed_copies_of_restricted_inputs() {
    scenario("fix1_mask", scoped_computed_response).await;
}

async fn scoped_computed_response(s: &AppState, user: Uuid, tenant: (Uuid, Uuid)) {
    let f = form(s,tenant,"items",json!({"fields":[owner(),
        {"field_id":"fld_phone","key":"phone","type":"text","mask":{"keep_last":2,"outlets":["site"]}},
        {"field_id":"fld_title","key":"title","type":"text"},copy("masked","record.phone"),copy("chained","record.masked"),
        copy("readable","record.title")]})).await;
    let site = site(s, &f).await;
    bind(
        s,
        &site,
        &f,
        &["phone", "masked", "chained", "title", "readable"],
        &["title", "phone"],
    )
    .await;
    let (cookie, response) = first_submission(s, &site, &f, json!({"phone":"123456","title":"parcel"})).await;
    let id = serde_json::from_value(response["id"].clone()).unwrap();
    assert_eq!(find_record(s, id).await.unwrap().values["chained"], "123456");
    for result in [response, get(s, &site, &f, cookie, id).await.unwrap()] {
        assert!(result["values"].get("masked").is_none() && result["values"].get("chained").is_none());
        assert_ne!(result["values"]["phone"], "123456");
        assert_eq!(result["values"]["readable"], "parcel");
    }
    let people = form(
        s,
        tenant,
        "people",
        json!({"fields":[owner(),{"field_id":"fld_title","key":"title","type":"text"}]}),
    )
    .await;
    bind(s, &site, &people, &["title"], &[]).await;
    let (viewer, own) = visitor(s, &site, &people).await;
    let other = create(s, &people, user, json!({"title":"private title"}))
        .await
        .unwrap();
    let mut inherited = owner();
    inherited["inherit"] = json!("recipient");
    let parcels = form(
        s,
        tenant,
        "parcels",
        json!({"fields":[inherited,
        {"field_id":"fld_recipient","key":"recipient","type":"relation","relation":{"form_key":"people"}},
        {"field_id":"fld_contact","key":"contact","type":"relation","relation":{"form_key":"people"}},
        copy("contact_title","record.contact.title")]}),
    )
    .await;
    bind(s, &site, &parcels, &["contact", "contact_title"], &[]).await;
    let parcel = create(s, &parcels, user, json!({"recipient":own,"contact":other.id}))
        .await
        .unwrap();
    assert_eq!(parcel.values["contact_title"], "private title");
    let shown = get(s, &site, &parcels, viewer.clone(), parcel.id).await.unwrap();
    assert!(shown["values"]["contact"].is_null());
    assert!(shown["values"].get("contact_title").is_none());
    edit(s, user, own, json!({"title":"Shared contact"})).await.unwrap();
    edit(s, user, parcel.id, json!({"contact":own})).await.unwrap();
    let shown = get(s, &site, &parcels, viewer.clone(), parcel.id).await.unwrap();
    assert_eq!(shown["values"]["contact_title"], "Shared contact");
    edit(s, user, own, json!({"title":"New title"})).await.unwrap();
    let changed = get(s, &site, &parcels, viewer, parcel.id).await.unwrap();
    assert_eq!(changed["values"]["contact"]["title"], "New title");
    assert!(changed["values"].get("contact_title").is_none());
}

#[tokio::test]
async fn b2_fix1_schema_conversion_recomputes_existing_rows() {
    use crate::forms::{
        native_update::{NativeFormSchemaUpdate, update_form_schema_in_transaction},
        secrets::schema::SchemaCaller,
    };
    scenario("fix1_conversion", async |s, user, tenant| {
        let title = json!({"field_id":"fld_title","key":"title","type":"text"});
        let f = form(
            s,
            tenant,
            "items",
            json!({"fields":[title,{"field_id":"fld_copy","key":"copy","type":"text"}]}),
        )
        .await;
        let row = create(s, &f, user, json!({"title":"new","copy":"historical"}))
            .await
            .unwrap();
        let tx = s.db.begin().await.unwrap();
        crate::locks::lock_relation_forms(&tx, &[f.id]).await.unwrap();
        update_form_schema_in_transaction(
            &tx,
            NativeFormSchemaUpdate {
                form_id: f.id,
                schema: Some(json!({"version":"sv.form.schema.v2","fields":[title,copy("copy","record.title")]})),
                expected_schema_version: Some(f.schema_version),
                actor_id: Some(user),
                secret_caller: SchemaCaller::for_request(user, false),
                changed_fields: vec!["schema"],
                source: json!({}),
                change_summary: "convert field".into(),
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(find_record(s, row.id).await.unwrap().values["copy"], "new");
    })
    .await;
}

#[tokio::test]
async fn b2_fix1_ownerless_source_only_update_retains_site_origin() {
    scenario("fix1_origin", async |s, _user, tenant| {
        let f = form(s, tenant, "items", json!({"fields":[]})).await;
        let site = site(s, &f).await;
        bind(s, &site, &f, &[], &[]).await;
        let (_, id) = visitor(s, &site, &f).await;
        let origin = find_record(s, id).await.unwrap().source;
        assert!(origin["site_visitor_id"].as_str().is_some());
        s.db.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE form_records SET source=$2 WHERE id=$1",
            [id.into(), json!({"operation":"recalculate"}).into()],
        ))
        .await
        .unwrap();
        let stored = find_record(s, id).await.unwrap().source;
        assert_eq!(stored["kind"], "site");
        assert_eq!(stored["site_id"], site.id.to_string());
        assert_eq!(stored["site_visitor_id"], origin["site_visitor_id"]);
        assert_eq!(stored["operation"], "recalculate");
    })
    .await;
}

#[path = "record_owner_upgrade_tests.rs"]
mod upgrade;
