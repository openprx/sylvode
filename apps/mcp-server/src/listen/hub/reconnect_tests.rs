//! Drive the registry through a real upstream disconnect. The stand-in waits for
//! each test to release its HTTP responses, so the interleavings are explicit.

use super::*;
use crate::client::test_api;
use crate::listen::{ListenAuth, ListenConfig, ListenHandle, ListenRegistry};
use axum::response::{IntoResponse, Response, Sse, sse::Event};
use axum::routing::{MethodRouter, get};
use axum::{Json, Router, http::StatusCode};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Wake, Waker};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;

type Requests = mpsc::Receiver<oneshot::Sender<Response>>;
type HintSender = mpsc::Sender<Result<Event, Infallible>>;

fn endpoint() -> (MethodRouter, Requests) {
    let (tx, requests) = mpsc::channel(4);
    let route = get(move || {
        let tx = tx.clone();
        async move {
            let (reply, response) = oneshot::channel();
            tx.send(reply).await.expect("fixture accepts the request");
            response.await.expect("fixture answers the request")
        }
    });
    (route, requests)
}

async fn hello(reply: oneshot::Sender<Response>) -> HintSender {
    let (frames, rx) = mpsc::channel(4);
    frames
        .send(Ok(Event::default().event("hello").data("{}")))
        .await
        .expect("open SSE");
    reply
        .send(Sse::new(ReceiverStream::new(rx)).into_response())
        .expect("waiting for hello");
    frames
}

struct Fixture {
    registry: ListenRegistry,
    client: SylvodeClient,
    authority: Arc<McpServer>,
}

impl Fixture {
    async fn start(router: Router) -> (Self, Requests) {
        let (route, requests) = endpoint();
        let router = router.route("/api/v1/bot/change-hints", route);
        let client = test_api::client(test_api::spawn(router).await.expect("start API")).expect("client");
        let authority = Arc::new(McpServer::new(client.clone(), platform::config::McpToolMode::Full));
        (
            Self {
                registry: ListenRegistry::new(ListenConfig::default()),
                client,
                authority,
            },
            requests,
        )
    }

    async fn open(&self, id: u8, params: &Value) -> ListenHandle {
        let auth = ListenAuth::Token {
            key: [4; 32],
            client: self.client.clone(),
            server: Arc::clone(&self.authority),
        };
        self.registry
            .open(auth, &json!(id), Some(params))
            .await
            .expect("open listen")
    }

    async fn open_tools(&self, hints: &mut Requests) -> (ListenHandle, HintSender) {
        let params = json!({"notifications":{"toolsListChanged":true}});
        let (mut stream, upstream) = tokio::join!(self.open(1, &params), async {
            hello(hints.recv().await.expect("first hint request")).await
        });
        let ack = stream.next_message().await.expect("ack");
        assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
        assert_eq!(ack["params"]["notifications"], params["notifications"]);
        (stream, upstream)
    }
}

#[tokio::test]
async fn mcp1_fix2_acknowledged_uri_survives_a_failed_reconnect_lookup() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (route, mut reads) = endpoint();
        let (fixture, mut hints) = Fixture::start(Router::new().route("/api/v1/ai/tasks/{id}", route)).await;
        let uri = "sylvode://tasks/0F8FAD5B-D9CB-469F-A165-70867728950E";
        let params = json!({"notifications":{"resourceSubscriptions":[uri]}});
        let allowed = || Json(json!({"code":0,"data":{}})).into_response();

        let (mut stream, first) = tokio::join!(fixture.open(1, &params), async {
            let first = hello(hints.recv().await.expect("initial hint request")).await;
            reads
                .recv()
                .await
                .expect("initial task lookup")
                .send(allowed())
                .expect("initial grant");
            first
        });
        let ack = stream.next_message().await.expect("ack");
        assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
        assert_eq!(ack["params"]["notifications"]["resourceSubscriptions"], json!([uri]));
        drop(first);
        let second = hello(hints.recv().await.expect("reconnect")).await;
        reads
            .recv()
            .await
            .expect("reconnect lookup")
            .send(StatusCode::SERVICE_UNAVAILABLE.into_response())
            .expect("temporary failure");

        let retry = tokio::select! {
            biased;
            msg = stream.next_message() => panic!("delivered before reauthorization: {msg:?}"),
            retry = reads.recv() => retry.expect("automatic retry"),
        };
        retry.send(allowed()).expect("retry grant");
        let update = stream.next_message().await.expect("catch-up on original handle");
        assert_eq!(update["method"], "notifications/resources/updated");
        assert_eq!(update["params"]["uri"], uri);

        second
            .send(Ok(Event::default().event("access_changed").data("{}")))
            .await
            .expect("access change");
        reads
            .recv()
            .await
            .expect("policy recheck")
            .send(StatusCode::NOT_FOUND.into_response())
            .expect("definitive denial");
        assert_eq!(
            stream.next_message().await.expect("completion")["result"]["resultType"],
            "complete"
        );
        assert!(stream.next_message().await.is_none());
    })
    .await
    .expect("bounded reconnect and retry");
}

