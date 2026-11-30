#![cfg(test)]

use axum::Router;
use axum::middleware as axum_middleware;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use platform::{
    app::AppState,
    auth::JwtManager,
    config::{AppConfig, Secret},
};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use std::net::SocketAddr;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as TMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uuid::Uuid;

use crate::error::REPEATED_FAILURE_CLOSE_STREAK;
use crate::flow::collab::frame::{Frame, PROTOCOL_VERSION, RejectedCode, WriteState};
use crate::flow::collab::limits::UPDATE_BURST_MAX;
use crate::routes::flow::{get_flow_v2_ws, post_flow_v2_ticket};

const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";
const TEST_ORIGIN: &str = "http://session-live-ws-test.local";
const JWT_SECRET: &str = "session-live-ws-test-secret";

struct Scratch {
    db: DatabaseConnection,
    name: String,
    admin_url: String,
}

impl Scratch {
    async fn drop_self(self) {
        let Self { db, name, admin_url } = self;
        drop(db);
        let Ok(admin) = Database::connect(&admin_url).await else {
            return;
        };
        let _ = admin
            .execute_unprepared(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
            .await;
    }
}

async fn scratch(label: &str) -> Option<Scratch> {
    let admin_url = std::env::var(TEST_DATABASE_URL_ENV).ok()?;
    let admin = Database::connect(&admin_url)
        .await
        .unwrap_or_else(|err| panic!("{TEST_DATABASE_URL_ENV} is set but unusable: {err}"));

    let name = format!("sylvode_session_live_ws_{label}");
    let quoted = format!("\"{name}\"");
    admin
        .execute_unprepared(&format!("DROP DATABASE IF EXISTS {quoted} WITH (FORCE)"))
        .await
        .unwrap_or_else(|err| panic!("could not reset scratch database {name}: {err}"));
    admin
        .execute_unprepared(&format!("CREATE DATABASE {quoted}"))
        .await
        .unwrap_or_else(|err| panic!("could not create scratch database {name}: {err}"));

    let (prefix, _) = admin_url.rsplit_once('/')?;
    let url = format!("{prefix}/{name}");
    let db = Database::connect(&url)
        .await
        .unwrap_or_else(|err| panic!("could not connect to scratch database {name}: {err}"));

    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .expect("migrations directory is readable")
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no migration file was found in {dir}");
    for path in files {
        let sql = std::fs::read_to_string(&path).expect("a migration file is readable");
        db.execute_unprepared(&sql)
            .await
            .unwrap_or_else(|err| panic!("applying {} failed: {err}", path.display()));
    }

    Some(Scratch { db, name, admin_url })
}

macro_rules! scratch_or_skip {
    ($label:expr) => {
        match scratch($label).await {
            Some(scratch) => scratch,
            None => {
                eprintln!("skipped: {TEST_DATABASE_URL_ENV} is not set");
                return;
            }
        }
    };
}

fn state_for(db: DatabaseConnection) -> AppState {
    AppState {
        cfg: AppConfig {
            app_name: "session-live-ws-test".to_string(),
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: Secret::new("postgres://unused/unused"),
            jwt_secret: Secret::new(JWT_SECRET),
            jwt_access_ttl_seconds: 900,
            jwt_refresh_ttl_seconds: 3600,
            allow_insecure_cookies: false,
            collab_allowed_origins: vec![TEST_ORIGIN.to_string()],
        },
        db,
        flow_permission_cache: platform::app::FlowPermissionCacheSlot::default(),
    }
}

async fn exec(state: &AppState, sql: &str, values: Vec<sea_orm::Value>) {
    state
        .db
        .execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .await
        .unwrap_or_else(|err| panic!("setup statement failed: {err}"));
}

async fn seed_workspace(state: &AppState) -> (Uuid, Uuid) {
    let workspace_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    exec(
        state,
        "INSERT INTO users (id, email, password_hash, name, role, is_active) \
         VALUES ($1, $2, '!', 'test', 'user', true)",
        vec![owner_id.into(), format!("{owner_id}@session-live-ws.test").into()],
    )
    .await;
    exec(
        state,
        "INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 'session live ws test', $3)",
        vec![
            workspace_id.into(),
            format!("ws-{workspace_id}").into(),
            owner_id.into(),
        ],
    )
    .await;
    exec(
        state,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
        vec![workspace_id.into(), owner_id.into()],
    )
    .await;
    exec(
        state,
        "INSERT INTO flow_workspace_settings (workspace_id, flow_enabled) VALUES ($1, true) ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled",
        vec![workspace_id.into()],
    )
    .await;
    (workspace_id, owner_id)
}

async fn create_page(state: &AppState, workspace_id: Uuid, actor_id: Uuid) -> (Uuid, Uuid) {
    use crate::flow::command::{CreateObjectInput, create_object};
    let accepted = create_object(
        state,
        CreateObjectInput {
            origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                crate::flow::event_origin::EventSurface::Rest,
            ),
            workspace_id,
            credential: crate::locks::WriteCredential::Session {
                user: actor_id,
                version: 0,
                expires_at: i64::MAX,
                session: None,
            },
            object_type: "page".to_string(),
            project_id: None,
            parent_object_id: None,
            title: "Session Live WS Test Page".to_string(),
            idempotency_key: Uuid::new_v4().to_string(),
            message: None,
        },
    )
    .await
    .expect("object creation succeeds");
    (accepted.object.id, accepted.object.document_id)
}

fn jwt_for(user_id: Uuid) -> String {
    let manager = JwtManager::new(JWT_SECRET, 900, 3600);
    manager
        .issue_access_token(&user_id.to_string(), &format!("{user_id}@session-live-ws.test"))
        .expect("token issues")
}

/// Spins up a real listener serving only the two routes these tests need (ticket issuance
/// plus the WS upgrade itself) — a strict subset of `routes/collab.rs`'s own
/// `collab_database_tests::spawn_server`, which additionally wires diagnostics/verify/
/// bootstrap this module has no use for.
async fn spawn_server(state: AppState) -> SocketAddr {
    let auth_state = state.clone();
    let app = Router::new()
        .route(
            "/api/v2/flow/collab/tickets",
            axum::routing::post(post_flow_v2_ticket).route_layer(axum_middleware::from_fn_with_state(
                auth_state,
                crate::middleware::bot_auth::bot_or_user_auth_middleware,
            )),
        )
        .route("/api/v2/flow/collab/ws", get(get_flow_v2_ws))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds an ephemeral port");
    let addr = listener.local_addr().expect("listener has a local address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    addr
}

async fn issue_ticket(addr: SocketAddr, token: &str, object_id: Uuid, document_id: Uuid, client_id: &str) -> String {
    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://{addr}/api/v2/flow/collab/tickets"))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "object_id": object_id,
            "document_id": document_id,
            "client_id": wire_client(client_id),
            "origin": TEST_ORIGIN,
        }))
        .send()
        .await
        .expect("ticket request completes");
    let body: serde_json::Value = response.json().await.expect("ticket response is JSON");
    assert_eq!(body["code"], 0, "ticket issuance failed: {body}");
    body["data"]["ticket"].as_str().expect("ticket is a string").to_string()
}

type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A stable UUID for a readable client label: tickets bind a UUID client id. A label that is
/// already a UUID is kept.
fn wire_client(label: &str) -> String {
    if Uuid::parse_str(label).is_ok() {
        return label.to_string();
    }
    Uuid::new_v5(&Uuid::NAMESPACE_OID, label.as_bytes()).to_string()
}

async fn connect(addr: SocketAddr, ticket: &str, client_id: &str) -> WsStream {
    let url = format!(
        "ws://{addr}/api/v2/flow/collab/ws?ticket={ticket}&client_id={}",
        wire_client(client_id)
    );
    let mut request = url.into_client_request().expect("builds a client request");
    request
        .headers_mut()
        .insert("Origin", TEST_ORIGIN.parse().expect("valid header value"));
    let (stream, response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("upgrade succeeds");
    assert_eq!(response.status(), 101);
    stream
}

async fn send_frame(ws: &mut WsStream, frame: &Frame) {
    let text = serde_json::to_string(frame).expect("frame serializes");
    ws.send(TMessage::Text(text.into())).await.expect("send succeeds");
}

/// Sends a raw text WS message that is not necessarily a valid `Frame` -- used by the
/// `websocket_frame_bytes` plus-one case, which must be rejected on length alone before
/// ever being JSON-parsed (`read_frame`'s `text.len() > WEBSOCKET_FRAME_BYTES_MAX` check
/// runs before `serde_json::from_str`).
async fn send_raw_text(ws: &mut WsStream, text: String) {
    ws.send(TMessage::Text(text.into())).await.expect("send succeeds");
}

async fn recv_frame(ws: &mut WsStream) -> Frame {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a frame arrives before the timeout")
            .expect("the stream is not closed")
            .expect("the frame is not a transport error");
        match message {
            TMessage::Text(text) => return serde_json::from_str(text.as_str()).expect("frame deserializes"),
            TMessage::Ping(_) | TMessage::Pong(_) => {}
            other => panic!("unexpected non-text frame: {other:?}"),
        }
    }
}

/// Drives the real `hello`/`open`/`snapshot` handshake `super::run` requires before its
/// steady-state loop (where the frame-length/presence gates live) is ever reached, and
/// hands back the connected stream plus the document's starting `head_seq`.
async fn open_session(addr: SocketAddr, ticket: &str, client_id: &str, document_id: Uuid) -> (WsStream, i64) {
    let mut ws = connect(addr, ticket, client_id).await;
    send_frame(
        &mut ws,
        &Frame::Hello {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![],
            client_id: wire_client(client_id),
            session_id: Uuid::new_v4(),
        },
    )
    .await;
    let hello_reply = recv_frame(&mut ws).await;
    assert!(
        matches!(hello_reply, Frame::Hello { .. }),
        "expected a hello reply, got {hello_reply:?}"
    );

    send_frame(
        &mut ws,
        &Frame::Open {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            known_seq: None,
            known_frontier: None,
        },
    )
    .await;
    let snapshot_frame = recv_frame(&mut ws).await;
    let Frame::Snapshot { head_seq, .. } = snapshot_frame else {
        panic!("expected a snapshot frame, got {snapshot_frame:?}");
    };
    (ws, head_seq)
}

