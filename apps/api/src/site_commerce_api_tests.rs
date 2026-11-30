#![cfg(test)]
use super::*;
use crate::item_api_tests::exec;
use axum::http::HeaderMap;
use sea_orm::{ConnectionTrait, DbBackend, Statement};

const ORIGIN: &str = "https://shop.example";
struct Reply {
    status: u16,
    headers: HeaderMap,
    json: Value,
    bytes: Vec<u8>,
}
impl Reply {
    fn data(&self) -> &Value {
        &self.json["data"]
    }
    fn cookie(&self) -> String {
        self.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }
}
async fn request(api: &Api, method: Method, path: &str, cookie: &str, body: Value) -> Reply {
    let req = Request::builder()
        .method(method)
        .uri(format!("/api/site/v1/b5-shop/{path}"))
        .header(header::ORIGIN, ORIGIN)
        .header("x-sv-site", "1")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = api.router.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap().to_vec();
    Reply {
        status: parts.status.as_u16(),
        headers: parts.headers,
        json: serde_json::from_slice(&bytes).unwrap_or_default(),
        bytes,
    }
}
async fn shop(api: &Api) -> Uuid {
    let id = api.new_site("b5-shop").await;
    exec(
        &api.db,
        "UPDATE sites SET status='published', settings=$2 WHERE id=$1",
        vec![id.into(), json!({"allowed_origin":ORIGIN}).into()],
    )
    .await;
    id
}
async fn bind(api: &Api, site: Uuid, key: &str, fields: Value, projection: Value) -> Uuid {
    let form = Uuid::new_v4();
    exec(
        &api.db,
        "INSERT INTO project_forms(id,workspace_id,project_id,key,name,title_template,schema)
         VALUES ($1,$2,$3,$4,$4,'{name}',$5)",
        vec![
            form.into(),
            api.ws.into(),
            api.project.into(),
            key.into(),
            json!({"fields":fields}).into(),
        ],
    )
    .await;
    let answer = api
        .post(
            &format!("/api/v1/sites/{site}/bindings/{key}"),
            api.alice,
            json!({"form_id":form,"projection":projection}),
        )
        .await;
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    form
}

#[tokio::test]
async fn b4_fix2_legacy_single_image_and_measured_gallery_read_and_download() {
    let Some(api) = Api::new("b4_legacy_image").await else {
        return;
    };
    let site = shop(&api).await;
    let fields = json!([
        {"field_id":"fld_cover", "key":"cover", "type":"image"},
        {"field_id":"fld_gallery", "key":"gallery", "type":"image", "multiple":true}
    ]);
    let form = bind(
        &api,
        site,
        "pictures",
        fields,
        json!({"visitor":{"read":{"scope":"public","fields":["cover","gallery"]}}}),
    )
    .await;
    let storage = api::services::object_storage::ObjectStorage::from_runtime_config().unwrap();
    let legacy_id = Uuid::new_v4();
    let legacy = format!("{legacy_id}.gif");
    let measured = Uuid::new_v4();
    let gallery_key = format!("{measured}.gif");
    let bytes = b"GIF89a1234";
    for (key, size) in [(&legacy, None), (&gallery_key, Some(4_i64))] {
        storage.put(key, bytes).await.unwrap();
        exec(&api.db, "INSERT INTO upload_objects(object_key,workspace_id,project_id,uploader_kind,content_type,original_name,image_width,image_height)
              VALUES ($1,$2,$3,'unknown','image/gif','photo.gif',$4,$4)",
              vec![key.clone().into(),api.ws.into(),api.project.into(),size.into()]).await;
    }
    let id = Uuid::new_v4();
    let values = json!({
        "cover":{"url":format!("/api/v1/uploads/{legacy}")},
        "gallery":[{"file_id":measured,"name":"client.gif","width":99,"height":99}]
    });
    exec(
        &api.db,
        "INSERT INTO form_records(id,workspace_id,project_id,form_id,values) VALUES ($1,$2,$3,$4,$5)",
        vec![id.into(), api.ws.into(), api.project.into(), form.into(), values.into()],
    )
    .await;
    let detail = format!("bindings/pictures/records/{id}");
    let row = request(&api, Method::GET, &detail, "", Value::Null).await;
    assert_eq!(row.status, 200, "{}", row.json);
    let values = &row.data()["values"];
    let cover = &values["cover"][0];
    let file = cover["file_id"].as_str().expect("legacy image has a scoped file ID");
    assert_eq!(cover["name"], "photo.gif");
    assert!(cover["width"].is_null() && cover["height"].is_null());
    assert_eq!(
        values["gallery"],
        json!([{"file_id":measured,"name":"photo.gif","width":4,"height":4}])
    );
    let list = request(&api, Method::GET, "bindings/pictures/records", "", Value::Null).await;
    assert_eq!(&list.data()["items"][0]["values"], values);
    for (field, file) in [("cover", file.to_owned()), ("gallery", measured.to_string())] {
        let response = request(
            &api,
            Method::GET,
            &format!("{detail}/files/{field}/{file}"),
            "",
            Value::Null,
        )
        .await;
        assert_eq!(response.status, 200, "{}", response.json);
        assert_eq!(response.bytes, bytes);
    }
    let wrong = request(
        &api,
        Method::GET,
        &format!("{detail}/files/gallery/{file}"),
        "",
        Value::Null,
    )
    .await;
    assert_eq!(wrong.status, 404);
    // A single-image field may also contain an old upload ID without an attachment row.
    exec(
        &api.db,
        "UPDATE form_records SET values=jsonb_set(values,ARRAY['cover'],$2) WHERE id=$1",
        vec![
            id.into(),
            json!([{"file_id":legacy_id,"name":"client.gif","width":99,"height":99}]).into(),
        ],
    )
    .await;
    let row = request(&api, Method::GET, &detail, "", Value::Null).await;
    assert_eq!(
        row.data()["values"]["cover"],
        json!([{"file_id":legacy_id,"name":"photo.gif","width":null,"height":null}])
    );
    let download = request(
        &api,
        Method::GET,
        &format!("{detail}/files/cover/{legacy_id}"),
        "",
        Value::Null,
    )
    .await;
    assert_eq!(download.bytes, bytes);
    storage.delete(&legacy).await.unwrap();
    storage.delete(&gallery_key).await.unwrap();
    api.finish().await;
}

