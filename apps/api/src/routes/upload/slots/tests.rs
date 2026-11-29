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
        .route("/api/v1/upload-slots/{file_id}", put(super::put))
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
    assert_eq!(slot["max_bytes"], super::MAX_UPLOAD_BYTES);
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
    let mut gif = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(1, 1)
        .write_to(&mut gif, image::ImageFormat::Gif)
        .unwrap();
    let gif = gif.into_inner();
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
    let thumb = uploaded["thumbnail_url"].as_str().unwrap();
    let inline = read(&app, uploaded["url"].as_str().unwrap(), &token).await;
    assert_eq!(inline.headers["content-type"], "image/gif");
    assert!(inline.headers.get("content-disposition").is_none());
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
    post_json(
        &app,
        &format!("/api/v1/issues/{item_b}/comments"),
        &other,
        attachments.clone(),
    )
    .await
    .refused(422, "attachment_unavailable");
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
    post_json(&app, &format!("/api/v1/issues/{item2}/comments"), &token, attachments)
        .await
        .refused(422, "attachment_unavailable");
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
    issue(&app, a.project_id, &token, "x.gz", super::MAX_UPLOAD_BYTES + 1)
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