async fn count_event_dispatch(state: &AppState, document_id: Uuid) -> i64 {
    #[derive(sea_orm::FromQueryResult)]
    struct Row {
        n: i64,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM event_dispatch WHERE document_id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("count query runs")
    .expect("count query returns a row")
    .n
}

async fn read_head_seq(state: &AppState, document_id: Uuid) -> i64 {
    #[derive(sea_orm::FromQueryResult)]
    struct Row {
        head_seq: i64,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT head_seq FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("head_seq query runs")
    .expect("document row exists")
    .head_seq
}

/// A protocol `pong` is the required answer to the server's idle heartbeat. It is
/// consumed without a reply; the following ping must therefore be the first outbound
/// frame. This uses the real upgraded socket and production dispatcher so moving `Pong`
/// back into the invalid-frame catch-all makes the assertion fail with `Rejected`.
#[tokio::test]
async fn heartbeat_pong_is_consumed_without_rejection() {
    let scratch = scratch_or_skip!("heartbeat-pong");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state).await;
    let client_id = "heartbeat-pong-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, _) = open_session(addr, &ticket, client_id, document_id).await;

    send_frame(
        &mut ws,
        &Frame::Pong {
            protocol_version: PROTOCOL_VERSION,
            nonce: "server-heartbeat".to_string(),
        },
    )
    .await;
    send_frame(
        &mut ws,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: "after-heartbeat".to_string(),
        },
    )
    .await;

    let reply = recv_frame(&mut ws).await;
    let Frame::Pong { nonce, .. } = reply else {
        panic!("a heartbeat pong must be consumed without rejection, got {reply:?}");
    };
    assert_eq!(nonce, "after-heartbeat");

    scratch.drop_self().await;
}

#[tokio::test]
async fn draining_workspace_handshake_emits_structured_rejection_before_4410_close() {
    let scratch = scratch_or_skip!("drain-handshake");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state).await;
    let client_id = "drain-handshake-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let guard = crate::flow::collab::runtime::runtime().begin_workspace_drain(workspace_id, 1_750);

    let mut ws = connect(addr, &ticket, client_id).await;
    send_frame(
        &mut ws,
        &Frame::Hello {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![],
            client_id: wire_client(client_id),
            session_id: Uuid::new_v4(),
        },
    )
    .await;
    assert!(matches!(recv_frame(&mut ws).await, Frame::Hello { .. }));
    send_frame(
        &mut ws,
        &Frame::Open {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            known_seq: None,
            known_frontier: None,
        },
    )
    .await;

    let Frame::Rejected {
        code,
        recoverable,
        details,
        ..
    } = recv_frame(&mut ws).await
    else {
        panic!("expected a structured drain rejection");
    };
    assert_eq!(code, RejectedCode::ServerDraining);
    assert!(recoverable);
    let details = details.expect("drain details");
    assert_eq!(details["reason"], "drain");
    assert_eq!(details["retry_after_ms"], 1_750);

    let close_message = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("close arrives")
        .expect("stream carries close")
        .expect("close is not a transport error");
    let TMessage::Close(Some(close)) = close_message else {
        panic!("expected a close frame, got {close_message:?}");
    };
    assert_eq!(u16::from(close.code), 4410);
    let close_reason: serde_json::Value = serde_json::from_str(&close.reason).expect("close reason JSON");
    assert_eq!(close_reason["reason"], "drain");
    assert_eq!(close_reason["retry_after_ms"], 1_750);

    drop(guard);
    scratch.drop_self().await;
}

#[tokio::test]
async fn repeated_open_epoch_churn_is_retryable_on_the_same_websocket() {
    let scratch = scratch_or_skip!("authorization-churn-reopen");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;
    let client_id = "authorization-churn-reopen-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;

    let current_epoch = crate::flow::collab::authz::read_epoch(&state.db, workspace_id)
        .await
        .expect("current authorization epoch reads");
    let settled_epoch = current_epoch + 4;
    assert!(
        crate::flow::collab::runtime::runtime()
            .registry
            .observe_epoch_and_workspace_sessions(workspace_id, settled_epoch)
            .is_empty(),
        "no session is registered before open"
    );

    let mut ws = connect(addr, &ticket, client_id).await;
    send_frame(
        &mut ws,
        &Frame::Hello {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![],
            client_id: wire_client(client_id),
            session_id: Uuid::new_v4(),
        },
    )
    .await;
    assert!(matches!(recv_frame(&mut ws).await, Frame::Hello { .. }));
    let open = Frame::Open {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        known_seq: None,
        known_frontier: None,
    };
    send_frame(&mut ws, &open).await;

    let Frame::Rejected {
        code,
        recoverable,
        write_state,
        details,
        ..
    } = recv_frame(&mut ws).await
    else {
        panic!("expected authorization_churn rejection");
    };
    assert_eq!(code, RejectedCode::AuthorizationChurn);
    assert!(recoverable);
    assert_eq!(write_state, WriteState::NotApplied);
    assert_eq!(
        details.expect("churn retry details")["retry_after_ms"],
        crate::flow::policy::AUTHORIZATION_CHURN_RETRY_AFTER_MS
    );

    exec(
        &state,
        "UPDATE flow_workspace_settings SET authz_epoch = $2 WHERE workspace_id = $1",
        vec![workspace_id.into(), settled_epoch.into()],
    )
    .await;
    send_frame(&mut ws, &open).await;
    assert!(
        matches!(recv_frame(&mut ws).await, Frame::Snapshot { .. }),
        "the same connection must accept a later open once authorization settles"
    );
    send_frame(
        &mut ws,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: "still-open".to_string(),
        },
    )
    .await;
    assert!(matches!(recv_frame(&mut ws).await, Frame::Pong { .. }));

    scratch.drop_self().await;
}

/// `websocket_frame_bytes_max` (131,072 bytes) is checked pre-decode in `read_frame`,
/// before the text is ever handed to `serde_json::from_str`. Proven with a real,
/// well-formed `Frame::Ping` whose encoded length is exactly the ceiling (accepted and
/// answered with a `pong`), and a 131,073-byte raw text message one byte over it
/// (rejected on length alone, so it need not even be valid JSON) — both against the same
/// still-open connection, and the oversized send provably advances neither the document
/// head nor `event_dispatch`.
#[tokio::test]
async fn websocket_frame_bytes_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("frame-bytes");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "frame-bytes-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    const WEBSOCKET_FRAME_BYTES_MAX: usize = 131_072;

    // ---- exact boundary: a real Frame::Ping padded to exactly the ceiling ----
    let base_len = serde_json::to_string(&Frame::Ping {
        protocol_version: PROTOCOL_VERSION,
        nonce: String::new(),
    })
    .expect("ping serializes")
    .len();
    assert!(WEBSOCKET_FRAME_BYTES_MAX >= base_len);
    let exact_ping = Frame::Ping {
        protocol_version: PROTOCOL_VERSION,
        nonce: "a".repeat(WEBSOCKET_FRAME_BYTES_MAX - base_len),
    };
    let exact_len = serde_json::to_string(&exact_ping).expect("ping serializes").len();
    assert_eq!(exact_len, WEBSOCKET_FRAME_BYTES_MAX);
    send_frame(&mut ws, &exact_ping).await;
    let pong = recv_frame(&mut ws).await;
    assert!(
        matches!(pong, Frame::Pong { .. }),
        "an exactly-at-ceiling frame must be processed normally, got {pong:?}"
    );

    let dispatch_before_plus_one = count_event_dispatch(&state, document_id).await;

    // ---- plus one: an arbitrary 131,073-byte text message, rejected on length alone ----
    send_raw_text(&mut ws, "a".repeat(WEBSOCKET_FRAME_BYTES_MAX + 1)).await;
    // The scope-native upgrade caps the WebSocket message size at the same ceiling, so the
    // transport itself ends the connection of a client that exceeds it: nothing is processed.
    let ended = tokio::time::timeout(Duration::from_secs(30), ws.next())
        .await
        .expect("the connection ends before the timeout");
    assert!(
        matches!(ended, None | Some(Err(_) | Ok(TMessage::Close(_)))),
        "an over-ceiling frame must end the connection, got {ended:?}"
    );

    assert_eq!(
        read_head_seq(&state, document_id).await,
        head_seq_before,
        "an over-ceiling frame must never advance the document head"
    );
    assert_eq!(
        count_event_dispatch(&state, document_id).await,
        dispatch_before_plus_one,
        "an over-ceiling frame must never produce a new event_dispatch row"
    );

    scratch.drop_self().await;
}