#[tokio::test]
async fn b5_public_projection_and_scoped_images() {
    let Some(api) = Api::new("b5_public").await else { return };
    let site = shop(&api).await;
    let fields = json!([
        {"field_id":"fld_name", "key":"name", "type":"text"},
        {"field_id":"fld_active", "key":"active", "type":"boolean"},
        {"field_id":"fld_secret_note", "key":"secret_note", "type":"text"},
        {"field_id":"fld_photo", "key":"photo", "type":"image"}
    ]);
    let projection = json!({"visitor":{"read":{
        "scope":"public", "where":"record.active == true", "fields":["name","photo"]
    }}});
    let form = bind(&api, site, "catalog", fields, projection).await;
    let id = Uuid::new_v4();
    let hidden = Uuid::new_v4();
    for (row, active) in [(id, true), (hidden, false)] {
        exec(
            &api.db,
            "INSERT INTO form_records(id,workspace_id,project_id,form_id,values) VALUES ($1,$2,$3,$4,$5)",
            vec![
                row.into(),
                api.ws.into(),
                api.project.into(),
                form.into(),
                json!({"active":active,"name":"item","secret_note":"private"}).into(),
            ],
        )
        .await;
    }
    let list = request(&api, Method::GET, "bindings/catalog/records", "", Value::Null).await;
    assert_eq!(list.status, 200, "{}", list.json);
    assert_eq!(list.data()["total"], 1);
    assert_eq!(list.data()["items"][0]["values"], json!({"name":"item","photo":[]}));
    let fields = json!([
        {"field_id":"fld_price", "key":"price", "type":"number"},
        {"field_id":"fld_product", "key":"product", "type":"relation",
         "relation":{"form_key":"catalog","cardinality":"one"}}
    ]);
    let projection = json!({"visitor":{
        "read":{"scope":"public","fields":["product","price"],"filter":["product","price"]},
        "submit":{"fields":["product","price"]}
    }});
    let offer_form = bind(&api, site, "offers", fields, projection).await;
    let extra = api.post(&format!("/api/v1/sites/{site}/bindings/archive"), api.alice,
        json!({"form_id":form,"projection":{"visitor":{"read":{"scope":"public","where":"record.active == false","fields":["name"]}}}})).await;
    assert_eq!(extra.code(), Some(0), "{}", extra.body);
    let defs = request(&api, Method::GET, "bindings/offers/fields", "", Value::Null).await;
    let rel = defs.data()["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "product")
        .unwrap();
    assert_eq!(rel["target_bindings"], json!(["archive", "catalog"]));
    let removed = api
        .call(
            Method::DELETE,
            &format!("/api/v1/sites/{site}/bindings/archive"),
            api.alice,
            None,
        )
        .await;
    assert_eq!(removed.code(), Some(0), "{}", removed.body);
    let offers = "bindings/offers/records";
    let saved = request(
        &api,
        Method::POST,
        offers,
        "",
        json!({"values":{"price":"10.05","product":id}}),
    )
    .await;
    assert_eq!(saved.status, 201, "{}", saved.json);
    let facet = format!("{offers}?filter[product]={id}&min[price]=10&max[price]=10.06");
    let filtered = request(&api, Method::GET, &facet, "", Value::Null).await;
    assert_eq!(filtered.data()["total"], 1, "{}", filtered.json);
    assert_eq!(filtered.data()["items"][0]["values"]["product"]["id"], id.to_string());
    let outside = request(&api, Method::GET, &format!("{offers}?max[price]=9.99"), "", Value::Null).await;
    assert_eq!(outside.data()["total"], 0, "{}", outside.json);
    let unreadable = request(
        &api,
        Method::GET,
        &format!("{offers}?filter[product]={hidden}"),
        "",
        Value::Null,
    )
    .await;
    assert_eq!(unreadable.status, 422, "{}", unreadable.json);
    assert_eq!(unreadable.json["error_code"], "relation_not_readable");
    let invalid_projection = json!({"visitor":{"read":{"scope":"public","fields":["price"],"where":"now > 0"}}});
    let invalid = api
        .put(
            &format!("/api/v1/sites/{site}/bindings/offers"),
            api.alice,
            json!({"form_id":offer_form,"projection":invalid_projection}),
        )
        .await;
    assert_eq!(invalid.code(), Some(400));
    let storage = api::services::object_storage::ObjectStorage::from_runtime_config().unwrap();
    let object = format!("{}.gif", Uuid::new_v4());
    let image = b"GIF89a1234";
    storage.put(&object, image).await.unwrap();
    exec(
        &api.db,
        "INSERT INTO upload_objects(object_key,workspace_id,project_id,uploader_kind,content_type,size_bytes)
         VALUES ($1,$2,$3,'unknown','image/gif',10)",
        vec![object.clone().into(), api.ws.into(), api.project.into()],
    )
    .await;
    let file = Uuid::new_v4();
    exec(
        &api.db,
        "INSERT INTO form_attachments(id,workspace_id,project_id,form_id,record_id,field_id,field_key,file_name,storage_key,url)
         VALUES ($1,$2,$3,$4,$5,'fld_photo','photo','photo.gif',$6,$7)",
        vec![file.into(), api.ws.into(), api.project.into(), form.into(), id.into(), object.clone().into(),
             format!("/api/v1/uploads/{object}").into()],
    ).await;
    let catalog = request(&api, Method::GET, "bindings/catalog/records", "", Value::Null).await;
    assert_eq!(
        catalog.data()["items"][0]["values"]["photo"][0]["file_id"],
        file.to_string(),
        "{}",
        catalog.json
    );
    let path = |row, file| format!("bindings/catalog/records/{row}/files/photo/{file}");
    let served = request(&api, Method::GET, &path(id, file), "", Value::Null).await;

    assert_eq!(served.status, 200, "{}", served.json);
    assert_eq!(served.bytes, image);
    assert_eq!(served.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(served.headers[header::CONTENT_DISPOSITION], "inline");
    let unknown = request(&api, Method::GET, &path(id, Uuid::new_v4()), "", Value::Null).await;
    let unseen = request(&api, Method::GET, &path(hidden, file), "", Value::Null).await;
    exec(
        &api.db,
        "UPDATE upload_objects SET project_id=NULL WHERE object_key=$1",
        vec![object.clone().into()],
    )
    .await;
    let foreign = request(&api, Method::GET, &path(id, file), "", Value::Null).await;
    storage.delete(&object).await.unwrap();
    assert_eq!((foreign.status, unknown.status, unseen.status), (404, 404, 404));
    assert_eq!(foreign.bytes, unknown.bytes);
    assert_eq!(foreign.bytes, unseen.bytes);
    api.finish().await;
}

#[tokio::test]
async fn b5_signup_moves_cart_and_preserves_legacy_own_scope() {
    let Some(api) = Api::new("b5_cart").await else { return };
    let site = shop(&api).await;
    bind(
        &api,
        site,
        "orders",
        json!([{"field_id":"fld_owner","key":"owner","type":"owner","owner_can":{"read":true}}]),
        json!({"visitor":{"read":{"scope":"own","fields":["owner"]}}}),
    )
    .await;
    let fields = json!([
        {"field_id":"fld_owner","key":"owner","type":"owner","owner_can":{"read":true,"update":true,"delete":true,"transitions":["confirm"]}},
        {"field_id":"fld_state","key":"state","type":"single_select","options":["draft","confirmed"],"initial":"draft",
         "transitions":[{"key":"confirm","from":["draft"],"to":"confirmed","actors":["owner"]}]},
        {"field_id":"fld_name","key":"name","type":"text"},
        {"field_id":"fld_order","key":"order","type":"relation","relation":{
            "form_key":"orders","reverse":{"key":"lines","display":"list"},
            "claim":{"scope":"own","form_key":"lines","match":"record.order == null","min":1,"max":100}
        }}
    ]);
    let projection = json!({"visitor":{"read":{"scope":"own","fields":["owner","name","state"]},"submit":{"fields":["name","state"]}}});
    bind(&api, site, "lines", fields, projection).await;
    let rows = "bindings/lines/records";
    let cart = request(&api, Method::POST, rows, "", json!({"values":{"name":"cart"}})).await;
    assert_eq!(cart.status, 201, "{}", cart.json);
    let old = cart.cookie();
    let detail = format!("{rows}/{}", cart.data()["id"].as_str().unwrap());
    let anonymous = request(&api, Method::GET, rows, "", Value::Null).await;
    assert_eq!(anonymous.data()["total"], 0, "{}", anonymous.json);
    let before = request(&api, Method::GET, rows, &old, Value::Null).await;
    assert_eq!(before.data()["total"], 1, "{}", before.json);
    let creds = json!({"email":"reader@example.test","password":"visitor-password"});
    let signup = request(&api, Method::POST, "auth/visitor/register", &old, creds.clone()).await;
    assert_eq!(signup.status, 202, "{}", signup.json);
    assert!(!signup.headers.contains_key(header::SET_COOKIE));
    assert_eq!(request(&api, Method::GET, &detail, &old, Value::Null).await.status, 200);
    let first_login = request(&api, Method::POST, "auth/visitor/login", &old, creds.clone()).await;
    assert_eq!(first_login.status, 200, "{}", first_login.json);
    let new = first_login.cookie();
    let own = request(&api, Method::GET, &detail, &new, Value::Null).await;
    assert_eq!(
        own.data()["values"]["owner"]["id"],
        first_login.data()["visitor"]["id"],
        "{}",
        own.json
    );
    assert_ne!(cart.data()["values"]["owner"], own.data()["values"]["owner"]);
    let other = request(&api, Method::POST, rows, "", json!({"values":{"name":"other"}}))
        .await
        .cookie();
    for cookie in ["", &old, &other] {
        assert_eq!(
            request(&api, Method::GET, &detail, cookie, Value::Null).await.status,
            404
        );
    }
    let update = json!({"values":{"name":"edited"},"expected_updated_at":own.data()["updated_at"]});
    assert_eq!(
        request(&api, Method::PATCH, &detail, &other, update.clone())
            .await
            .status,
        404
    );
    assert_eq!(request(&api, Method::PATCH, &detail, &new, update).await.status, 200);
    assert_eq!(own.data()["capabilities"]["transitions"], json!(["confirm"]));
    let changed = request(
        &api,
        Method::POST,
        &format!("{detail}/transitions/confirm"),
        &new,
        Value::Null,
    )
    .await;
    assert_eq!(changed.status, 200, "{}", changed.json);
    assert_eq!(changed.data()["id"], own.data()["id"]);
    assert_eq!(changed.data()["values"]["state"], "confirmed");
    assert!(changed.data()["updated_at"].is_string());
    let refreshed = request(&api, Method::GET, &detail, &new, Value::Null).await;
    assert_eq!(refreshed.data()["capabilities"]["transitions"], json!([]));
    let guest_list = request(&api, Method::GET, rows, &other, Value::Null).await;
    let login = request(&api, Method::POST, "auth/visitor/login", &other, creds).await;
    assert_eq!(login.status, 200, "{}", login.json);
    assert_eq!(
        request(&api, Method::GET, &detail, &login.cookie(), Value::Null)
            .await
            .status,
        200
    );
    // Two valid sessions, logout revokes only the presented cookie.
    request(&api, Method::POST, "auth/logout", &new, json!({})).await;
    assert_eq!(request(&api, Method::GET, &detail, &new, Value::Null).await.status, 404);
    assert_eq!(
        request(&api, Method::DELETE, &detail, &login.cookie(), Value::Null)
            .await
            .status,
        200
    );
    let browser = format!("{}; {other}", login.cookie());
    let current = request(&api, Method::GET, rows, &browser, Value::Null).await;
    assert_eq!(current.data()["total"], 0, "{}", current.json);
    request(&api, Method::POST, "auth/logout", &browser, json!({})).await;
    let restored = request(&api, Method::GET, rows, &other, Value::Null).await;
    assert_eq!(restored.data()["items"], guest_list.data()["items"]);
    for _ in 0..4 {
        assert_eq!(
            request(
                &api,
                Method::POST,
                "auth/visitor/register",
                "",
                json!({"email":"","password":""})
            )
            .await
            .status,
            400
        );
    }
    let refused = request(
        &api,
        Method::POST,
        "auth/visitor/register",
        "",
        json!({"email":"","password":""}),
    )
    .await;
    assert_eq!(refused.status, 429);
    assert!(refused.headers.contains_key(header::RETRY_AFTER));
    api.finish().await;
}

#[tokio::test]
async fn b5_fix1_registration_acknowledges_new_and_existing_without_sessions() {
    let Some(api) = Api::new("b5_register_ack").await else {
        return;
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), registration_acknowledgement(&api))
        .await
        .expect("bounded B5 regression");
    api.finish().await;
}

async fn registration_acknowledgement(api: &Api) {
    let site = shop(api).await;
    let endpoint = "auth/visitor/register";
    let credentials = |password| json!({"email":"visitor@example.test", "password":password});
    let new = request(api, Method::POST, endpoint, "", credentials("first-password")).await;
    let existing = request(api, Method::POST, endpoint, "", credentials("other-password")).await;
    assert_eq!((new.status, existing.status), (202, 202));
    assert_eq!(new.bytes, existing.bytes);
    for reply in [new, existing] {
        assert!(!reply.headers.contains_key(header::SET_COOKIE));
    }
    let row = api
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT count(*) AS sessions FROM site_visitors WHERE site_id=$1",
            [site.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "sessions").unwrap(), 0);
    let login = request(
        api,
        Method::POST,
        "auth/visitor/login",
        "",
        credentials("first-password"),
    )
    .await;
    assert_eq!(login.status, 200);
}

