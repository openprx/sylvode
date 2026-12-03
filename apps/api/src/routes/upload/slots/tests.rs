//! Exercise the public handlers with their real credentials, storage and migrated PG database.
#![cfg(test)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
use crate::{
    middleware::bot_auth::bot_or_user_auth_middleware,
    routes::{comment, context::tenant_fixture::*, upload},
    services::object_storage::ObjectStorage,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode},
    middleware::from_fn_with_state,
    routing::{get, post, put},
};
use platform::{app::AppState, auth::JwtManager};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

fn router(state: &AppState) -> Router {
    let auth = || from_fn_with_state(state.clone(), bot_or_user_auth_middleware);
    Router::new()
        .route(
            "/api/v1/projects/{project_id}/upload-slots",
            post(super::create).route_layer(auth()),
        )
        .route(
            "/api/v1/projects/{project_id}/uploads/{file_name}",
            get(upload::get_project_upload).route_layer(auth()),
        )
        .route("/api/v1/upload-slots/{file_id}", put(super::put))
        .route("/api/v1/upload", post(upload::upload_file).route_layer(auth()))
        .route(
            "/api/v1/issues/{issue_id}/comments",
            post(comment::create_comment).route_layer(auth()),
        )
        .route(
            "/api/v1/uploads/{file_name}",
            get(upload::get_uploaded_file)
                .route_layer(from_fn_with_state(state.clone(), upload::uploads_access_middleware)),
        )
        .route(
            "/api/v1/uploads/thumbnails/{file_name}",
            get(upload::get_uploaded_thumbnail)
                .route_layer(from_fn_with_state(state.clone(), upload::uploads_access_middleware)),
        )
        .with_state(state.clone())
}

