#![cfg(test)]

//! Exercise multipart publication and download policy through the authenticated routes.
#![allow(clippy::expect_used, clippy::indexing_slicing)]
use super::*;
use crate::routes::context::tenant_fixture::{count, exec, seed_bot_user, seed_tenant, state_for};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
    middleware::from_fn_with_state,
    routing::{get, post},
};
use platform::auth::JwtManager;
use serde_json::Value;
use tower::ServiceExt;

async fn request(app: &Router, request: Request<Body>) -> (HeaderMap, Bytes) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let response = app.clone().oneshot(request).await.expect("router");
        let (parts, body) = response.into_parts();
        // Download refusals carry HTTP 404 with the coded body; everything else succeeds.
        assert!(
            parts.status.is_success() || parts.status == axum::http::StatusCode::NOT_FOUND,
            "{}",
            parts.status
        );
        (parts.headers, to_bytes(body, 128 * 1024).await.expect("body"))
    })
    .await
    .expect("upload request exceeded five seconds")
}

async fn get_file(app: &Router, url: &str, token: &str) -> (HeaderMap, Bytes) {
    request(
        app,
        Request::get(url)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("x-sylvode-mcp-surface", "mcp_stdio")
            .body(Body::empty())
            .expect("download"),
    )
    .await
}