/// `presence_payload_bytes_max` (8,192 bytes): checked in `handle_client_frame`'s
/// `Frame::Presence` arm before the payload ever reaches `SessionRegistry::upsert_presence`.
/// Proven with a real presence payload whose JSON-encoded length is exactly the ceiling
/// (accepted and rebroadcast) and one byte over it (rejected).
///
/// Two connections are needed, not one: `handle_client_frame`'s `Ok(())` arm broadcasts
/// the accepted presence with `exclude: Some(session_id)` (`registry.rs`'s own doc
/// comment on `broadcast`), i.e. the *sender* never sees its own accepted presence echoed
/// back to itself -- only a `limit_exceeded` rejection is ever sent directly to the
/// sender's own socket. `sender` proves the accept case indirectly too: reaching the
/// plus-one send at all (rather than the connection having been dropped) already shows
/// the exact-boundary send did not error out, but `observer` receiving the real broadcast
/// is the actual proof the payload was accepted and stored.
#[tokio::test]
async fn presence_payload_bytes_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("presence-bytes");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let (mut sender, head_seq_before) = open_session(
        addr,
        &issue_ticket(addr, &token, object_id, document_id, "presence-bytes-sender").await,
        "presence-bytes-sender",
        document_id,
    )
    .await;
    let (mut observer, _) = open_session(
        addr,
        &issue_ticket(addr, &token, object_id, document_id, "presence-bytes-observer").await,
        "presence-bytes-observer",
        document_id,
    )
    .await;

    const PRESENCE_PAYLOAD_BYTES_MAX: usize = 8_192;

    // `encoded_payload = serde_json::to_vec(&payload)` in `handle_client_frame` re-encodes
    // just the `payload` value on its own (not the whole `Frame::Presence` envelope), so
    // the padding target is the payload's own encoded length, not the frame's.
    let session_id = Uuid::new_v4();
    let payload_of_len = |len: usize| {
        let base = serde_json::to_vec(&serde_json::json!({"cursor": ""}))
            .expect("payload serializes")
            .len();
        assert!(len >= base);
        serde_json::json!({"cursor": "a".repeat(len - base)})
    };
    let exact_payload = payload_of_len(PRESENCE_PAYLOAD_BYTES_MAX);
    assert_eq!(
        serde_json::to_vec(&exact_payload).expect("payload serializes").len(),
        PRESENCE_PAYLOAD_BYTES_MAX
    );

    send_frame(
        &mut sender,
        &Frame::Presence {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            session_id,
            payload: exact_payload.clone(),
            ttl_seconds: None,
            actor: None,
        },
    )
    .await;
    let echoed = recv_frame(&mut observer).await;
    let Frame::Presence { payload, .. } = echoed else {
        panic!("an exactly-at-ceiling presence must be accepted and broadcast to peers, got {echoed:?}");
    };
    assert_eq!(payload, exact_payload);

    let dispatch_before_plus_one = count_event_dispatch(&state, document_id).await;

    // ---- plus one: one byte over the ceiling, rejected straight back to the sender ----
    let plus_one_payload = payload_of_len(PRESENCE_PAYLOAD_BYTES_MAX + 1);
    send_frame(
        &mut sender,
        &Frame::Presence {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            session_id,
            payload: plus_one_payload,
            ttl_seconds: None,
            actor: None,
        },
    )
    .await;
    let rejected = recv_frame(&mut sender).await;
    let Frame::Rejected { code, details, .. } = rejected else {
        panic!("expected a rejected frame, got {rejected:?}");
    };
    assert_eq!(code, RejectedCode::LimitExceeded);
    let details = details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "presence_payload_bytes");
    assert_eq!(details["limit"], PRESENCE_PAYLOAD_BYTES_MAX as u64);
    assert_eq!(details["observed"], (PRESENCE_PAYLOAD_BYTES_MAX + 1) as u64);

    assert_eq!(
        read_head_seq(&state, document_id).await,
        head_seq_before,
        "presence traffic must never touch the document head"
    );
    assert_eq!(
        count_event_dispatch(&state, document_id).await,
        dispatch_before_plus_one,
        "a rejected presence payload must never produce a new event_dispatch row"
    );

    scratch.drop_self().await;
}

/// `presence_ttl_seconds_max` (30): checked in `handle_client_frame`'s `Frame::Presence`
/// arm, right after the payload-bytes gate. Proven with `ttl_seconds=30` (accepted and
/// broadcast to a peer with the exact ttl echoed back) and `ttl_seconds=31` (rejected
/// `limit_kind=presence_ttl_seconds`, straight back to the sender). Two connections for
/// the same reason as the `presence_payload_bytes` test above: an accepted presence is
/// broadcast excluding its own sender.
#[tokio::test]
async fn presence_ttl_seconds_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("presence-ttl");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let (mut sender, head_seq_before) = open_session(
        addr,
        &issue_ticket(addr, &token, object_id, document_id, "presence-ttl-sender").await,
        "presence-ttl-sender",
        document_id,
    )
    .await;
    let (mut observer, _) = open_session(
        addr,
        &issue_ticket(addr, &token, object_id, document_id, "presence-ttl-observer").await,
        "presence-ttl-observer",
        document_id,
    )
    .await;

    const PRESENCE_TTL_SECONDS_MAX: u32 = 30;
    let session_id = Uuid::new_v4();
    let payload = serde_json::json!({"cursor": "boundary"});

    send_frame(
        &mut sender,
        &Frame::Presence {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            session_id,
            payload: payload.clone(),
            ttl_seconds: Some(PRESENCE_TTL_SECONDS_MAX),
            actor: None,
        },
    )
    .await;
    let echoed = recv_frame(&mut observer).await;
    let Frame::Presence { ttl_seconds, .. } = echoed else {
        panic!("a ttl_seconds exactly at the ceiling must be accepted and broadcast to peers, got {echoed:?}");
    };
    assert_eq!(ttl_seconds, Some(PRESENCE_TTL_SECONDS_MAX));

    let dispatch_before_plus_one = count_event_dispatch(&state, document_id).await;

    send_frame(
        &mut sender,
        &Frame::Presence {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            session_id,
            payload,
            ttl_seconds: Some(PRESENCE_TTL_SECONDS_MAX + 1),
            actor: None,
        },
    )
    .await;
    let rejected = recv_frame(&mut sender).await;
    let Frame::Rejected { code, details, .. } = rejected else {
        panic!("expected a rejected frame, got {rejected:?}");
    };
    assert_eq!(code, RejectedCode::LimitExceeded);
    let details = details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "presence_ttl_seconds");
    assert_eq!(details["limit"], u64::from(PRESENCE_TTL_SECONDS_MAX));
    assert_eq!(details["observed"], u64::from(PRESENCE_TTL_SECONDS_MAX + 1));

    assert_eq!(
        read_head_seq(&state, document_id).await,
        head_seq_before,
        "presence traffic must never touch the document head"
    );
    assert_eq!(
        count_event_dispatch(&state, document_id).await,
        dispatch_before_plus_one,
        "a rejected presence ttl must never produce a new event_dispatch row"
    );

    scratch.drop_self().await;
}

/// `open_documents_per_connection_max`'s structural guarantee (`session.rs`'s
/// `is_reopen_attempt`), proven end to end rather than only against the pure classifier: a
/// real connection that already completed its handshake sends a second `open` for the
/// *same* document over the same socket. It must be rejected `invalid_update` (never
/// treated as opening a second document), the connection must stay open (a still-usable
/// `ping`/`pong` round trip proves it), and neither the document head nor `event_dispatch`
/// may advance.
#[tokio::test]
async fn open_documents_per_connection_rejects_a_client_reopen_over_a_real_connection() {
    let scratch = scratch_or_skip!("reopen-attempt");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "reopen-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    let dispatch_before = count_event_dispatch(&state, document_id).await;

    send_frame(
        &mut ws,
        &Frame::Open {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            known_seq: None,
            known_frontier: None,
        },
    )
    .await;
    let rejected = recv_frame(&mut ws).await;
    let Frame::Rejected { code, .. } = rejected else {
        panic!("expected a rejected frame for a steady-state reopen, got {rejected:?}");
    };
    assert_eq!(
        code,
        RejectedCode::InvalidUpdate,
        "a second open on an already-open connection must never be treated as opening a document"
    );

    assert_eq!(
        read_head_seq(&state, document_id).await,
        head_seq_before,
        "a rejected reopen attempt must never advance the document head"
    );
    assert_eq!(
        count_event_dispatch(&state, document_id).await,
        dispatch_before,
        "a rejected reopen attempt must never produce a new event_dispatch row"
    );

    // The connection itself must stay open (`invalid_update` never closes at steady state)
    // -- proven with a real ping/pong round trip after the rejection.
    send_frame(
        &mut ws,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: "still-open".to_string(),
        },
    )
    .await;
    let pong = recv_frame(&mut ws).await;
    assert!(
        matches!(pong, Frame::Pong { .. }),
        "the connection must remain usable after a rejected reopen, got {pong:?}"
    );

    scratch.drop_self().await;
}

/// `open_documents` (`open_documents_per_connection_max` = 8), on the wire.
///
/// The reopen test above proves the *structural* guarantee (a second `open` never opens a
/// second document); this proves the counted ceiling `handle_client_frame` maintains on
/// top of it, which is the only thing that makes the `open_documents` `limit_kind`
/// observable at all. The handshake itself is attempt 1, so reopens 2..=8 are each refused
/// `invalid_update` and the 8th reopen (attempt 9, the first past the ceiling) is refused
/// `limit_exceeded` carrying the frozen `limit_kind`/`limit`/`observed`.
#[tokio::test]
async fn open_documents_ceiling_is_observable_as_limit_exceeded_on_the_ninth_attempt() {
    let scratch = scratch_or_skip!("open-documents-kind");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "open-documents-kind-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;
    let dispatch_before = count_event_dispatch(&state, document_id).await;

    const OPEN_DOCUMENTS_PER_CONNECTION_MAX: u64 = 8;
    let reopen = Frame::Open {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        known_seq: None,
        known_frontier: None,
    };

    // Attempts 2..=OPEN_DOCUMENTS_PER_CONNECTION_MAX: still within the ceiling.
    for attempt in 2..=OPEN_DOCUMENTS_PER_CONNECTION_MAX {
        send_frame(&mut ws, &reopen).await;
        let rejected = recv_frame(&mut ws).await;
        let Frame::Rejected { code, .. } = rejected else {
            panic!("attempt {attempt} must be rejected, got {rejected:?}");
        };
        assert_eq!(
            code,
            RejectedCode::InvalidUpdate,
            "attempt {attempt} is within the ceiling and must stay invalid_update"
        );
    }

    // Attempt OPEN_DOCUMENTS_PER_CONNECTION_MAX + 1: the first past the ceiling.
    send_frame(&mut ws, &reopen).await;
    let rejected = recv_frame(&mut ws).await;
    let Frame::Rejected { code, details, .. } = rejected else {
        panic!("the ninth attempt must be rejected, got {rejected:?}");
    };
    assert_eq!(code, RejectedCode::LimitExceeded);
    let details = details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "open_documents");
    assert_eq!(details["limit"], OPEN_DOCUMENTS_PER_CONNECTION_MAX);
    assert_eq!(details["observed"], OPEN_DOCUMENTS_PER_CONNECTION_MAX + 1);

    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_before);

    scratch.drop_self().await;
}