#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
}
impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).expect("response JSON")
    }
    fn refused(&self, status: u16, code: &str) {
        assert_eq!(self.status.as_u16(), status, "{}", self.json());
        assert_eq!(self.json()["error_code"], code);
    }
}
async fn send(app: &Router, request: Request<Body>) -> Answer {
    tokio::time::timeout(Duration::from_secs(5), async {
        let response = app.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        Answer {
            status: parts.status,
            headers: parts.headers,
            bytes: to_bytes(body, 4 * 1024 * 1024).await.unwrap(),
        }
    })
    .await
    .expect("request exceeded five seconds")
}
fn jwt(state: &AppState, user: Uuid) -> String {
    JwtManager::new(state.cfg.jwt_secret.expose(), 900, 3600)
        .issue_access_token(&user.to_string(), "upload@test")
        .unwrap()
}
async fn post_json(app: &Router, path: &str, token: &str, data: Value) -> Answer {
    send(
        app,
        Request::post(path)
            .header("Host", "example.test")
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(Body::from(data.to_string()))
            .unwrap(),
    )
    .await
}
async fn issue(app: &Router, project: Uuid, token: &str, name: &str, size: usize) -> Answer {
    post_json(
        app,
        &format!("/api/v1/projects/{project}/upload-slots"),
        token,
        json!({"filename":name,"size_bytes":size}),
    )
    .await
}
async fn new_slot(app: &Router, project: Uuid, token: &str, name: &str, size: usize) -> Value {
    let answer = issue(app, project, token, name, size).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.json());
    answer.json()["data"].clone()
}
async fn transfer(app: &Router, slot: &Value, length: Option<usize>, data: impl Into<Body>) -> Answer {
    let mut req = Request::put(slot["upload_url"].as_str().unwrap())
        .header("X-Upload-Token", slot["upload_token"].as_str().unwrap())
        .header("Content-Type", slot["content_type"].as_str().unwrap());
    if let Some(len) = length {
        req = req.header("Content-Length", len);
    }
    send(app, req.body(data.into()).unwrap()).await
}
async fn read(app: &Router, path: &str, token: &str) -> Answer {
    send(
        app,
        Request::get(path)
            .header("Authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

pub async fn publish_gallery_fixture(state: &AppState, project: Uuid, user: Uuid) -> Uuid {
    let app = router(state);
    let mut image = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(64, 48)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let bytes = image.into_inner();
    let slot = new_slot(&app, project, &jwt(state, user), "product.png", bytes.len()).await;
    let response = transfer(&app, &slot, Some(bytes.len()), bytes).await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.json());
    let id = serde_json::from_value(slot["file_id"].clone()).unwrap();
    let storage = ObjectStorage::from_runtime_config().unwrap();
    for field in ["url", "thumbnail_url"] {
        let uploaded = response.json();
        let key = uploaded[field]
            .as_str()
            .unwrap()
            .strip_prefix("/api/v1/uploads/")
            .unwrap();
        storage.delete(key).await.unwrap();
    }
    id
}

fn sample_gif() -> Vec<u8> {
    let mut gif = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(1, 1)
        .write_to(&mut gif, image::ImageFormat::Gif)
        .unwrap();
    gif.into_inner()
}

#[tokio::test]
async fn slot_upload_and_attachment_boundaries() {
    let scratch = crate::scratch_or_skip!("upload_slot_attachments");
    let state = state_for(scratch.db.clone());
    let app = router(&state);
    let a = seed_tenant(&state.db, "slotA").await;
    let b = seed_tenant(&state.db, "slotB").await;
    let token = jwt(&state, a.member_id);
    let other = jwt(&state, b.member_id);
    let item = seed_work_item(&state.db, &a, "upload").await;
    let item_b = seed_work_item(&state.db, &b, "other").await;
    let mut content = br#"{"version":2}"#.to_vec();
    content.push(b'\n');
    content.resize(2 * 1024 * 1024, b' ');
    let slot = new_slot(&app, a.project_id, &token, "../../example.cast", content.len()).await;
    assert_eq!(slot["max_bytes"], super::max_upload_bytes());
    assert!(slot["curl"].as_str().unwrap().contains("--data-binary @<LOCAL_PATH>"));
    let id = slot["file_id"].as_str().unwrap();
    let path = format!("/api/v1/uploads/{id}.cast");
    let answer = transfer(&app, &slot, Some(content.len()), content.clone()).await;
    assert_eq!(answer.status, 201, "{}", answer.json());
    assert_eq!(answer.json()["url"], path);
    assert_eq!(answer.json()["filename"], "example.cast");
    transfer(&app, &slot, Some(content.len()), Body::empty())
        .await
        .refused(404, "upload_slot_unavailable");

    // The same slot may be claimed by only one of two simultaneous requests.
    let gif = sample_gif();
    let gif_slot = new_slot(&app, a.project_id, &token, "preview_[1].gif", gif.len()).await;
    let (left, right) = tokio::join!(
        transfer(&app, &gif_slot, Some(gif.len()), gif.clone()),
        transfer(&app, &gif_slot, Some(gif.len()), gif.clone())
    );
    let (done, used) = if left.status == 201 {
        (left, right)
    } else {
        (right, left)
    };
    assert_eq!(done.status, 201, "{}", done.json());
    used.refused(404, "upload_slot_unavailable");
    let uploaded = done.json();
    assert_eq!(
        (uploaded["width"].as_u64(), uploaded["height"].as_u64()),
        (Some(1), Some(1))
    );
    let thumb = uploaded["thumbnail_url"].as_str().unwrap();
    let inline = read(&app, uploaded["url"].as_str().unwrap(), &token).await;
    assert_eq!(inline.headers["content-type"], "image/gif");
    assert_eq!(inline.headers["content-disposition"], "inline");
    assert_eq!(
        read(&app, thumb, &token).await.headers["x-content-type-options"],
        "nosniff"
    );
    assert_eq!(read(&app, thumb, &other).await.status, 404);
    let attachments = json!({"content":"","attachments":[id,gif_slot["file_id"]]});
    let comment = post_json(
        &app,
        &format!("/api/v1/issues/{item}/comments"),
        &token,
        attachments.clone(),
    )
    .await
    .json();
    assert_eq!(comment["code"], 0, "{comment}");
    assert!(
        comment["data"]["body"]
            .as_str()
            .unwrap()
            .contains(&format!("]({path})"))
    );
    assert!(
        comment["data"]["body"]
            .as_str()
            .unwrap()
            .contains("![preview_(1).gif](")
    );
    let download = read(&app, &path, &token).await;
    assert_eq!(download.status, 200);
    assert_eq!(download.bytes.as_ref(), content);
    assert_eq!(download.headers["x-content-type-options"], "nosniff");
    assert_eq!(
        download.headers["content-disposition"],
        "attachment; filename*=UTF-8''example.cast"
    );
    assert_eq!(
        download.headers["content-security-policy"],
        "sandbox; default-src 'none'"
    );
    assert_eq!(read(&app, &path, &other).await.status, 404);
    let foreign_workspace = post_json(
        &app,
        &format!("/api/v1/issues/{item_b}/comments"),
        &other,
        attachments.clone(),
    )
    .await;
    foreign_workspace.refused(422, "attachment_unavailable");
    let second = Tenant {
        project_id: Uuid::new_v4(),
        workspace_id: a.workspace_id,
        member_id: a.member_id,
    };
    exec(
        &state.db,
        "INSERT INTO projects(id,workspace_id,key,name,created_by) VALUES($1,$2,'UP2','second',$3)",
        vec![second.project_id.into(), a.workspace_id.into(), a.member_id.into()],
    )
    .await;
    let item2 = seed_work_item(&state.db, &second, "other project").await;
    let foreign_project = post_json(&app, &format!("/api/v1/issues/{item2}/comments"), &token, attachments).await;
    foreign_project.refused(422, "attachment_unavailable");
    let unknown = post_json(
        &app,
        &format!("/api/v1/issues/{item}/comments"),
        &token,
        json!({"content":"","attachments":[Uuid::new_v4()]}),
    )
    .await;
    unknown.refused(422, "attachment_unavailable");
    // Missing, foreign-workspace and foreign-project attachments are indistinguishable.
    for foreign in [&foreign_workspace, &foreign_project] {
        assert_eq!(foreign.status, unknown.status);
        assert_eq!(foreign.bytes, unknown.bytes);
    }
    ObjectStorage::from_runtime_config()
        .unwrap()
        .delete(&format!("{id}.cast"))
        .await
        .unwrap();
    for path in [uploaded["url"].as_str().unwrap(), thumb] {
        ObjectStorage::from_runtime_config()
            .unwrap()
            .delete(path.strip_prefix("/api/v1/uploads/").unwrap())
            .await
            .unwrap();
    }
    scratch.drop_self().await;
}

#[tokio::test]
async fn slot_length_type_expiry_quota_and_revocation() {
    let scratch = crate::scratch_or_skip!("upload_slot_refusals");
    let state = state_for(scratch.db.clone());
    let app = router(&state);
    let a = seed_tenant(&state.db, "ref").await;
    let token = jwt(&state, a.member_id);
    issue(&app, a.project_id, &token, "x.gz", super::max_upload_bytes() + 1)
        .await
        .refused(413, "upload_too_large");
    for name in ["a.html", "a.svg"] {
        issue(&app, a.project_id, &token, name, 1)
            .await
            .refused(415, "upload_type_unsupported");
    }
    let slot = new_slot(&app, a.project_id, &token, "x.png", 6).await;
    transfer(&app, &slot, None, "<html>")
        .await
        .refused(411, "upload_length_required");
    transfer(&app, &slot, Some(7), "<html>")
        .await
        .refused(413, "upload_too_large");
    transfer(&app, &slot, Some(5), "<html>")
        .await
        .refused(400, "upload_size_mismatch");
    transfer(&app, &slot, Some(6), "<html>")
        .await
        .refused(415, "upload_type_mismatch");
    transfer(&app, &slot, Some(6), "<html>")
        .await
        .refused(404, "upload_slot_unavailable");
    let declared = new_slot(&app, a.project_id, &token, "note.txt", 5).await;
    let mut incorrect = declared.clone();
    incorrect["upload_token"] = json!(format!("svu_{}", "a".repeat(43)));
    transfer(&app, &incorrect, Some(5), "hello")
        .await
        .refused(404, "upload_slot_unavailable");
    incorrect = declared.clone();
    incorrect["content_type"] = json!("application/json");
    transfer(&app, &incorrect, Some(5), "hello")
        .await
        .refused(415, "upload_type_mismatch");
    transfer(&app, &declared, Some(5), "hello")
        .await
        .refused(404, "upload_slot_unavailable");
    let short = new_slot(&app, a.project_id, &token, "a.txt", 2).await;
    transfer(&app, &short, Some(2), "a")
        .await
        .refused(400, "upload_size_mismatch");
    let expired = new_slot(&app, a.project_id, &token, "old.txt", 1).await;
    exec(
        &state.db,
        "UPDATE upload_slots SET expires_at=now()-interval '1 second' WHERE id=$1",
        vec![Uuid::parse_str(expired["file_id"].as_str().unwrap()).unwrap().into()],
    )
    .await;
    transfer(&app, &expired, Some(1), "a")
        .await
        .refused(404, "upload_slot_unavailable");
    for (name, body) in [("doc.pdf", "%PDF-1.0"), ("doc.xml", "<root/>")] {
        let slot = new_slot(&app, a.project_id, &token, name, body.len()).await;
        let done = transfer(&app, &slot, Some(body.len()), body).await;
        assert_eq!(done.status, 201, "{}", done.json());
        let url = done.json()["url"].as_str().unwrap().to_owned();
        let download = read(&app, &url, &token).await;
        assert_eq!(download.headers["x-content-type-options"], "nosniff");
        assert!(
            download.headers["content-disposition"]
                .to_str()
                .unwrap()
                .starts_with("attachment;")
        );
        ObjectStorage::from_runtime_config()
            .unwrap()
            .delete(url.strip_prefix("/api/v1/uploads/").unwrap())
            .await
            .unwrap();
    }
    for _ in 0..8 {
        new_slot(&app, a.project_id, &token, "unused.txt", 1).await;
    }
    issue(&app, a.project_id, &token, "ninth.txt", 1)
        .await
        .refused(429, "upload_slots_exhausted");
    let bot = seed_bot_user(&state.db, &a).await;
    let raw = sv_credential::BotToken::from_random_bytes(&[45; 32]);
    exec(&state.db,"UPDATE workspace_bots SET token_hash=$2,transport_surface='rest', permissions='[\"read\",\"write\"]'::jsonb WHERE id=$1",vec![bot.into(),raw.lookup_hash_hex().into()]).await;
    exec(
        &state.db,
        "UPDATE workspace_bots SET project_scope='projects',default_project_level='none' WHERE id=$1",
        vec![bot.into()],
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO bot_project_grants(bot_id,project_id,level) VALUES($1,$2,'write')",
        vec![bot.into(), a.project_id.into()],
    )
    .await;
    let gif = sample_gif();
    let own = new_slot(&app, a.project_id, raw.expose_secret(), "own.gif", gif.len()).await;
    let done = transfer(&app, &own, Some(gif.len()), gif.clone()).await;
    assert_eq!(done.status, 201, "{}", done.json());
    let data = done.json();
    let path = data["url"].as_str().unwrap();
    let thumb_path = data["thumbnail_url"].as_str().unwrap();
    assert_eq!(read(&app, path, raw.expose_secret()).await.bytes.as_ref(), gif);
    assert_eq!(
        read(&app, thumb_path, raw.expose_secret()).await.headers["content-type"],
        "image/png"
    );
    let wrong_project = path.replace(&a.project_id.to_string(), &Uuid::new_v4().to_string());
    assert_eq!(read(&app, &wrong_project, &token).await.status, 404);
    exec(
        &state.db,
        "DELETE FROM bot_project_grants WHERE bot_id=$1",
        vec![bot.into()],
    )
    .await;
    for url in [path, thumb_path] {
        read(&app, url, raw.expose_secret()).await.refused(404, "not_found");
    }
    exec(
        &state.db,
        "INSERT INTO bot_project_grants(bot_id,project_id,level) VALUES($1,$2,'write')",
        vec![bot.into(), a.project_id.into()],
    )
    .await;
    let key = format!("{}.gif", own["file_id"].as_str().unwrap());
    let store = ObjectStorage::from_runtime_config().unwrap();
    store
        .delete(&format!("thumbnails/{}", super::thumbnail_file_name(&key)))
        .await
        .unwrap();
    store.delete(&key).await.unwrap();
    assert_eq!(read(&app, path, raw.expose_secret()).await.status, 404);
    // An unreadable local object must take the same server-error path as a failed S3 GET.
    let unreadable = crate::config::runtime().storage.dir.join(&key);
    tokio::fs::create_dir(&unreadable).await.unwrap();
    let failed_read = read(&app, path, raw.expose_secret()).await;
    tokio::fs::remove_dir(unreadable).await.unwrap();
    assert_eq!(failed_read.status, 500);
    let slot = new_slot(&app, a.project_id, raw.expose_secret(), "revoked.txt", 1).await;
    exec(
        &state.db,
        "UPDATE workspace_bots SET is_active=false WHERE id=$1",
        vec![bot.into()],
    )
    .await;
    transfer(&app, &slot, Some(1), "a")
        .await
        .refused(403, "upload_actor_revoked");
    let key = format!("{}.txt", slot["file_id"].as_str().unwrap());
    assert!(ObjectStorage::from_runtime_config().unwrap().get(&key).await.is_err());
    transfer(&app, &slot, Some(1), "a")
        .await
        .refused(404, "upload_slot_unavailable");
    scratch.drop_self().await;
}

#[tokio::test]
async fn text_slot_accepts_declared_data_and_refuses_markup() {
    let scratch = crate::scratch_or_skip!("upload_slot_text");
    let state = state_for(scratch.db.clone());
    let app = router(&state);
    let a = seed_tenant(&state.db, "text").await;
    let token = jwt(&state, a.member_id);
    for (name, text) in [
        ("summary.xml", "<p>summary</p>"),
        ("summary.txt", "summary: <p>paragraph</p>"),
        ("summary.log", "entry 1\n<entry>2</entry>"),
        ("summary.csv", "name,value\na,<p>two</p>"),
        (
            "drawing.xml",
            "<!DOCTYPE drawing [<!ELEMENT drawing ANY>]><drawing><svg/></drawing>",
        ),
        ("nested.xml", "<root><item><html/></item></root>"),
        (
            "formula.xml",
            "<m:math xmlns:m=\"http://www.w3.org/1998/Math/MathML\"><m:mi>x</m:mi></m:math>",
        ),
        (
            "default.xml",
            "<root xmlns=\"http://www.w3.org/1998/Math/MathML\"><item>x</item></root>",
        ),
        (
            "field.xml",
            "<d:root xmlns:d=\"urn:example:data\"><d:mi xmlns:d=\"http://www.w3.org/1998/Math/MathML\">x</d:mi></d:root>",
        ),
        ("broken.xml", "<root>"),
        ("plain.xml", "just text"),
        ("broken.csv", "name,value\na,\"unfinished"),
    ] {
        let slot = new_slot(&app, a.project_id, &token, name, text.len()).await;
        transfer(&app, &slot, Some(text.len()), text)
            .await
            .refused(415, "upload_type_mismatch");
    }
    for (name, text) in [
        (
            "summary.xml",
            "<?xml version=\"1.0\"?><root><record id=\"1\">ok</record></root>",
        ),
        (
            "export.xml",
            "<inv:invoice xmlns:inv=\"urn:example:invoice\"><inv:total>12.50</inv:total></inv:invoice>",
        ),
        ("summary.txt", "ordinary text"),
        ("summary.log", "duration 2 < 3 ms\nfinished"),
        ("summary.csv", "name,value\r\nitem,\"two, three\"\r\n"),
    ] {
        let slot = new_slot(&app, a.project_id, &token, name, text.len()).await;
        let done = transfer(&app, &slot, Some(text.len()), text).await;
        assert_eq!(done.status, 201, "{name}: {}", done.json());
        let data = done.json();
        let url = data["url"].as_str().unwrap();
        let answer = read(&app, url, &token).await;
        assert_eq!(answer.bytes.as_ref(), text.as_bytes());
        assert_eq!(answer.headers["x-content-type-options"], "nosniff");
        assert!(
            answer.headers["content-disposition"]
                .to_str()
                .unwrap()
                .starts_with("attachment;")
        );
        ObjectStorage::from_runtime_config()
            .unwrap()
            .delete(url.strip_prefix("/api/v1/uploads/").unwrap())
            .await
            .unwrap();
    }
    scratch.drop_self().await;
}

#[tokio::test]
async fn simultaneous_issuance_reclaims_only_in_guarded_workspace() {
    let scratch = crate::scratch_or_skip!("upload_slot_concurrency");
    let state = state_for(scratch.db.clone());
    let app = router(&state);
    let a = seed_tenant(&state.db, "quotaA").await;
    let b = seed_tenant(&state.db, "quotaB").await;
    exec(
        &state.db,
        "INSERT INTO workspace_members(workspace_id,user_id,role) VALUES($1,$2,'member')",
        vec![b.workspace_id.into(), a.member_id.into()],
    )
    .await;
    let token = jwt(&state, a.member_id);
    for _ in 0..8 {
        new_slot(&app, b.project_id, &token, "old.txt", 1).await;
    }
    exec(
        &state.db,
        "UPDATE upload_slots SET expires_at=now()-interval '2 hours' WHERE workspace_id=$1",
        vec![b.workspace_id.into()],
    )
    .await;
    new_slot(&app, a.project_id, &token, "fresh.txt", 1).await;
    let foreign = state
        .db
        .query_one(super::sql(
            "SELECT count(*) AS count FROM upload_slots WHERE workspace_id=$1 AND state='issued'",
            vec![b.workspace_id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(foreign.try_get::<i64>("", "count").unwrap(), 8);
    for _ in 0..5 {
        new_slot(&app, a.project_id, &token, "fresh.txt", 1).await;
    }
    let (left, right) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            issue(&app, a.project_id, &token, "left.txt", 1),
            issue(&app, b.project_id, &token, "right.txt", 1),
        )
    })
    .await
    .expect("both workspaces must issue within five seconds");
    assert_eq!(left.status, 201, "{}", left.json());
    assert_eq!(right.status, 201, "{}", right.json());
    issue(&app, b.project_id, &token, "ninth.txt", 1)
        .await
        .refused(429, "upload_slots_exhausted");
    scratch.drop_self().await;
}

/// Multipart and slot uploads answer downloads through one ownership lookup: identical refusals
/// for a foreign reader and a missing key, and identical headers for the same media.
#[tokio::test]
async fn slot_and_multipart_downloads_share_ownership_and_headers() {
    let scratch = crate::scratch_or_skip!("upload_shared_download");
    let state = state_for(scratch.db.clone());
    let app = router(&state);
    let a = seed_tenant(&state.db, "shareA").await;
    let b = seed_tenant(&state.db, "shareB").await;
    let token = jwt(&state, a.member_id);
    let other = jwt(&state, b.member_id);
    let multipart = |name: &str, data: &[u8]| {
        let boundary = "shared-download-boundary";
        Request::post(format!(
            "/api/v1/upload?workspace_id={}&project_id={}",
            a.workspace_id, a.project_id
        ))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .body(Body::from(super::super::tests::multipart_body(
            boundary,
            name,
            "application/octet-stream",
            data,
        )))
        .unwrap()
    };
    let mut keys = Vec::new();
    for (name, data) in [
        ("shared.gif", sample_gif()),
        ("shared.xml", b"<root><item>1</item></root>".to_vec()),
    ] {
        let slot = new_slot(&app, a.project_id, &token, name, data.len()).await;
        let done = transfer(&app, &slot, Some(data.len()), data.clone()).await;
        assert_eq!(done.status, 201, "{}", done.json());
        // Retiring the transfer record must leave the published bytes and file name readable.
        exec(
            &state.db,
            "DELETE FROM upload_slots WHERE id=$1",
            vec![Uuid::parse_str(slot["file_id"].as_str().unwrap()).unwrap().into()],
        )
        .await;
        let posted = send(&app, multipart(name, &data)).await;
        assert_eq!(posted.json()["code"], 0, "{}", posted.json());
        let urls = [
            done.json()["url"].as_str().unwrap().to_owned(),
            posted.json()["data"]["url"].as_str().unwrap().to_owned(),
        ];
        let answers = [read(&app, &urls[0], &token).await, read(&app, &urls[1], &token).await];
        for answer in &answers {
            assert_eq!(answer.status, 200);
            assert_eq!(answer.bytes.as_ref(), data.as_slice());
        }
        for header in [
            "content-type",
            "x-content-type-options",
            "content-security-policy",
            "cache-control",
        ] {
            assert_eq!(
                answers[0].headers[header], answers[1].headers[header],
                "{name}: {header}"
            );
        }
        let dispositions = answers
            .iter()
            .map(|a| a.headers["content-disposition"].to_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        if name.ends_with(".gif") {
            assert_eq!(dispositions, ["inline", "inline"]);
        } else {
            assert_eq!(dispositions[0], "attachment; filename*=UTF-8''shared.xml");
            assert_eq!(dispositions[1], "attachment");
        }
        let missing = read(&app, "/api/v1/uploads/missing.xml", &token).await;
        assert_eq!(missing.status, 404);
        for url in &urls {
            let refused = read(&app, url, &other).await;
            assert_eq!(
                (refused.status, &refused.bytes),
                (missing.status, &missing.bytes),
                "{url}"
            );
        }
        keys.push(
            done.json()["url"]
                .as_str()
                .unwrap()
                .trim_start_matches("/api/v1/uploads/")
                .to_owned(),
        );
        keys.push(posted.json()["data"]["object_key"].as_str().unwrap().to_owned());
        if let Some(thumb) = done.json()["thumbnail_url"].as_str() {
            keys.push(thumb.trim_start_matches("/api/v1/uploads/").to_owned());
        }
        if let Some(thumb) = posted.json()["data"]["thumbnail_object_key"].as_str() {
            keys.push(thumb.to_owned());
        }
    }
    let storage = ObjectStorage::from_runtime_config().unwrap();
    for key in keys {
        storage.delete(&key).await.unwrap();
    }
    scratch.drop_self().await;
}

#[tokio::test]
async fn scoped_bot_downloads_own_file_and_gets_uniform_refusals() {
    use crate::services::bot_connection_tests::{second_project, world};

    let scratch = crate::scratch_or_skip!("bot_downloads");
    let db = &scratch.db;
    let w = world(db, "downloads").await;
    let app = router(&w.state);
    let home = w.tenant.project_id;
    let foreign = second_project(db, &w, "OTHER").await;
    let member = jwt(&w.state, w.owner);
    let bot = seed_bot_user(db, &w.tenant).await;
    let reader = sv_credential::BotToken::from_random_bytes(&[46; 32]);
    exec(
        db,
        r#"UPDATE workspace_bots SET token_hash=$2, transport_surface='rest', permissions='["read"]',
           project_scope='projects', default_project_level='none' WHERE id=$1"#,
        vec![bot.into(), reader.lookup_hash_hex().into()],
    )
    .await;
    exec(
        db,
        "INSERT INTO bot_project_grants(bot_id,project_id,level) VALUES($1,$2,'read')",
        vec![bot.into(), home.into()],
    )
    .await;
    let token = reader.expose_secret();
    let home_prefix = format!("/api/v1/projects/{home}/uploads");
    let foreign_prefix = format!("/api/v1/projects/{foreign}/uploads");
    let missing = read(&app, &format!("{home_prefix}/missing.txt"), token).await;
    missing.refused(404, "not_found");

    let store = ObjectStorage::from_runtime_config().unwrap();
    for (project, prefix) in [(home, &home_prefix), (foreign, &foreign_prefix)] {
        let slot = new_slot(&app, project, &member, "note.txt", 4).await;
        let key = format!("{}.txt", slot["file_id"].as_str().unwrap());
        let path = format!("{prefix}/{key}");
        let pending = read(&app, &path, token).await;
        assert_eq!(pending, missing);
        assert_eq!(transfer(&app, &slot, Some(4), "note").await.status, 201);
        let answer = read(&app, &path, token).await;
        if project == home {
            assert_eq!(answer.status, 200);
            assert_eq!(answer.bytes.as_ref(), b"note");
        } else {
            assert_eq!(answer, missing);
            assert_eq!(read(&app, &format!("{home_prefix}/{key}"), token).await, missing);
            assert_eq!(read(&app, &format!("/api/v1/uploads/{key}"), token).await, missing);
        }
        store.delete(&key).await.unwrap();
    }

    let scope = format!("workspace_id={}&project_id={foreign}", w.tenant.workspace_id);
    let multipart = upload::ownership_tests::post_file(&app, &scope, &member, "note.txt", b"note").await;
    assert_eq!(multipart["code"], 0, "{multipart}");
    let url = multipart["data"]["url"].as_str().unwrap();
    let key = multipart["data"]["object_key"].as_str().unwrap();
    assert_eq!(read(&app, url, token).await, missing);
    assert_eq!(read(&app, &format!("{foreign_prefix}/{key}"), token).await, missing);
    store.delete(key).await.unwrap();
    scratch.drop_self().await;
}

#[tokio::test]
async fn swept_slot_source_and_thumbnail_refuse_download_after_0176() {
    let scratch = crate::scratch_or_skip!("swept_slot_download", Some("0176_upload_objects.sql"));
    let db = &scratch.db;
    db.execute_unprepared(include_str!("../../../migrate/db_tests/upload_objects.sql"))
        .await
        .expect("pre-upgrade transfers and inferred owners");

    let swept = db
        .query_one(super::sql(
            "SELECT o.object_key, w.created_by FROM multipart_uploads o JOIN workspaces w ON w.id=o.workspace_id
             WHERE o.uploader_kind='unknown' AND o.object_key NOT LIKE '%/%'
               AND NOT EXISTS (SELECT 1 FROM upload_slots s WHERE s.object_key=o.object_key)",
            vec![],
        ))
        .await
        .unwrap()
        .expect("inferred source whose transfer was swept");
    let source: String = swept.try_get("", "object_key").unwrap();
    let thumbnail = format!("thumbnails/{}", upload::thumbnail_file_name(&source));
    assert_eq!(
        count(
            db,
            "SELECT count(*) AS count FROM multipart_uploads WHERE object_key=$1 AND uploader_kind='unknown'",
            vec![thumbnail.as_str().into()]
        )
        .await,
        1
    );

    let storage = ObjectStorage::from_runtime_config().unwrap();
    for key in [&source, &thumbnail] {
        storage.put(key, b"remaining bytes").await.unwrap();
    }
    db.execute_unprepared(include_str!("../../../../../../migrations/0176_upload_objects.sql"))
        .await
        .expect("upgrade swept transfers");

    let state = state_for(db.clone());
    let member = jwt(&state, swept.try_get("", "created_by").unwrap());
    let app = router(&state);
    let missing = read(&app, "/api/v1/uploads/missing.png", &member).await;
    missing.refused(404, "not_found");
    for key in [&source, &thumbnail] {
        assert!(upload::ownership::lookup(&state, key).await.unwrap().is_none());
        let refused = read(&app, &format!("/api/v1/uploads/{key}"), &member).await;
        assert_eq!((refused.status, &refused.bytes), (missing.status, &missing.bytes));
        storage.delete(key).await.unwrap();
    }
    scratch.drop_self().await;
}