pub(super) async fn post_file(app: &Router, scope: &str, token: &str, name: &str, bytes: &[u8]) -> Value {
    let boundary = "upload-ownership-boundary";
    let data = super::tests::multipart_body(boundary, name, "application/octet-stream", bytes);
    let (_, bytes) = request(
        app,
        Request::post(format!("/api/v1/upload?{scope}"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("x-sylvode-mcp-surface", "mcp_stdio")
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(data))
            .expect("upload"),
    )
    .await;
    serde_json::from_slice(&bytes).expect("upload envelope")
}

fn router(state: &AppState) -> Router {
    let downloads = || from_fn_with_state(state.clone(), uploads_access_middleware);
    Router::new()
        .route(
            "/api/v1/upload",
            post(upload_file).route_layer(from_fn_with_state(state.clone(), bot_or_user_auth_middleware)),
        )
        .route(
            "/api/v1/uploads/{file_name}",
            get(get_uploaded_file).route_layer(downloads()),
        )
        .route(
            "/api/v1/uploads/thumbnails/{file_name}",
            get(get_uploaded_thumbnail).route_layer(downloads()),
        )
        .route("/uploads/{file_name}", get(get_uploaded_file).route_layer(downloads()))
        .route(
            "/uploads/thumbnails/{file_name}",
            get(get_uploaded_thumbnail).route_layer(downloads()),
        )
        .with_state(state.clone())
}

#[tokio::test]
async fn multipart_ownership_and_download_headers() {
    let scratch = crate::scratch_or_skip!("fu_files");
    let state = state_for(scratch.db.clone());
    let app = router(&state);
    let tenant = seed_tenant(&state.db, "files-a").await;
    let other = seed_tenant(&state.db, "files-b").await;
    let manager = JwtManager::new(state.cfg.jwt_secret.expose(), 900, 3600);
    let member = manager
        .issue_access_token(&tenant.member_id.to_string(), "member@test")
        .expect("token");
    let foreign = manager
        .issue_access_token(&other.member_id.to_string(), "foreign@test")
        .expect("token");
    let workspace = format!("workspace_id={}", tenant.workspace_id);
    let project = format!("{workspace}&project_id={}", tenant.project_id);
    let xml = b"<report/>";
    let uploaded = post_file(&app, &project, &member, "report.xml", xml).await;
    assert_eq!(uploaded["code"], 0, "{uploaded}");
    let key = uploaded["data"]["object_key"].as_str().expect("key");
    let url = uploaded["data"]["url"].as_str().expect("url");
    let recorded = count(
        &state.db,
        "SELECT count(*) AS count FROM upload_objects
         WHERE object_key=$1 AND workspace_id=$2 AND project_id=$3 AND uploader_id=$4
           AND uploader_kind='user' AND content_type='application/xml' AND size_bytes=9",
        vec![
            key.into(),
            tenant.workspace_id.into(),
            tenant.project_id.into(),
            tenant.member_id.into(),
        ],
    )
    .await;
    assert_eq!(recorded, 1);
    let (headers, bytes) = get_file(&app, url, &member).await;
    assert_eq!(bytes.as_ref(), xml);
    assert_eq!(headers[header::CONTENT_DISPOSITION], "attachment");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let missing = get_file(&app, "/api/v1/uploads/missing.xml", &member).await.1;
    assert_eq!(serde_json::from_slice::<Value>(&missing).expect("refusal")["code"], 404);
    assert_eq!(get_file(&app, url, &foreign).await.1, missing);

    let bot = seed_bot_user(&state.db, &tenant).await;
    let token = platform::BotToken::from_random_bytes(&[6; 32]);
    exec(
        &state.db,
        r#"UPDATE workspace_bots SET project_scope='projects', default_project_level='none',
           permissions='["read","write"]', token_hash=$2, transport_surface='mcp_stdio' WHERE id=$1"#,
        vec![bot.into(), token.lookup_hash_hex().into()],
    )
    .await;
    let token = token.expose_secret();
    assert_eq!(get_file(&app, url, token).await.1, missing);
    assert_eq!(post_file(&app, &workspace, token, "report.xml", xml).await["code"], 403);
    assert_eq!(post_file(&app, &project, token, "report.xml", xml).await["code"], 403);
    exec(
        &state.db,
        "INSERT INTO bot_project_grants (bot_id, project_id, level) VALUES ($1,$2,'write')",
        vec![bot.into(), tenant.project_id.into()],
    )
    .await;
    let wrong_workspace = format!("workspace_id={}&project_id={}", other.workspace_id, tenant.project_id);
    assert_eq!(
        post_file(&app, &wrong_workspace, token, "report.xml", xml).await["code"],
        403
    );
    assert_eq!(get_file(&app, url, token).await.1.as_ref(), xml);
    let png = super::tests::test_png(2, 2);
    let image = post_file(&app, &project, token, "image.png", &png).await;
    assert_eq!(image["code"], 0, "{image}");
    assert_eq!(
        count(
            &state.db,
            "SELECT count(*) AS count FROM upload_objects WHERE object_key=$1 AND image_width=2 AND image_height=2",
            vec![image["data"]["object_key"].as_str().expect("key").into()]
        )
        .await,
        1
    );
    for field in ["url", "thumbnail_url"] {
        let url = image["data"][field].as_str().expect("image URL");
        let (headers, data) = get_file(&app, url, token).await;
        assert!(data.starts_with(b"\x89PNG"));
        assert_eq!(headers[header::CONTENT_DISPOSITION], "inline");
        assert_eq!(headers[header::CONTENT_TYPE], "image/png");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(get_file(&app, url, &foreign).await.1, missing);
    }

    // Simulate the data reset boundary: the original bytes still exist in storage.
    exec(
        &state.db,
        "DELETE FROM upload_objects WHERE object_key=$1",
        vec![key.into()],
    )
    .await;
    assert_eq!(get_file(&app, url, &member).await.1, missing);
    let storage = ObjectStorage::from_runtime_config().expect("storage");
    for key in [
        key,
        image["data"]["object_key"].as_str().expect("key"),
        image["data"]["thumbnail_object_key"].as_str().expect("thumbnail"),
    ] {
        storage.delete(key).await.expect("remove test object");
    }
    scratch.drop_self().await;
}

tokio::task_local! {
    static STAGED: (tokio::sync::mpsc::Sender<String>,std::sync::Arc<tokio::sync::Notify>);
}

pub(super) async fn before_publish(key: &str) {
    if let Ok((sent, resume)) = STAGED.try_with(Clone::clone) {
        sent.send(key.to_owned()).await.expect("staging observer");
        resume.notified().await;
    }
}

async fn paused_upload(
    state: &AppState,
    tenant: &crate::routes::context::tenant_fixture::Tenant,
) -> (
    String,
    std::sync::Arc<tokio::sync::Notify>,
    tokio::task::JoinHandle<Value>,
) {
    let token = member_token(state, tenant.member_id);
    let app = router(state);
    let scope = format!("workspace_id={}&project_id={}", tenant.workspace_id, tenant.project_id);
    let (sent, mut received) = tokio::sync::mpsc::channel(1);
    let resume = std::sync::Arc::new(tokio::sync::Notify::new());
    let task = tokio::spawn(STAGED.scope((sent, resume.clone()), async move {
        post_file(&app, &scope, &token, "photo.png", &super::tests::test_png(2, 2)).await
    }));
    let key = tokio::time::timeout(std::time::Duration::from_secs(5), received.recv())
        .await
        .expect("staging deadline")
        .expect("staging event");
    (key, resume, task)
}

fn member_token(state: &AppState, member: Uuid) -> String {
    JwtManager::new(state.cfg.jwt_secret.expose(), 900, 3600)
        .issue_access_token(&member.to_string(), "reader@test")
        .expect("member token")
}

async fn clean_staged(state: &AppState, key: &str) {
    exec(
        &state.db,
        "UPDATE pending_multipart_uploads SET cleanup_after=now() WHERE object_key=$1",
        vec![key.into()],
    )
    .await;
    assert_eq!(cleanup_pending(state, 2).await.expect("cleanup"), 1);
    assert_eq!(cleanup_pending(state, 2).await.expect("repeated cleanup"), 0);
}

#[tokio::test]
async fn committed_revocation_between_storage_and_publication_refuses_upload() {
    let scratch = crate::scratch_or_skip!("multipart_revocation");
    let state = state_for(scratch.db.clone());
    let tenant = seed_tenant(&state.db, "revoked").await;
    let (key, resume, task) = paused_upload(&state, &tenant).await;
    let fence = crate::locks::begin(&state.db, tenant.workspace_id, crate::locks::WsMode::Fence)
        .await
        .expect("revocation fence");
    exec(
        fence.tx(),
        "DELETE FROM workspace_members WHERE workspace_id=$1 AND user_id=$2",
        vec![tenant.workspace_id.into(), tenant.member_id.into()],
    )
    .await;
    fence.commit().await.expect("commit revocation");
    resume.notify_one();
    assert_eq!(task.await.expect("finished request")["code"], 404);
    assert!(ownership::lookup(&state, &key).await.expect("lookup").is_none());
    clean_staged(&state, &key).await;
    scratch.drop_self().await;
}

#[tokio::test]
async fn interrupted_upload_cleanup_removes_pending_source_and_thumbnail() {
    let scratch = crate::scratch_or_skip!("multipart_pending");
    let state = state_for(scratch.db.clone());
    let tenant = seed_tenant(&state.db, "pending").await;
    let (key, _resume, task) = paused_upload(&state, &tenant).await;
    task.abort();
    assert!(task.await.expect_err("request interrupted").is_cancelled());
    let storage = ObjectStorage::from_runtime_config().expect("storage");
    let thumb = format!("thumbnails/{}", thumbnail_file_name(&key));
    for name in [&key, &thumb] {
        assert!(storage.get(name).await.is_ok());
        assert!(ownership::lookup(&state, name).await.expect("lookup").is_none());
    }
    assert_eq!(cleanup_pending(&state, 2).await.expect("fresh rows survive"), 0);
    clean_staged(&state, &key).await;
    for name in [&key, &thumb] {
        assert!(storage.get(name).await.is_err());
    }
    assert_eq!(
        count(
            &state.db,
            "SELECT count(*) AS count FROM pending_multipart_uploads",
            vec![]
        )
        .await,
        0
    );
    scratch.drop_self().await;
}

#[tokio::test]
async fn generic_signed_downloads_require_a_live_reader() {
    let scratch = crate::scratch_or_skip!("multipart_signature");
    let state = state_for(scratch.db.clone());
    let tenant = seed_tenant(&state.db, "signed").await;
    let foreign = seed_tenant(&state.db, "other").await;
    let app = router(&state);
    let reader = member_token(&state, tenant.member_id);
    let foreign = member_token(&state, foreign.member_id);
    let result = post_file(
        &app,
        &format!("workspace_id={}", tenant.workspace_id),
        &reader,
        "example.png",
        &super::tests::test_png(2, 2),
    )
    .await;
    let expires = Timestamp::now().unix_timestamp() + 300;
    let storage = ObjectStorage::from_runtime_config().expect("storage");
    for field in ["object_key", "thumbnail_object_key"] {
        let key = result["data"][field].as_str().expect("published key");
        let signature = sign_upload_download(state.cfg.jwt_secret.expose(), key, expires).expect("signature");
        for prefix in ["/uploads/", "/api/v1/uploads/"] {
            let url = format!("{prefix}{key}?expires={expires}&signature={signature}");
            let (_, body) = request(&app, Request::get(&url).body(Body::empty()).expect("request")).await;
            assert_eq!(
                serde_json::from_slice::<Value>(&body).expect("anonymous refusal")["code"],
                401
            );
            let foreign = get_file(&app, &url, &foreign).await.1;
            assert_eq!(
                serde_json::from_slice::<Value>(&foreign).expect("foreign refusal")["code"],
                404
            );
            assert!(get_file(&app, &url, &reader).await.1.starts_with(b"\x89PNG"));
        }
        storage.delete(key).await.expect("cleanup");
    }
    scratch.drop_self().await;
}

#[tokio::test]
async fn historical_references_restore_unambiguous_owners_and_shared_avatars() {
    use crate::routes::context::tenant_fixture::seed_work_item;
    use sea_orm::ConnectionTrait;
    const MIGRATION: &str = include_str!("../../../../../migrations/0174_multipart_uploads.sql");
    let scratch = crate::scratch_or_skip!("multipart_backfill", Some("0174_multipart_uploads.sql"));
    let state = state_for(scratch.db.clone());
    let db = &state.db;
    let tenant = seed_tenant(db, "history").await;
    let other = seed_tenant(db, "other").await;
    let observer = seed_tenant(db, "observer").await;
    let issue = seed_work_item(db, &tenant, "Existing issue").await;
    let other_issue = seed_work_item(db, &other, "Another issue").await;
    let key = format!("{}.txt", Uuid::new_v4());
    let storage = ObjectStorage::from_runtime_config().expect("storage");
    storage.put(&key, b"old upload").await.expect("existing bytes");
    exec(
        db,
        "INSERT INTO comments (work_item_id,body) VALUES ($1,$3),($2,'/uploads/conflict.png')",
        vec![
            issue.into(),
            other_issue.into(),
            format!("[a](/uploads/{key}) ![](/api/v1/uploads/conflict.png)").into(),
        ],
    )
    .await;
    let form = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO project_forms (id,workspace_id,project_id,key,name) VALUES ($1,$2,$3,'files','Files')",
        vec![form.into(), tenant.workspace_id.into(), tenant.project_id.into()],
    )
    .await;
    exec(
        db,
        "INSERT INTO form_attachments (workspace_id,project_id,form_id,field_id,field_key,file_name,storage_key,url)
        VALUES ($1,$2,$3,'file','file','name.png','logical-label','/api/v1/uploads/form.png?old=1')",
        vec![tenant.workspace_id.into(), tenant.project_id.into(), form.into()],
    )
    .await;
    // A rich-text field stores HTML; its link sits between quotes that `values::text` escapes.
    exec(
        db,
        "INSERT INTO form_records (workspace_id,project_id,form_id,title,values) VALUES ($1,$2,$3,'manual',$4)",
        vec![
            tenant.workspace_id.into(),
            tenant.project_id.into(),
            form.into(),
            serde_json::json!({"notes":"<p>See <a href=\"/uploads/manual.pdf\">the manual</a></p>"}).into(),
        ],
    )
    .await;
    let page = Uuid::new_v4();
    exec(db,"INSERT INTO flow_objects (id,workspace_id,project_id,object_type,parent_id) VALUES ($1,$2,$3,'page',flow_ensure_navigator_root($2,$3))",vec![page.into(),other.workspace_id.into(),other.project_id.into()]).await;
    exec(db,r#"INSERT INTO flow_object_projections (object_id,document_seq,document_frontier,state) VALUES ($1,0,'','{"link":"/uploads/page.pdf","external":"https://elsewhere.test/uploads/remote.png"}')"#,vec![page.into()]).await;
    exec(
        db,
        "UPDATE users SET avatar_url='/uploads/avatar.png' WHERE id=$1",
        vec![tenant.member_id.into()],
    )
    .await;
    exec(
        db,
        "INSERT INTO workspace_members (workspace_id,user_id,role) VALUES ($1,$2,'member')",
        vec![other.workspace_id.into(), tenant.member_id.into()],
    )
    .await;
    for _ in 0..2 {
        db.execute_unprepared(MIGRATION).await.expect("0174 backfill");
    }
    db.execute_unprepared(include_str!("../../../../../migrations/0176_upload_objects.sql"))
        .await
        .expect("0176 preserves historical owners");
    for (key, expected) in [
        (key.as_str(), &tenant),
        ("form.png", &tenant),
        ("manual.pdf", &tenant),
        ("thumbnails/thumb-form.png", &tenant),
        ("page.pdf", &other),
    ] {
        assert_eq!(
            resolve_upload_object_owner(&state, key).await.expect("owner"),
            Some(UploadScope {
                workspace_id: expected.workspace_id,
                project_id: Some(expected.project_id)
            })
        );
    }
    for key in [
        "conflict.png",
        "thumbnails/thumb-conflict.png",
        "logical-label",
        "unreferenced.txt",
        "remote.png",
    ] {
        assert!(
            ownership::lookup(&state, key).await.expect("refused key").is_none(),
            "{key}"
        );
    }
    let (_, bytes) = get_file(
        &router(&state),
        &format!("/uploads/{key}"),
        &member_token(&state, tenant.member_id),
    )
    .await;
    assert_eq!(bytes.as_ref(), b"old upload");
    assert_eq!(
        count(
            db,
            "SELECT count(*) AS count FROM upload_objects WHERE object_key=$1 AND size_bytes=10
         AND content_type='text/plain; charset=utf-8' AND uploader_id IS NULL",
            vec![key.as_str().into()],
        )
        .await,
        1
    );
    storage.delete(&key).await.expect("remove historical bytes");
    let avatar = ownership::lookup(&state, "avatar.png")
        .await
        .expect("lookup")
        .expect("avatar owner");
    for (member, allowed) in [
        (tenant.member_id, true),
        (other.member_id, true),
        (observer.member_id, false),
    ] {
        let access = UploadAccess {
            claims: Some(crate::routes::context::tenant_fixture::claims_for(member)),
            bot: None,
            bot_access: None,
        };
        assert_eq!(avatar.authorize(&state, &access).await.is_ok(), allowed);
    }
    assert_eq!(count(db,"SELECT count(*) AS count FROM upload_objects WHERE uploader_kind='unknown' AND uploader_id IS NULL AND owner_kind='avatar' AND workspace_id IS NULL",vec![]).await,2);
    scratch.drop_self().await;
}
