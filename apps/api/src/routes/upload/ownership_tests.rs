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
        assert!(parts.status.is_success(), "{}", parts.status);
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

async fn post_file(app: &Router, scope: &str, token: &str, name: &str, bytes: &[u8]) -> Value {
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

#[tokio::test]
async fn multipart_ownership_and_download_headers() {
    let scratch = crate::scratch_or_skip!("fu_files");
    let state = state_for(scratch.db.clone());
    let downloads = || from_fn_with_state(state.clone(), uploads_access_middleware);
    let app = Router::new()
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
        .with_state(state.clone());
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
        "SELECT count(*) AS count FROM multipart_uploads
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
        "DELETE FROM multipart_uploads WHERE object_key=$1",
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
