use super::*;
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::Request,
    handler::Handler,
    http::header,
};
use mcp_server::client::ClientConfig;
use std::sync::atomic::{AtomicBool, Ordering};

const VALID: &str = sv_credential::test_support::shaped(71);
const REFUSED: &str = sv_credential::test_support::shaped(72);
const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";

async fn submit(state: &SseState, token: &str, length: usize, body: Body) -> Response {
    let mut req = Request::post("/mcp/rpc")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, length)
        .body(body)
        .expect("fixture request");
    req.extensions_mut().insert(Caller::Bot(
        sv_credential::BotToken::parse(token).expect("fixture token"),
    ));
    handle_jsonrpc
        .layer(DefaultBodyLimit::max(RPC_BODY_LIMIT))
        .layer(middleware::from_fn_with_state(state.clone(), body_gate))
        .call(req, state.clone())
        .await
}

#[tokio::test]
async fn only_verified_uploads_hold_a_permit_and_expiry_frees_it_for_the_next_upload() {
    let count = LARGE_BODIES.available_permits();
    let api = Router::new()
        .route(
            "/api/v1/auth/package-upload-capability",
            get(move |headers: HeaderMap| async move {
                assert_eq!(LARGE_BODIES.available_permits(), count);
                if headers
                    .get(header::AUTHORIZATION)
                    .is_some_and(|h| h == format!("Bearer {VALID}").as_str())
                {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::UNAUTHORIZED
                }
            }),
        )
        .route(
            "/api/v1/auth/me",
            get(|| async { Json(json!({"code":0,"data":{"bot":{"workspace_id":WORKSPACE,"bot_id":WORKSPACE}}})) }),
        )
        .route(
            "/api/v1/workspaces/{id}/package-uploads",
            post(|body: Bytes| async move {
                assert!(body.len() > 1024 * 1024);
                Json(json!({"code":0, "data":{"id":"accepted-upload"}}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("loopback");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let api_task = tokio::spawn(axum::serve(listener, api).into_future());
    let mut state = SseState {
        client: SylvodeClient::new(ClientConfig {
            base_url: base.clone(),
            credential: None,
            workspace_id: None,
            transport_label: "http",
        })
        .expect("test client"),
        sessions: Arc::default(),
        inbound: Arc::new(InboundAuth::legacy(&base).expect("test auth")),
        surface: ToolSurface::new(McpToolMode::Full, true),
        net: NetOptions::default(),
    };
    state.net.http_limits.large_body_deadline = Duration::from_millis(50);
    let incomplete = || Body::from_stream(tokio_stream::pending::<Result<Bytes, Infallible>>());
    let length = SMALL_BODY_LIMIT + 1;
    let refused = submit(&state, REFUSED, length, incomplete()).await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let timeout = tokio::time::timeout(Duration::from_secs(2), submit(&state, VALID, length, incomplete()))
        .await
        .expect("bounded read");
    assert_eq!(timeout.status(), StatusCode::REQUEST_TIMEOUT);
    assert_eq!(LARGE_BODIES.available_permits(), count);

    state.net.http_limits = McpHttpLimits::default();
    let rpc = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"packages.upload",
        "arguments":{"package_base64":"AAAA".repeat(SMALL_BODY_LIMIT / 4)}}})
    .to_string();
    let response = submit(&state, VALID, rpc.len(), Body::from(rpc)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let result: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.expect("bounded reply"))
            .expect("RPC result");
    assert!(
        result
            .pointer("/result/content/0/text")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| s.contains("accepted-upload")),
        "{result}"
    );
    api_task.abort();
    let _ = api_task.await;
}

#[tokio::test(start_paused = true)]
async fn progress_earns_read_time_only_up_to_the_total_deadline() {
    use http_body_util::BodyExt;
    let limits = McpHttpLimits::default();
    let now = tokio::time::Instant::now();
    let grace_end = now + LARGE_BODY_GRACE;
    let (sender, receiver) = mpsc::channel(2);
    let mut body = DeadlineBody {
        inner: Body::from_stream(ReceiverStream::new(receiver)),
        total_deadline: now + Duration::from_secs(30),
        progress: Some(TransferProgress {
            grace_end,
            rate: limits.large_body_min_bytes_per_sec,
            bytes: 0,
        }),
        sleep: Box::pin(tokio::time::sleep_until(grace_end)),
        expired: Arc::new(AtomicBool::new(false)),
    };
    sender
        .send(Ok::<_, Infallible>(Bytes::from(vec![0; 65536])))
        .await
        .expect("one second of progress");
    assert!(body.frame().await.expect("frame").is_ok());
    assert_eq!(body.sleep.deadline(), grace_end + Duration::from_secs(1));
    assert!(body.frame().await.expect("rate deadline").is_err());
    assert!(body.expired.load(Ordering::Acquire));
    assert!(tokio::time::Instant::now() < body.total_deadline);
}