/// `frame_rate` (`frames_per_connection_per_second` = 30, burst 60), on the wire.
///
/// The bucket starts full (`RateLimiter::new`), so the rejection cannot land before frame
/// 61; local round trips are far faster than the 30 tokens/second refill, so it also
/// cannot be pushed out indefinitely. Both bounds are asserted rather than assuming an
/// exact frame number, which would depend on how much wall time the round trips consume.
/// A single exceeded window never closes the connection (the close needs 3 consecutive
/// exceeded 1-second windows), and a `ping`/`pong` after the rejection proves it.
#[tokio::test]
async fn frame_rate_ceiling_is_observable_as_limit_exceeded_without_closing_the_connection() {
    let scratch = scratch_or_skip!("frame-rate-kind");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "frame-rate-kind-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;
    let dispatch_before = count_event_dispatch(&state, document_id).await;

    const FRAMES_PER_CONNECTION_PER_SECOND: u64 = 30;
    const FRAME_BURST_MAX: u64 = 60;
    // Enough headroom that even a slow machine refilling tokens the whole time still runs
    // out, without being unbounded.
    const MAX_PINGS: u64 = 400;

    let mut admitted = 0u64;
    let mut rejection_details = None;
    for n in 0..MAX_PINGS {
        send_frame(
            &mut ws,
            &Frame::Ping {
                protocol_version: PROTOCOL_VERSION,
                nonce: format!("flood-{n}"),
            },
        )
        .await;
        match recv_frame(&mut ws).await {
            Frame::Pong { .. } => admitted += 1,
            Frame::Rejected { code, details, .. } => {
                assert_eq!(code, RejectedCode::LimitExceeded);
                rejection_details = Some(details.expect("a limit_exceeded rejection must carry details"));
                break;
            }
            other => panic!("unexpected frame while flooding: {other:?}"),
        }
    }

    let details = rejection_details.expect("flooding well past the burst must produce a frame_rate rejection");
    assert_eq!(details["limit_kind"], "frame_rate");
    assert_eq!(details["limit"], FRAMES_PER_CONNECTION_PER_SECOND);
    assert_eq!(
        details["retry_after_ms"], 1_000,
        "a rate rejection must tell the caller when to retry (`limits-v1.md`: rate/connection/queue 可按 retry_after_ms 重试)"
    );
    assert!(
        admitted >= FRAME_BURST_MAX,
        "the burst capacity must be honored before the first rejection: only {admitted} frames were admitted"
    );

    // A single exceeded window must not close the connection.
    send_frame(
        &mut ws,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: "still-open".to_string(),
        },
    )
    .await;
    let after = recv_frame(&mut ws).await;
    assert!(
        matches!(after, Frame::Pong { .. } | Frame::Rejected { .. }),
        "the connection must stay open after one exceeded rate window, got {after:?}"
    );

    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_before);

    scratch.drop_self().await;
}

/// `update_rate` (`updates_per_connection_per_second` = 10, burst 20), on the wire.
///
/// The update frames deliberately name a *different* `document_id` than the one this
/// connection is scoped to: `handle_client_frame`'s `Frame::Update` arm rejects that
/// `invalid_update` before any decode, hydrate, or write happens, so this test exercises
/// the update-rate bucket (which `run`'s read loop charges *before* dispatching the frame
/// at all) without submitting real CRDT work. The distinct rejection codes are what tell
/// the two apart: `invalid_update` while tokens remain, `limit_exceeded`/`update_rate`
/// once they are gone.
#[tokio::test]
async fn update_rate_ceiling_is_observable_as_limit_exceeded_separately_from_the_frame_rate() {
    let scratch = scratch_or_skip!("update-rate-kind");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "update-rate-kind-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;
    let dispatch_before = count_event_dispatch(&state, document_id).await;

    const UPDATES_PER_CONNECTION_PER_SECOND: u64 = 10;
    const UPDATE_BURST_MAX: u64 = 20;
    // Must stay under the 60-frame burst so this can only ever trip `update_rate`.
    const MAX_UPDATES: u64 = 55;

    let mut admitted = 0u64;
    let mut rejection_details = None;
    for n in 0..MAX_UPDATES {
        send_frame(
            &mut ws,
            &Frame::Update {
                protocol_version: PROTOCOL_VERSION,
                document_id: Uuid::new_v4(),
                update_id: Uuid::new_v4(),
                base_frontier: String::new(),
                bytes: String::new(),
                idempotency_key: None,
                origin: format!("update-flood-{n}"),
                message: None,
            },
        )
        .await;
        let Frame::Rejected { code, details, .. } = recv_frame(&mut ws).await else {
            panic!("every frame in this flood must be rejected");
        };
        match code {
            RejectedCode::InvalidUpdate => admitted += 1,
            RejectedCode::LimitExceeded => {
                rejection_details = Some(details.expect("a limit_exceeded rejection must carry details"));
                break;
            }
            other => panic!("unexpected rejection code while flooding updates: {other:?}"),
        }
    }

    let details = rejection_details.expect("flooding well past the update burst must produce an update_rate rejection");
    assert_eq!(details["limit_kind"], "update_rate");
    assert_eq!(details["limit"], UPDATES_PER_CONNECTION_PER_SECOND);
    assert_eq!(details["retry_after_ms"], 1_000);
    assert!(
        admitted >= UPDATE_BURST_MAX,
        "the update burst capacity must be honored before the first rejection: only {admitted} were admitted"
    );

    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_before);

    scratch.drop_self().await;
}

/// `user_connections` (`connections_per_user_max` = 16), on the wire and end to end.
///
/// Sixteen real, simultaneously-open WebSocket sessions for one freshly-created user
/// exhaust that user's slot budget in the process-wide session registry; the seventeenth
/// handshake must be refused with the structured `limit_exceeded` frame and then closed at
/// 4408. A fresh `user_id`/`workspace_id`/`document_id` per run is what keeps this from
/// interacting with any other test sharing that registry -- the per-user ceiling is
/// counted per `user_id`, and 17 sessions stay far below the 100-per-document and
/// 500-per-workspace ceilings this same registration path also checks.
#[tokio::test]
async fn user_connections_ceiling_refuses_the_seventeenth_session_with_the_frozen_limit_kind() {
    let scratch = scratch_or_skip!("user-connections-kind");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    const CONNECTIONS_PER_USER_MAX: u64 = 16;

    // Held open for the whole test: dropping any of them would free a slot.
    let mut open_sessions = Vec::new();
    for n in 0..CONNECTIONS_PER_USER_MAX {
        let client_id = format!("user-connections-{n}");
        let ticket = issue_ticket(addr, &token, object_id, document_id, &client_id).await;
        let (ws, _) = open_session(addr, &ticket, &client_id, document_id).await;
        open_sessions.push(ws);
    }

    // The seventeenth completes `hello`/`open`, but must be refused before any snapshot:
    // authorization and the connection slot are now reserved before document content is
    // sent, closing the stale-open disclosure window.
    let client_id = "user-connections-overflow";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, _) = handshake(addr, &ticket, client_id, document_id, None, None).await;

    let rejected = recv_frame(&mut ws).await;
    let Frame::Rejected { code, details, .. } = rejected else {
        panic!("the seventeenth session must be refused, got {rejected:?}");
    };
    assert_eq!(code, RejectedCode::LimitExceeded);
    let details = details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "user_connections");
    assert_eq!(details["limit"], CONNECTIONS_PER_USER_MAX);
    assert_eq!(details["retry_after_ms"], 5_000);
    assert!(
        details.get("observed").is_none(),
        "`observed` must stay absent: limits-v1.md forbids reporting other connections back to the caller"
    );

    let close_message = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("close arrives")
        .expect("stream carries close")
        .expect("close is not a transport error");
    let TMessage::Close(Some(close)) = close_message else {
        panic!("expected a close frame, got {close_message:?}");
    };
    assert_eq!(
        u16::from(close.code),
        4408,
        "a refused connection ceiling closes at the frozen limit_exceeded close code"
    );

    drop(open_sessions);
    scratch.drop_self().await;
}

// -----------------------------------------------------------------------------------
// WP-16 (v0.5 session extension) helpers: presence fan-out, outbound-order injection,
// reconnect resume, ack frontier, and the 10-client round-trip budget.
// -----------------------------------------------------------------------------------

/// Drives `hello` + `open` and stops there, handing back the stream and the
/// server-assigned `session_id` (from the `hello` reply) without consuming whatever the
/// server answers `open` with -- a resuming `open` answers with `ack` + replay, a fresh
/// one with `snapshot`, and several tests below assert exactly which.
async fn handshake(
    addr: SocketAddr,
    ticket: &str,
    client_id: &str,
    document_id: Uuid,
    known_seq: Option<i64>,
    known_frontier: Option<String>,
) -> (WsStream, Uuid) {
    let mut ws = connect(addr, ticket, client_id).await;
    send_frame(
        &mut ws,
        &Frame::Hello {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![],
            client_id: wire_client(client_id),
            session_id: Uuid::new_v4(),
        },
    )
    .await;
    let hello_reply = recv_frame(&mut ws).await;
    let Frame::Hello { session_id, .. } = hello_reply else {
        panic!("expected a hello reply, got {hello_reply:?}");
    };
    send_frame(
        &mut ws,
        &Frame::Open {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            known_seq,
            known_frontier,
        },
    )
    .await;
    (ws, session_id)
}

/// [`open_session`] plus the server-assigned `session_id` and the snapshot's
/// `head_frontier` -- everything a test needs to address this subscription in the
/// process-global registry and to reconnect against it later.
async fn open_session_full(
    addr: SocketAddr,
    ticket: &str,
    client_id: &str,
    document_id: Uuid,
) -> (WsStream, i64, String, Uuid) {
    let (mut ws, session_id) = handshake(addr, ticket, client_id, document_id, None, None).await;
    let snapshot_frame = recv_frame(&mut ws).await;
    let Frame::Snapshot {
        head_seq,
        head_frontier,
        ..
    } = snapshot_frame
    else {
        panic!("expected a snapshot frame, got {snapshot_frame:?}");
    };
    (ws, head_seq, head_frontier, session_id)
}