#[tokio::test]
async fn mcp1_fix3_reconnect_lookup_401_completes_the_handle() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (route, mut reads) = endpoint();
        let (fixture, mut hints) = Fixture::start(Router::new().route("/api/v1/ai/tasks/{id}", route)).await;
        let uri = "sylvode://tasks/0F8FAD5B-D9CB-469F-A165-70867728950E";
        let params = json!({"notifications":{"resourceSubscriptions":[uri]}});

        let (mut stream, first) = tokio::join!(fixture.open(1, &params), async {
            let first = hello(hints.recv().await.expect("initial hint request")).await;
            reads
                .recv()
                .await
                .expect("initial task lookup")
                .send(Json(json!({"code":0,"data":{}})).into_response())
                .expect("initial grant");
            first
        });
        let ack = stream.next_message().await.expect("ack");
        assert_eq!(ack["params"]["notifications"]["resourceSubscriptions"], json!([uri]));
        drop(first);
        // The reconnected hint stream stays open: only the lookup rejects the credential.
        let _second = hello(hints.recv().await.expect("reconnect")).await;
        reads
            .recv()
            .await
            .expect("reconnect lookup")
            .send(StatusCode::UNAUTHORIZED.into_response())
            .expect("credential rejected");
        assert_eq!(
            stream.next_message().await.expect("completion")["result"]["resultType"],
            "complete"
        );
        assert!(stream.next_message().await.is_none());
        assert!(reads.try_recv().is_err(), "a rejected credential is not retried");
    })
    .await
    .expect("bounded 401 recheck");
}

/// Drain the real listen handle on another thread before the producer returns
/// from its first wake. A second publication cannot hide behind coalescing.
struct DrainOnWake {
    stream: Mutex<ListenHandle>,
    observed: Mutex<Option<Value>>,
}

fn poll_message(stream: &mut ListenHandle) -> Poll<Option<Value>> {
    pin!(stream.next_message()).poll(&mut Context::from_waker(Waker::noop()))
}

impl Wake for DrainOnWake {
    fn wake(self: Arc<Self>) {
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let message = poll_message(&mut self.stream.lock());
                let Poll::Ready(Some(message)) = message else {
                    panic!("expected a notification on wake")
                };
                *self.observed.lock() = Some(message);
            });
        });
    }
}

#[tokio::test]
async fn mcp1_fix2_one_tool_notification_per_reconnect_across_threads() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (fixture, mut hints) = Fixture::start(Router::new()).await;
        let (stream, first) = fixture.open_tools(&mut hints).await;
        let shared = Arc::clone(&stream.registration.as_ref().expect("registered").shared);
        let drain = Arc::new(DrainOnWake {
            stream: Mutex::new(stream),
            observed: Mutex::new(None),
        });
        let waker = Waker::from(Arc::clone(&drain));
        let mut changed = pin!(shared.changed());
        assert!(changed.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());

        drop(first);
        let reconnect = hints.recv().await.expect("reconnect");
        let params = json!({"notifications":{"toolsListChanged":true}});
        // The waiting opener returns only after the hub finishes publishing catch-up.
        let (_joined, _second) = tokio::join!(fixture.open(2, &params), hello(reconnect));
        assert_eq!(
            drain.observed.lock().as_ref().expect("notification")["method"],
            "notifications/tools/list_changed"
        );
        assert!(
            poll_message(&mut drain.stream.lock()).is_pending(),
            "duplicate tool notification"
        );
    })
    .await
    .expect("bounded cross-thread reconnect");
}

#[tokio::test]
async fn mcp1_fix2_waiting_opener_receives_empty_ack_on_reconnect_403() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (fixture, mut hints) = Fixture::start(Router::new()).await;
        let (mut established, first) = fixture.open_tools(&mut hints).await;
        drop(first);
        let probe = hints.recv().await.expect("reconnect request");
        let params = json!({"notifications":{"toolsListChanged":true, "resourceSubscriptions":[]}});
        let mut waiting = pin!(fixture.open(2, &params));
        assert!(
            waiting
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        probe
            .send(StatusCode::FORBIDDEN.into_response())
            .expect("403 to shared probe");
        let mut waiting = waiting.await;
        let mut cached = fixture.open(3, &params).await;
        for handle in [&mut waiting, &mut cached] {
            let ack = handle.next_message().await.expect("no-push acknowledgment");
            assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
            assert_eq!(ack["params"]["notifications"], json!({"resourceSubscriptions":[]}));
            assert_eq!(
                handle.next_message().await.expect("final result")["result"]["resultType"],
                "complete"
            );
            assert!(handle.next_message().await.is_none());
        }
        assert_eq!(
            established.next_message().await.expect("established stream ends")["result"]["resultType"],
            "complete"
        );
        assert!(hints.try_recv().is_err());
    })
    .await
    .expect("bounded 403 probe");
}