#[tokio::test]
async fn b5_fix1_committed_restriction_applies_to_list_detail_and_gallery() {
    let Some(api) = Api::new("b5_read_grant").await else {
        return;
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), restricted_projection(&api))
        .await
        .expect("bounded B5 regression");
    api.finish().await;
}

async fn restricted_projection(api: &Api) {
    let site = shop(api).await;
    let projection = |fields: Value| json!({"visitor":{"read":{"scope":"public", "fields":fields}}});
    let form = bind(
        api,
        site,
        "catalog",
        json!([
            {"field_id":"fld_name","key":"name","type":"text"},
            {"field_id":"fld_note","key":"note","type":"text"},
            {"field_id":"fld_photo","key":"photo","type":"image"}
        ]),
        projection(json!(["name", "note", "photo"])),
    )
    .await;
    let id = Uuid::new_v4();
    exec(
        &api.db,
        "INSERT INTO form_records(id,workspace_id,project_id,form_id,values) VALUES ($1,$2,$3,$4,$5)",
        vec![
            id.into(),
            api.ws.into(),
            api.project.into(),
            form.into(),
            json!({"name":"Item","note":"initial"}).into(),
        ],
    )
    .await;
    let list = "bindings/catalog/records";
    let detail = format!("{list}/{id}");
    for (path, pointer) in [(list, "/items/0/values"), (detail.as_str(), "/values")] {
        let reply = request(api, Method::GET, path, "", Value::Null).await;
        assert_eq!(
            reply.data().pointer(pointer),
            Some(&json!({"name":"Item","note":"initial","photo":[]}))
        );
    }
    let restricted = api
        .put(
            &format!("/api/v1/sites/{site}/bindings/catalog"),
            api.alice,
            json!({"form_id":form,"projection":projection(json!(["name"]))}),
        )
        .await;
    assert_eq!(restricted.code(), Some(0), "{}", restricted.body);
    exec(
        &api.db,
        "UPDATE form_records SET values=$2 WHERE id=$1",
        vec![id.into(), json!({"name":"Updated","note":"private"}).into()],
    )
    .await;
    for (path, pointer) in [(list, "/items/0/values"), (detail.as_str(), "/values")] {
        let reply = request(api, Method::GET, path, "", Value::Null).await;
        assert_eq!(reply.data().pointer(pointer), Some(&json!({"name":"Updated"})));
    }
}

#[path = "site_commerce_followup_tests.rs"]
mod followups;