/// A `ping`/`pong` round trip: the server's steady-state loop handles inbound frames
/// strictly in arrival order, so a `pong` coming back proves every frame sent before the
/// `ping` has already been fully processed. Used instead of sleeping, so the presence
/// assertions below are deterministic rather than timing-dependent.
async fn sync(ws: &mut WsStream) {
    let nonce = Uuid::new_v4().to_string();
    send_frame(
        ws,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: nonce.clone(),
        },
    )
    .await;
    let reply = recv_frame(ws).await;
    let Frame::Pong { nonce: echoed, .. } = reply else {
        panic!("expected a pong, got {reply:?}");
    };
    assert_eq!(echoed, nonce);
}

fn presence_frame(document_id: Uuid, cursor: i64, ttl_seconds: Option<u32>) -> Frame {
    Frame::Presence {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        // Ignored by the server: the entry key is `(document_id, server-assigned
        // session_id)`, never a client-supplied one.
        session_id: Uuid::new_v4(),
        payload: serde_json::json!({"cursor": cursor}),
        ttl_seconds,
        actor: None,
    }
}

fn live_registry() -> &'static crate::flow::collab::registry::SessionRegistry {
    &crate::flow::collab::runtime::runtime().registry
}

async fn count_collab_updates(state: &AppState, document_id: Uuid) -> i64 {
    #[derive(sea_orm::FromQueryResult)]
    struct Row {
        n: i64,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM collab_updates WHERE document_id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("count query runs")
    .expect("count query returns a row")
    .n
}

/// Commits `count` real updates through the production write path but against a
/// **local** [`crate::flow::collab::registry::SessionRegistry`], so none of them reach the
/// live sessions this module's tests have open. That is what makes the outbound-order and
/// resume tests deterministic: the rows exist in `collab_updates` (so backfill/replay can
/// find them) while the connected client provably has not been told about them yet.
async fn commit_updates_offline(
    state: &AppState,
    document_id: Uuid,
    workspace_id: Uuid,
    actor_id: Uuid,
    count: usize,
) -> Vec<crate::flow::collab::write::Accepted> {
    use collab_core::{CollabEngine, LoroCollabEngine};
    #[derive(sea_orm::FromQueryResult)]
    struct SnapshotRow {
        snapshot: Vec<u8>,
    }
    let snapshot_row = SnapshotRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("query runs")
    .expect("row exists");
    let mut engine = LoroCollabEngine::load(&snapshot_row.snapshot).expect("loads");

    let cache = crate::flow::collab::cache::WarmCache::new();
    let coordinator = crate::flow::collab::coordinator::DocumentCoordinator::new();
    let registry = crate::flow::collab::registry::SessionRegistry::new();
    let advancer = crate::flow::collab::snapshot::SnapshotAdvancer::new();

    let mut committed = Vec::with_capacity(count);
    for i in 0..count {
        let base_frontier = engine.frontier();
        engine
            .set_title(&format!("wp16-offline-{i}-{}", Uuid::new_v4()))
            .expect("set_title succeeds");
        let bytes = engine.export_from(&base_frontier).expect("export succeeds");
        let checked_epoch = crate::flow::collab::authz::read_epoch(&state.db, workspace_id)
            .await
            .expect("epoch reads");
        let outcome = crate::flow::collab::write::accept_update(
            &state.db,
            &cache,
            &coordinator,
            &registry,
            &advancer,
            10,
            None,
            crate::flow::collab::write::UpdateRequest {
                rebase_policy: crate::flow::collab::write::RebasePolicy::None,
                origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                    crate::flow::event_origin::EventSurface::Rest,
                ),
                document_id,
                update_id: Uuid::new_v4(),
                bytes,
                idempotency_key: None,
                event_idempotency_key: None,
                origin_client_id: Some("wp16-offline".to_string()),
                message: None,
                actor_id,
                actor_is_bot: false,
                workspace_id,
                checked_epoch,
                expected_frontier: None,
            },
        )
        .await
        .expect("accept_update does not hit a hard database error");
        let crate::flow::collab::write::AcceptOutcome::Accepted(accepted) = outcome else {
            panic!("expected Accepted for offline commit {i}");
        };
        committed.push(accepted);
    }
    committed
}

fn encode_b64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Builds two valid CRDT deltas from the exact same canonical base. The returned order is
/// their generation order; tests deliberately send them in the opposite order so inbound
/// reordering is exercised independently of the outbound accepted sequencer.
async fn concurrent_update_frames(state: &AppState, document_id: Uuid) -> [Frame; 2] {
    use collab_core::{CollabEngine, LoroCollabEngine};

    #[derive(sea_orm::FromQueryResult)]
    struct SnapshotRow {
        snapshot: Vec<u8>,
    }

    let row = SnapshotRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("snapshot query runs")
    .expect("document row exists");

    let make = |label: &str| {
        let mut engine = LoroCollabEngine::load(&row.snapshot).expect("snapshot loads");
        let base = engine.frontier();
        engine
            .set_title(&format!("inbound-reorder-{label}-{}", Uuid::new_v4()))
            .expect("set_title succeeds");
        let bytes = engine.export_from(&base).expect("delta exports");
        Frame::Update {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            update_id: Uuid::new_v4(),
            base_frontier: crate::flow::projection::encode_frontier(&base),
            bytes: encode_b64(&bytes),
            idempotency_key: None,
            origin: format!("inbound-reorder-{label}"),
            message: None,
        }
    };

    [make("generated-first"), make("generated-second")]
}

fn accepted_frame_for(document_id: Uuid, accepted: &crate::flow::collab::write::Accepted) -> Frame {
    Frame::Accepted {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: accepted.update_id,
        head_seq: accepted.head_seq,
        head_frontier: encode_b64(&accepted.head_frontier),
        projection_seq: accepted.projection_seq,
        event_id: accepted.event_id,
    }
}

/// `versions/v0.5-collaboration.md`: "显示其他用户 cursor/selection". A `presence` frame must
/// reach every *other* session on the document and never echo back to its sender
/// (`SessionRegistry::broadcast`'s `exclude`), and a session joining afterwards must be
/// handed the peers already present rather than waiting up to a full
/// `presence_ttl_seconds_max` for their next refresh.
#[tokio::test]
async fn presence_fans_out_to_every_peer_and_never_echoes_to_its_sender() {
    let scratch = scratch_or_skip!("presence-fanout");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket_a = issue_ticket(addr, &token, object_id, document_id, "fanout-a").await;
    let (mut a, _, _, a_session) = open_session_full(addr, &ticket_a, "fanout-a", document_id).await;
    let ticket_b = issue_ticket(addr, &token, object_id, document_id, "fanout-b").await;
    let (mut b, _, _, _) = open_session_full(addr, &ticket_b, "fanout-b", document_id).await;
    let ticket_c = issue_ticket(addr, &token, object_id, document_id, "fanout-c").await;
    let (mut c, _, _, _) = open_session_full(addr, &ticket_c, "fanout-c", document_id).await;

    send_frame(&mut a, &presence_frame(document_id, 7, None)).await;

    for (label, peer) in [("b", &mut b), ("c", &mut c)] {
        let received = recv_frame(peer).await;
        let Frame::Presence {
            session_id,
            payload,
            ttl_seconds,
            ..
        } = received
        else {
            panic!("peer {label} must receive the presence frame, got {received:?}");
        };
        assert_eq!(session_id, a_session, "presence must carry the *server* session id");
        assert_eq!(payload["cursor"], 7);
        assert_eq!(
            ttl_seconds,
            Some(crate::flow::collab::limits::PRESENCE_TTL_SECONDS_DEFAULT),
            "an omitted ttl_seconds is filled in with the contract default"
        );
    }

    // The sender must not have been sent its own presence back. Proven without sleeping:
    // the server processes this connection's inbound frames in order, so if a presence
    // echo had been queued for `a` it would necessarily be delivered before the `pong`.
    sync(&mut a).await;

    // A session joining now is handed the presence already on the document.
    let ticket_d = issue_ticket(addr, &token, object_id, document_id, "fanout-d").await;
    let (mut d, d_session) = handshake(addr, &ticket_d, "fanout-d", document_id, None, None).await;
    assert!(matches!(recv_frame(&mut d).await, Frame::Snapshot { .. }));
    // A trailing `ping` bounds the wait: the join snapshot is written to the socket before
    // the steady-state loop reads anything, so if it were missing the next frame would be
    // this `pong` -- named by the assertion below instead of surfacing as a timeout.
    send_frame(
        &mut d,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: "join-presence".to_string(),
        },
    )
    .await;
    let joined = recv_frame(&mut d).await;
    let Frame::Presence {
        session_id, payload, ..
    } = joined
    else {
        panic!("a joining session must be handed the document's live presence, got {joined:?}");
    };
    assert_eq!(session_id, a_session);
    assert_ne!(session_id, d_session);
    assert_eq!(payload["cursor"], 7);

    scratch.drop_self().await;
}

/// The next text message on `ws` as raw JSON, so the assertion reads the wire shape
/// rather than whatever `Frame` deserializes.
async fn recv_raw_presence(ws: &mut WsStream) -> serde_json::Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a frame arrives before the timeout")
            .expect("the stream is not closed")
            .expect("the frame is not a transport error");
        if let TMessage::Text(text) = message {
            let value: serde_json::Value = serde_json::from_str(text.as_str()).expect("frame is JSON");
            if value["type"] == "presence" {
                return value;
            }
        }
    }
}

/// `collab-protocol-v1.md` (2026-10-10): a fanned-out `presence` frame carries
/// `actor:{user_id}` filled in by the server from the sending connection's session, never
/// from the payload. A member whose payload (and even a forged frame-level `actor`) claims to
/// be the owner is still reported as itself, both to live peers and in the join snapshot.
#[tokio::test]
async fn presence_fan_out_names_the_sessions_real_user_as_actor() {
    let scratch = scratch_or_skip!("presence-actor");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let member_id = collab_member(&state, workspace_id).await;
    let addr = spawn_server(state.clone()).await;

    let owner_ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "actor-owner").await;
    let (mut owner, _, _, _) = open_session_full(addr, &owner_ticket, "actor-owner", document_id).await;
    let member_ticket = issue_ticket(addr, &jwt_for(member_id), object_id, document_id, "actor-member").await;
    let (mut member, _, _, member_session) = open_session_full(addr, &member_ticket, "actor-member", document_id).await;

    let forged = serde_json::json!({
        "type": "presence",
        "protocol_version": PROTOCOL_VERSION,
        "document_id": document_id,
        "session_id": Uuid::new_v4(),
        "actor": {"user_id": owner_id},
        "payload": {"v": 1, "user": {"userId": owner_id.to_string(), "name": "Owner", "color": "#123456"}},
    });
    send_raw_text(&mut member, forged.to_string()).await;

    let received = recv_raw_presence(&mut owner).await;
    assert_eq!(received["session_id"], serde_json::json!(member_session), "{received}");
    assert_eq!(
        received["actor"],
        serde_json::json!({"user_id": member_id}),
        "the actor is the sending session's user, not the payload's claim: {received}"
    );
    assert_eq!(
        received["payload"]["user"]["userId"],
        owner_id.to_string(),
        "the payload is relayed as is"
    );

    let joiner_ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "actor-joiner").await;
    let (mut joiner, _) = handshake(addr, &joiner_ticket, "actor-joiner", document_id, None, None).await;
    let snapshot_presence = recv_raw_presence(&mut joiner).await;
    assert_eq!(
        snapshot_presence["session_id"],
        serde_json::json!(member_session),
        "{snapshot_presence}"
    );
    assert_eq!(
        snapshot_presence["actor"],
        serde_json::json!({"user_id": member_id}),
        "the join snapshot names the same actor: {snapshot_presence}"
    );
    scratch.drop_self().await;
}

/// `limits-v1.md`: "Entry key 固定为 `(document_id,session_id)`：同 key frame 只刷新 payload/
/// expiry，不增加计数". Repeatedly reported from one session, the document must still hold
/// exactly one entry -- an append-instead-of-upsert would both inflate the count and walk
/// into `presence_entries_per_document_max`.
#[tokio::test]
async fn repeated_presence_from_one_session_refreshes_in_place_without_growing_the_count() {
    let scratch = scratch_or_skip!("presence-inplace");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "presence-inplace").await;
    let (mut ws, _, _, _) = open_session_full(addr, &ticket, "presence-inplace", document_id).await;

    // Twenty reports exceed the per-connection entry limit (8). Each synchronization
    // sends a ping too, so keep the fixture within the independent frame-rate burst.
    for cursor in 0..20i64 {
        send_frame(&mut ws, &presence_frame(document_id, cursor, Some(30))).await;
        sync(&mut ws).await;
        assert_eq!(
            live_registry().presence_count(document_id),
            1,
            "report {cursor} must refresh the one (document_id, session_id) entry in place"
        );
    }

    scratch.drop_self().await;
}

/// `versions/v0.5-collaboration.md`: presence "不写 `collab_updates`"; `collab-protocol-v1.md`:
/// "presence 永不进入 CRDT、history、event 或投递". Presence is not document content, so a
/// burst of it must leave `collab_updates`, the document head, and `event_dispatch`
/// byte-for-byte where they were.
#[tokio::test]
async fn presence_writes_neither_collab_updates_nor_the_document_head_nor_a_dispatch() {
    let scratch = scratch_or_skip!("presence-no-persist");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "presence-no-persist").await;
    let (mut ws, _, _, _) = open_session_full(addr, &ticket, "presence-no-persist", document_id).await;

    let updates_before = count_collab_updates(&state, document_id).await;
    let head_before = read_head_seq(&state, document_id).await;
    let dispatch_before = count_event_dispatch(&state, document_id).await;

    for cursor in 0..10i64 {
        send_frame(&mut ws, &presence_frame(document_id, cursor, Some(30))).await;
        sync(&mut ws).await;
    }
    assert_eq!(
        live_registry().presence_count(document_id),
        1,
        "the presence really was accepted -- otherwise the counts below prove nothing"
    );

    assert_eq!(
        count_collab_updates(&state, document_id).await,
        updates_before,
        "presence must never write a collab_updates row"
    );
    assert_eq!(
        read_head_seq(&state, document_id).await,
        head_before,
        "presence must never advance the document head"
    );
    assert_eq!(
        count_event_dispatch(&state, document_id).await,
        dispatch_before,
        "presence must never produce an event dispatch"
    );

    scratch.drop_self().await;
}

/// `limits-v1.md`: "Expiry 从服务端接受 frame 的单调时钟起算，30 秒无刷新自动删除，连接关闭或权限
/// 撤销立即删除". Both halves against the live registry: a 1-second TTL that lapses, and a
/// 30-second TTL whose entry must still vanish the moment the socket goes away.
#[tokio::test]
async fn presence_disappears_on_ttl_expiry_and_again_on_disconnect() {
    let scratch = scratch_or_skip!("presence-cleanup");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "presence-cleanup").await;
    let (mut ws, _, _, _) = open_session_full(addr, &ticket, "presence-cleanup", document_id).await;

    // ---- TTL expiry ----
    send_frame(&mut ws, &presence_frame(document_id, 1, Some(1))).await;
    sync(&mut ws).await;
    assert_eq!(live_registry().presence_count(document_id), 1);
    tokio::time::sleep(Duration::from_millis(1_400)).await;
    assert_eq!(
        live_registry().presence_count(document_id),
        0,
        "a 1-second presence TTL must have lapsed after 1.4 seconds"
    );

    // ---- disconnect ----
    send_frame(&mut ws, &presence_frame(document_id, 2, Some(30))).await;
    sync(&mut ws).await;
    assert_eq!(live_registry().presence_count(document_id), 1);
    drop(ws);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if live_registry().presence_count(document_id) == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a 30-second presence entry must be removed by the disconnect, not left to expire"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    scratch.drop_self().await;
}

/// `collab-protocol-v1.md` "accepted 出站顺序", injected directly at the boundary the
/// sequencer guards (`SessionRegistry::broadcast`, the one path every outbound `accepted`
/// takes): a repeat of an already-forwarded seq is dropped, and a notice that skips a seq
/// is held back until the missing row has been backfilled from `collab_updates` and sent
/// first. The commits are made against a *local* registry so the live session provably has
/// not seen them, which is what lets the injection order be chosen freely.
#[tokio::test]
async fn outbound_duplicates_are_dropped_and_a_gap_is_backfilled_in_strict_seq_order() {
    let scratch = scratch_or_skip!("egress-dup-gap");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "egress-dup-gap").await;
    let (mut ws, head_seq, _, _) = open_session_full(addr, &ticket, "egress-dup-gap", document_id).await;

    let committed = commit_updates_offline(&state, document_id, workspace_id, owner_id, 3).await;
    assert_eq!(committed[0].head_seq, head_seq + 1);
    assert_eq!(committed[2].head_seq, head_seq + 3);

    let registry = live_registry();

    // ---- in order ----
    registry.broadcast(document_id, &accepted_frame_for(document_id, &committed[0]), None);
    let first = recv_frame(&mut ws).await;
    let Frame::Accepted { head_seq: got_seq, .. } = first else {
        panic!("expected the in-order accepted, got {first:?}");
    };
    assert_eq!(got_seq, head_seq + 1);

    // ---- duplicate: the identical notice again, then a marker that must arrive next ----
    registry.broadcast(document_id, &accepted_frame_for(document_id, &committed[0]), None);
    let marker = Frame::Presence {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        session_id: Uuid::new_v4(),
        payload: serde_json::json!({"marker": "after-duplicate"}),
        ttl_seconds: Some(30),
        actor: None,
    };
    registry.broadcast(document_id, &marker, None);
    let after_duplicate = recv_frame(&mut ws).await;
    let Frame::Presence { payload, .. } = &after_duplicate else {
        panic!("the duplicate accepted must be dropped; the next frame must be the marker, got {after_duplicate:?}");
    };
    assert_eq!(payload["marker"], "after-duplicate");

    // ---- gap: seq head+3 arrives while head+2 has never been forwarded ----
    registry.broadcast(document_id, &accepted_frame_for(document_id, &committed[2]), None);
    let backfilled_update = recv_frame(&mut ws).await;
    let Frame::Update {
        update_id: backfilled_id,
        ..
    } = backfilled_update
    else {
        panic!("the missing seq must be backfilled as an update first, got {backfilled_update:?}");
    };
    assert_eq!(backfilled_id, committed[1].update_id);
    let backfilled_accepted = recv_frame(&mut ws).await;
    let Frame::Accepted {
        head_seq: filled_seq,
        update_id: filled_id,
        ..
    } = backfilled_accepted
    else {
        panic!("expected the backfilled accepted, got {backfilled_accepted:?}");
    };
    assert_eq!(
        filled_seq,
        head_seq + 2,
        "the gap must be filled before the notice that revealed it"
    );
    assert_eq!(filled_id, committed[1].update_id);
    let revealing = recv_frame(&mut ws).await;
    let Frame::Accepted {
        head_seq: revealing_seq,
        ..
    } = revealing
    else {
        panic!("expected the revealing accepted last, got {revealing:?}");
    };
    assert_eq!(revealing_seq, head_seq + 3);

    scratch.drop_self().await;
}

/// `collab-protocol-v1.md`: "补不齐则发送 `resync(reason="outbound_gap")`，禁止先发 `N`". A
/// notice for a seq that does not exist in `collab_updates` at all can never be backfilled,
/// so the client must be told to resync and must never be handed the notice itself -- nor
/// any later one, until it reconnects.
#[tokio::test]
async fn an_unfillable_outbound_gap_resyncs_and_never_forwards_the_revealing_notice() {
    let scratch = scratch_or_skip!("egress-unfillable");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "egress-unfillable").await;
    let (mut ws, head_seq, _, _) = open_session_full(addr, &ticket, "egress-unfillable", document_id).await;

    let registry = live_registry();
    let phantom = |seq: i64| Frame::Accepted {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: Uuid::new_v4(),
        head_seq: seq,
        head_frontier: String::new(),
        projection_seq: seq,
        event_id: Uuid::new_v4(),
    };

    registry.broadcast(document_id, &phantom(head_seq + 50), None);
    let resync = recv_frame(&mut ws).await;
    let Frame::Resync {
        reason,
        minimum_snapshot_seq,
        ..
    } = resync
    else {
        panic!("an unfillable gap must produce a resync, got {resync:?}");
    };
    assert_eq!(reason, "outbound_gap");
    assert_eq!(minimum_snapshot_seq, Some(head_seq));

    // Every later notice stays frozen behind that resync; a marker proves the connection
    // is still live and that no accepted slipped through.
    registry.broadcast(document_id, &phantom(head_seq + 51), None);
    let marker = Frame::Presence {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        session_id: Uuid::new_v4(),
        payload: serde_json::json!({"marker": "after-resync"}),
        ttl_seconds: Some(30),
        actor: None,
    };
    registry.broadcast(document_id, &marker, None);
    let after = recv_frame(&mut ws).await;
    let Frame::Presence { payload, .. } = &after else {
        panic!("no accepted may cross a pending resync, got {after:?}");
    };
    assert_eq!(payload["marker"], "after-resync");

    scratch.drop_self().await;
}

/// The collaboration suite requires inbound update reordering to be injected separately
/// from outbound accepted duplicate/reorder/gap. Two concurrent deltas are generated from
/// one base, then a controlled send order reverses them. The authoritative rows and the
/// sender's receipts must both reflect arrival order with one unique contiguous seq each.
#[tokio::test]
async fn inbound_updates_generated_from_one_base_are_accepted_in_injected_reverse_order() {
    let scratch = scratch_or_skip!("inbound-reorder");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "inbound-reorder").await;
    let (mut ws, head_seq, _, _) = open_session_full(addr, &ticket, "inbound-reorder", document_id).await;
    let generated = concurrent_update_frames(&state, document_id).await;
    let generated_ids = generated.each_ref().map(|frame| {
        let Frame::Update { update_id, .. } = frame else {
            panic!("helper only constructs updates");
        };
        *update_id
    });

    // Controlled barrier: generation is complete before either send, and a ping after each
    // accepted bounds server processing. There is no scheduler-dependent race here.
    for index in [1usize, 0usize] {
        send_frame(&mut ws, &generated[index]).await;
        let receipt = recv_frame(&mut ws).await;
        let Frame::Accepted {
            update_id,
            head_seq: accepted_seq,
            ..
        } = receipt
        else {
            panic!("a valid reordered inbound delta must be accepted, got {receipt:?}");
        };
        assert_eq!(update_id, generated_ids[index]);
        assert_eq!(accepted_seq, head_seq + if index == 1 { 1 } else { 2 });
        sync(&mut ws).await;
    }

    #[derive(sea_orm::FromQueryResult)]
    struct StoredUpdate {
        seq: i64,
        update_id: Uuid,
    }
    let stored = StoredUpdate::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT seq, update_id FROM collab_updates WHERE document_id = $1 ORDER BY seq",
        vec![document_id.into()],
    ))
    .all(&state.db)
    .await
    .expect("stored update order query runs");
    assert_eq!(stored.len(), 2, "both and only both injected deltas must persist");
    assert_eq!((stored[0].seq, stored[0].update_id), (head_seq + 1, generated_ids[1]));
    assert_eq!((stored[1].seq, stored[1].update_id), (head_seq + 2, generated_ids[0]));
    assert_eq!(read_head_seq(&state, document_id).await, head_seq + 2);

    scratch.drop_self().await;
}

/// `versions/v0.5-collaboration.md`: "reconnect resume". A client that reconnects still
/// holding the document at a seq/frontier the server can continue from receives the
/// accepted stream it missed -- confirmed by an `ack` at its own resume point -- instead of
/// a whole fresh `snapshot`.
#[tokio::test]
async fn reconnect_resume_replays_the_missed_accepted_stream_instead_of_a_snapshot() {
    let scratch = scratch_or_skip!("resume-replay");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "resume-a").await;
    let (first, head_seq, head_frontier, _) = open_session_full(addr, &ticket, "resume-a", document_id).await;
    drop(first);

    let committed = commit_updates_offline(&state, document_id, workspace_id, owner_id, 2).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "resume-b").await;
    let (mut ws, _) = handshake(
        addr,
        &ticket,
        "resume-b",
        document_id,
        Some(head_seq),
        Some(head_frontier.clone()),
    )
    .await;

    let confirmation = recv_frame(&mut ws).await;
    let Frame::Ack { seq, frontier, .. } = confirmation else {
        panic!("a resumed open must be confirmed with an ack, got {confirmation:?}");
    };
    assert_eq!(seq, head_seq);
    assert_eq!(frontier, head_frontier);

    for expected in &committed {
        let update = recv_frame(&mut ws).await;
        let Frame::Update { update_id, .. } = update else {
            panic!("expected a replayed update, got {update:?}");
        };
        assert_eq!(update_id, expected.update_id);
        let accepted = recv_frame(&mut ws).await;
        let Frame::Accepted {
            head_seq: seq,
            update_id,
            ..
        } = accepted
        else {
            panic!("expected a replayed accepted, got {accepted:?}");
        };
        assert_eq!(seq, expected.head_seq);
        assert_eq!(update_id, expected.update_id);
    }

    // The replay is complete and the subscription is live: nothing else is pending.
    sync(&mut ws).await;

    scratch.drop_self().await;
}

/// A successful resume already at the canonical head is not allowed to be silent. The
/// first observable response must be the exact confirmation ack; a trailing ping proves
/// that the empty replay produced no snapshot, update, accepted, or other extra frame.
#[tokio::test]
async fn resume_at_head_returns_exact_ack_before_an_empty_replay() {
    let scratch = scratch_or_skip!("resume-at-head-ack");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let first_ticket = issue_ticket(addr, &token, object_id, document_id, "resume-head-a").await;
    let (first, head_seq, head_frontier, _) =
        open_session_full(addr, &first_ticket, "resume-head-a", document_id).await;
    drop(first);

    let resume_ticket = issue_ticket(addr, &token, object_id, document_id, "resume-head-b").await;
    let (mut resumed, _) = handshake(
        addr,
        &resume_ticket,
        "resume-head-b",
        document_id,
        Some(head_seq),
        Some(head_frontier.clone()),
    )
    .await;
    let first_response = recv_frame(&mut resumed).await;
    let Frame::Ack {
        document_id: confirmed_document,
        seq: confirmed_seq,
        frontier: confirmed_frontier,
        ..
    } = first_response
    else {
        panic!("resume-at-head must answer first with an ack, got {first_response:?}");
    };
    assert_eq!(confirmed_document, document_id);
    assert_eq!(confirmed_seq, head_seq);
    assert_eq!(confirmed_frontier, head_frontier);
    if let Some(path) = std::env::var_os("SYLVODE_FLOW_RESUME_AT_HEAD_EVIDENCE_OUT") {
        let evidence = serde_json::json!({
            "request_position": {
                "document_id": document_id,
                "known_seq": head_seq,
                "known_frontier": head_frontier,
            },
            "first_observable_response": {
                "type": "ack",
                "document_id": confirmed_document,
                "seq": confirmed_seq,
                "frontier": confirmed_frontier,
            },
            "confirmation_exact": true,
        });
        std::fs::write(path, serde_json::to_vec_pretty(&evidence).expect("evidence serializes"))
            .expect("resume evidence writes");
    }

    sync(&mut resumed).await;
    scratch.drop_self().await;
}

/// The other half of resume: a `known_frontier` that is not the one the server recorded at
/// `known_seq` means the client's local state has diverged, so it must be rebuilt from a
/// full `snapshot` rather than have a replay applied on top of state it does not hold. The
/// same must happen for a `known_seq` beyond the canonical head.
#[tokio::test]
async fn a_resume_with_a_stale_frontier_or_an_impossible_seq_falls_back_to_a_full_snapshot() {
    let scratch = scratch_or_skip!("resume-refused");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let ticket = issue_ticket(addr, &token, object_id, document_id, "refused-a").await;
    let (first, head_seq, head_frontier, _) = open_session_full(addr, &ticket, "refused-a", document_id).await;
    drop(first);
    commit_updates_offline(&state, document_id, workspace_id, owner_id, 2).await;

    // ---- stale frontier at a perfectly valid seq ----
    let ticket = issue_ticket(addr, &token, object_id, document_id, "refused-b").await;
    let (mut ws, _) = handshake(
        addr,
        &ticket,
        "refused-b",
        document_id,
        Some(head_seq),
        Some(encode_b64(b"not-the-recorded-frontier")),
    )
    .await;
    let answer = recv_frame(&mut ws).await;
    assert!(
        matches!(answer, Frame::Snapshot { .. }),
        "a stale known_frontier must fall back to a full snapshot, got {answer:?}"
    );
    drop(ws);

    // ---- a seq no client can legitimately hold ----
    let ticket = issue_ticket(addr, &token, object_id, document_id, "refused-c").await;
    let (mut ws, _) = handshake(
        addr,
        &ticket,
        "refused-c",
        document_id,
        Some(head_seq + 1_000),
        Some(head_frontier),
    )
    .await;
    let answer = recv_frame(&mut ws).await;
    assert!(
        matches!(answer, Frame::Snapshot { .. }),
        "a known_seq past the canonical head must fall back to a full snapshot, got {answer:?}"
    );

    scratch.drop_self().await;
}

/// `collab-protocol-v1.md`'s `ack document_id, seq, frontier`. The server records the
/// acknowledged position, ignores an idempotent repeat rather than rewinding to it
/// ("`seq<=last_applied_seq` 是幂等重复，忽略但可重发 ack"), and refuses an `ack` for a seq it
/// never forwarded to this subscription.
#[tokio::test]
async fn ack_records_the_frontier_monotonically_and_refuses_a_seq_never_forwarded() {
    let scratch = scratch_or_skip!("ack-frontier");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    // One committed update before connecting, so the snapshot head is provably >= 1 and a
    // *regressing* ack (`head_seq - 1`) is expressible.
    commit_updates_offline(&state, document_id, workspace_id, owner_id, 1).await;
    let ticket = issue_ticket(addr, &token, object_id, document_id, "ack-frontier").await;
    let (mut ws, head_seq, head_frontier, session_id) =
        open_session_full(addr, &ticket, "ack-frontier", document_id).await;
    assert!(head_seq >= 1, "the fixture must leave at least one committed seq");

    let ack = |seq: i64, frontier: &str| Frame::Ack {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        seq,
        frontier: frontier.to_string(),
    };

    // ---- a seq this subscription was never sent ----
    // Followed immediately by a `ping`: the server answers inbound frames in order, so if
    // the illegal `ack` were silently accepted the next frame back would be the `pong`,
    // and the assertion below names exactly that.
    send_frame(&mut ws, &ack(head_seq + 1, "ahead")).await;
    send_frame(
        &mut ws,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: "ack-guard".to_string(),
        },
    )
    .await;
    let rejected = recv_frame(&mut ws).await;
    let Frame::Rejected { code, .. } = rejected else {
        panic!("an ack past the highest forwarded seq must be rejected, got {rejected:?}");
    };
    assert_eq!(code, RejectedCode::InvalidUpdate);
    let pong = recv_frame(&mut ws).await;
    assert!(
        matches!(pong, Frame::Pong { .. }),
        "expected the trailing pong, got {pong:?}"
    );
    assert!(
        live_registry().acked(session_id).is_none(),
        "a refused ack must never be recorded"
    );

    // ---- the snapshot head itself is ackable ----
    send_frame(&mut ws, &ack(head_seq, &head_frontier)).await;
    sync(&mut ws).await;
    let recorded = live_registry().acked(session_id).expect("the ack is recorded");
    assert_eq!(recorded.seq, head_seq);
    assert_eq!(recorded.frontier, head_frontier);

    // ---- an idempotent repeat behind it is ignored, not applied ----
    send_frame(&mut ws, &ack(head_seq - 1, "stale-replay")).await;
    sync(&mut ws).await;
    let recorded = live_registry().acked(session_id).expect("the ack is still recorded");
    assert_eq!(
        recorded.seq, head_seq,
        "a replayed older ack must never rewind the recorded frontier"
    );
    assert_eq!(recorded.frontier, head_frontier);

    scratch.drop_self().await;
}

/// A second real user on the workspace, whose `users` row these tests then delete to make
/// the write path hit a deterministic foreign-key refusal.
///
/// Why a second user rather than the workspace owner: `workspaces.created_by` references
/// `users(id)`, so deleting the owner would fail before the test could begin. Deleting a
/// plain member cascades away only that member row, which nothing in the `update` path
/// reads — a session's authorization was already resolved at `open` and is fenced from
/// there on by `authz_epoch`, which a member deletion does not move.
async fn seed_second_member(state: &AppState, workspace_id: Uuid) -> Uuid {
    let user_id = Uuid::new_v4();
    exec(
        state,
        "INSERT INTO users (id, email, password_hash, name, role, is_active) \
         VALUES ($1, $2, '!', 'test', 'user', true)",
        vec![user_id.into(), format!("{user_id}@session-live-ws.test").into()],
    )
    .await;
    exec(
        state,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'admin')",
        vec![workspace_id.into(), user_id.into()],
    )
    .await;
    user_id
}

/// Reinstates a `users` row deleted by [`delete_user`], with the same id, so a write whose
/// actor was missing can succeed on a later attempt over the same socket.
async fn restore_user(state: &AppState, user_id: Uuid) {
    exec(
        state,
        "INSERT INTO users (id, email, password_hash, name, role, is_active) \
         VALUES ($1, $2, '!', 'test', 'user', true)",
        vec![
            user_id.into(),
            format!("{user_id}@restored-session-live-ws.test").into(),
        ],
    )
    .await;
}

async fn delete_user(state: &AppState, user_id: Uuid) {
    exec(state, "DELETE FROM users WHERE id = $1", vec![user_id.into()]).await;
}

/// One real CRDT update against this document's *current* canonical snapshot, ready to be
/// put in a `Frame::Update`. Re-read per call so consecutive updates in one test are each
/// based on the head the previous one left behind.
async fn next_update_frame(state: &AppState, document_id: Uuid) -> Frame {
    use collab_core::{CollabEngine, LoroCollabEngine};
    #[derive(sea_orm::FromQueryResult)]
    struct SnapshotRow {
        snapshot: Vec<u8>,
    }
    let row = SnapshotRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("snapshot query runs")
    .expect("document row exists");
    let mut engine = LoroCollabEngine::load(&row.snapshot).expect("snapshot loads");
    let base_frontier = engine.frontier();
    engine
        .set_title(&format!("server-rejected-test-{}", Uuid::new_v4()))
        .expect("set_title succeeds");
    let bytes = engine.export_from(&base_frontier).expect("export succeeds");
    Frame::Update {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: Uuid::new_v4(),
        // Ignored by the server on this surface (`UpdateRequest::expected_frontier` is
        // `None` for WebSocket updates), but sent honestly all the same.
        base_frontier: crate::flow::projection::encode_frontier(&base_frontier),
        bytes: encode_b64(&bytes),
        idempotency_key: None,
        origin: "server-rejected-test".to_string(),
        message: None,
    }
}

/// `ADR-0018` RO-1..RO-3: `view` crosses the admission boundary but not the write
/// boundary. The same live socket must receive durable update and presence fan-out, may
/// contribute only ephemeral presence, and must reject its own document update without
/// closing or touching any persistence counter.
#[tokio::test]
async fn view_session_is_live_read_only_and_receives_update_and_presence_fanout() {
    let scratch = scratch_or_skip!("view-read-only-session");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let viewer_id = Uuid::new_v4();
    exec(
        &state,
        "INSERT INTO users (id, email, password_hash, name, role, is_active) \
         VALUES ($1, $2, '!', 'viewer', 'user', true)",
        vec![viewer_id.into(), format!("{viewer_id}@session-live-ws.test").into()],
    )
    .await;
    exec(
        &state,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
        vec![workspace_id.into(), viewer_id.into()],
    )
    .await;
    exec(
        &state,
        "UPDATE flow_workspace_settings SET default_member_level = 'view' WHERE workspace_id = $1",
        vec![workspace_id.into()],
    )
    .await;

    let addr = spawn_server(state.clone()).await;
    let viewer_ticket = issue_ticket(addr, &jwt_for(viewer_id), object_id, document_id, "readonly-viewer").await;
    let (mut viewer, _, _, viewer_session) =
        open_session_full(addr, &viewer_ticket, "readonly-viewer", document_id).await;
    let owner_ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "readonly-owner").await;
    let (mut owner, _, _, owner_session) = open_session_full(addr, &owner_ticket, "readonly-owner", document_id).await;

    let owner_update = next_update_frame(&state, document_id).await;
    let Frame::Update {
        update_id: owner_update_id,
        ..
    } = &owner_update
    else {
        panic!("next_update_frame must return update");
    };
    let owner_update_id = *owner_update_id;
    send_frame(&mut owner, &owner_update).await;
    let owner_receipt = recv_frame(&mut owner).await;
    assert!(
        matches!(owner_receipt, Frame::Accepted { update_id, .. } if update_id == owner_update_id),
        "the writable owner update must succeed: {owner_receipt:?}"
    );
    let viewer_update = recv_frame(&mut viewer).await;
    assert!(
        matches!(viewer_update, Frame::Update { update_id, .. } if update_id == owner_update_id),
        "the read-only peer must receive the durable update: {viewer_update:?}"
    );
    let viewer_receipt = recv_frame(&mut viewer).await;
    assert!(
        matches!(viewer_receipt, Frame::Accepted { update_id, .. } if update_id == owner_update_id),
        "the read-only peer must receive accepted fan-out: {viewer_receipt:?}"
    );

    send_frame(&mut owner, &presence_frame(document_id, 17, Some(30))).await;
    let owner_presence = recv_frame(&mut viewer).await;
    assert!(
        matches!(owner_presence, Frame::Presence { session_id, ref payload, .. }
            if session_id == owner_session && payload["cursor"] == 17),
        "the read-only peer must receive presence fan-out: {owner_presence:?}"
    );

    let updates_before = count_collab_updates(&state, document_id).await;
    let head_before = read_head_seq(&state, document_id).await;
    let dispatch_before = count_event_dispatch(&state, document_id).await;
    let refused_update = next_update_frame(&state, document_id).await;
    let Frame::Update {
        update_id: refused_id, ..
    } = &refused_update
    else {
        panic!("next_update_frame must return update");
    };
    let refused_id = *refused_id;
    send_frame(&mut viewer, &refused_update).await;
    let refusal = recv_frame(&mut viewer).await;
    assert!(
        matches!(refusal, Frame::Rejected {
            update_id: Some(update_id),
            code: RejectedCode::PolicyRejected,
            recoverable: false,
            write_state: WriteState::NotApplied,
            ..
        } if update_id == refused_id),
        "a view update must be a non-recoverable policy rejection: {refusal:?}"
    );
    assert_eq!(count_collab_updates(&state, document_id).await, updates_before);
    assert_eq!(read_head_seq(&state, document_id).await, head_before);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_before);
    sync(&mut viewer).await;

    send_frame(&mut viewer, &presence_frame(document_id, 29, Some(30))).await;
    let viewer_presence = recv_frame(&mut owner).await;
    assert!(
        matches!(viewer_presence, Frame::Presence { session_id, ref payload, .. }
            if session_id == viewer_session && payload["cursor"] == 29),
        "ephemeral viewer presence must still fan out: {viewer_presence:?}"
    );
    assert_eq!(count_collab_updates(&state, document_id).await, updates_before);
    assert_eq!(read_head_seq(&state, document_id).await, head_before);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_before);

    scratch.drop_self().await;
}

async fn collab_member(state: &AppState, workspace_id: Uuid) -> Uuid {
    let member_id = Uuid::new_v4();
    exec(
        state,
        "INSERT INTO users (id, email, password_hash, name, role, is_active) \
         VALUES ($1, $2, '!', 'member', 'user', true)",
        vec![member_id.into(), format!("{member_id}@session-live-ws.test").into()],
    )
    .await;
    exec(
        state,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
        vec![workspace_id.into(), member_id.into()],
    )
    .await;
    member_id
}

mod write_outcomes;
