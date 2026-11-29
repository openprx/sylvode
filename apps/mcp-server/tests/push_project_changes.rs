//! Push through the real hint trigger, API authorization and MCP listener.
#![allow(clippy::print_stderr, reason = "report a missing scratch database")]

#[path = "support/database.rs"]
mod database;

use api::{
    events::hints::{HintHub, HintLimits, HintTuning, change_hints},
    middleware::bot_auth::bot_or_user_auth_middleware,
    routes::{context::get_project_agent_policy, issue::get_issue_by_identifier},
};
use axum::{Extension, Router, middleware, routing::get};
use database::{Scratch, TEST_DATABASE_URL_ENV, exec, seed_bot, seed_project, seed_workspace, state_for};
use mcp_server::{
    client::{ClientConfig, OutboundCredential, SylvodeClient, TRANSPORT_LABEL_HTTP},
    listen::{ListenAuth, ListenConfig, ListenHandle, ListenRegistry, caller_key},
    server::McpServer,
};
use platform::config::McpToolMode;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use serde_json::{Value, json};
use std::{collections::HashMap, error::Error, sync::Arc, time::Duration};
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
const READER: &str = sv_credential::test_support::shaped(53);
const OTHER: &str = sv_credential::test_support::shaped(54);
const EMPTY: &str = sv_credential::test_support::shaped(55);
const SECOND_READER: &str = sv_credential::test_support::shaped(56);
const WINDOW: Duration = Duration::from_millis(350);

struct Stack {
    scratch: Scratch,
    workspace: Uuid,
    owner: Uuid,
    project: Uuid,
    api: String,
    server: JoinHandle<()>,
    hub: Arc<HintHub>,
    registry: ListenRegistry,
}

impl Stack {
    async fn start(tick: Duration) -> TestResult<Option<Self>> {
        let Some(scratch) = Scratch::create().await? else {
            eprintln!("SKIPPED: set {TEST_DATABASE_URL_ENV} for the push regression");
            return Ok(None);
        };
        let db = &scratch.db;
        let (workspace, owner) = seed_workspace(db, READER, TRANSPORT_LABEL_HTTP).await?;
        let project = seed_project(db, workspace, owner, "PUSH", &[("todo", true)]).await?;
        exec(
            db,
            "INSERT INTO project_types (key,workspace_id,name,enabled_capabilities) VALUES ('push_type',$1,'Push',$2)",
            vec![workspace.into(), json!(["issues", "board", "tasks"]).into()],
        )
        .await?;
        exec(
            db,
            "UPDATE projects SET type_key='push_type' WHERE id=$1",
            vec![project.into()],
        )
        .await?;
        exec(
            db,
            "UPDATE workspace_bots SET project_scope='projects',default_project_level='none' WHERE workspace_id=$1",
            vec![workspace.into()],
        )
        .await?;
        exec(
            db,
            "INSERT INTO bot_project_grants (bot_id,project_id,level) \
             SELECT id,$1,'read' FROM workspace_bots WHERE workspace_id=$2",
            vec![project.into(), workspace.into()],
        )
        .await?;

        let hub = HintHub::new(
            HintLimits::from_runtime(),
            HintTuning {
                tick,
                shared_ttl: Duration::from_millis(50),
                ..HintTuning::default()
            },
        );
        let state = state_for(db.clone());
        let app = Router::new()
            .route(
                "/api/v1/bot/change-hints",
                get(change_hints).layer(Extension(Arc::clone(&hub))),
            )
            .route(
                "/api/v1/issues/by-identifier/{identifier}",
                get(get_issue_by_identifier),
            )
            .route(
                "/api/v1/projects/{project_id}/agent-policy",
                get(get_project_agent_policy),
            )
            .layer(middleware::from_fn_with_state(
                state.clone(),
                bot_or_user_auth_middleware,
            ))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let api = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Some(Self {
            scratch,
            workspace,
            owner,
            project,
            api,
            server,
            hub,
            registry: ListenRegistry::new(ListenConfig::default()),
        }))
    }

    const fn db(&self) -> &DatabaseConnection {
        &self.scratch.db
    }

    fn auth(&self, token: &str) -> TestResult<ListenAuth> {
        let credential = OutboundCredential::classify(token)?;
        let key = caller_key(&credential);
        let client = SylvodeClient::new(ClientConfig {
            base_url: self.api.clone(),
            credential: Some(credential),
            workspace_id: Some(self.workspace.to_string()),
            transport_label: TRANSPORT_LABEL_HTTP,
        })?;
        Ok(ListenAuth::Token {
            key,
            server: Arc::new(McpServer::new(client.clone(), McpToolMode::Full)),
            client,
        })
    }

    async fn listen(&self, token: &str, id: usize, notifications: &Value) -> TestResult<ListenHandle> {
        let auth = self.auth(token)?;
        let mut stream = self
            .registry
            .open(auth, &json!(id), Some(&json!({"notifications":notifications})))
            .await
            .map_err(|e| format!("listen failed: {e:?}"))?;
        let ack = stream.next_message().await.ok_or("missing ack")?;
        assert_eq!(ack.pointer("/params/notifications"), Some(notifications));
        Ok(stream)
    }

    async fn close(self) {
        self.registry.shutdown();
        self.hub.shutdown();
        self.server.abort();
        let _ = self.server.await;
        self.scratch.drop_self().await;
    }
}

#[tokio::test]
async fn mcp1_type_resave_notifies_only_readers_of_projects_using_that_type() -> TestResult {
    let Some(stack) = Stack::start(Duration::from_mins(1)).await? else {
        return Ok(());
    };
    let outcome = tokio::time::timeout(Duration::from_secs(20), check_type_changes(&stack)).await;
    stack.close().await;
    outcome?
}

async fn check_type_changes(stack: &Stack) -> TestResult {
    let second_project = seed_project(stack.db(), stack.workspace, stack.owner, "SAME", &[("todo", true)]).await?;
    exec(
        stack.db(),
        "UPDATE projects SET type_key='push_type' WHERE id=$1",
        vec![second_project.into()],
    )
    .await?;
    let other_project = seed_project(stack.db(), stack.workspace, stack.owner, "ELSE", &[("todo", true)]).await?;
    for (token, readable) in [
        (SECOND_READER, Some(second_project)),
        (OTHER, Some(other_project)),
        (EMPTY, None),
    ] {
        let bot = seed_bot(stack.db(), stack.workspace, stack.owner, token, TRANSPORT_LABEL_HTTP).await?;
        exec(
            stack.db(),
            "UPDATE workspace_bots SET project_scope='projects', default_project_level='none' WHERE id=$1",
            vec![bot.into()],
        )
        .await?;
        if let Some(project) = readable {
            exec(
                stack.db(),
                "INSERT INTO bot_project_grants (bot_id,project_id,level) VALUES ($1,$2,'read')",
                vec![bot.into(), project.into()],
            )
            .await?;
        }
    }
    exec(
        stack.db(),
        "INSERT INTO work_items (id,project_id,title,state,created_by,sequence_number)
        VALUES (gen_random_uuid(),$1,'initial','todo',$2,1)",
        vec![stack.project.into(), stack.owner.into()],
    )
    .await?;
    let params = json!({"toolsListChanged":true});
    let mut readers = Vec::new();
    let mut observers = Vec::new();
    for id in 0..10 {
        readers.push(stack.listen(READER, id, &params).await?);
        readers.push(stack.listen(SECOND_READER, id, &params).await?);
        observers.push(stack.listen(EMPTY, id, &params).await?);
    }
    observers.push(stack.listen(OTHER, 10, &params).await?);
    // First change the actual capabilities. Re-saving the same value must also
    // invalidate both reader groups, matching the trigger's publication semantics.
    for _ in 0..2 {
        exec(
            stack.db(),
            "UPDATE project_types SET enabled_capabilities=$1 WHERE key='push_type'",
            vec![json!(["issues", "board"]).into()],
        )
        .await?;
        for stream in &mut readers {
            let msg = stream.next_message().await.ok_or("reader stream ended")?;
            assert_eq!(msg.get("method"), Some(&json!("notifications/tools/list_changed")));
        }
    }
    let uri = "sylvode://issues/PUSH-1";
    let mut resource = stack
        .listen(READER, 20, &json!({"resourceSubscriptions":[uri]}))
        .await?;
    let mut mixed = stack
        .listen(
            READER,
            21,
            &json!({"toolsListChanged":true, "resourceSubscriptions":[uri]}),
        )
        .await?;
    // PostgreSQL delivers these signals in statement order on the same commit.
    // The periodic refresh is outside the test deadline.
    let tx = stack.db().begin().await?;
    tx.execute_unprepared(r#"UPDATE project_types SET enabled_capabilities='["tasks"]' WHERE key='push_type'"#)
        .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE work_items SET title='after policy change' WHERE project_id=$1 AND sequence_number=1",
        [stack.project.into()],
    ))
    .await?;
    tx.commit().await?;
    let ended = resource.next_message().await.ok_or("missing resource completion")?;
    assert_eq!(ended.pointer("/result/resultType"), Some(&json!("complete")));
    let tools = mixed.next_message().await.ok_or("missing tool change")?;
    assert_eq!(tools.get("method"), Some(&json!("notifications/tools/list_changed")));
    let ended = mixed.next_message().await.ok_or("missing mixed completion")?;
    assert_eq!(ended.pointer("/result/resultType"), Some(&json!("complete")));
    // Pending messages on unrelated listeners remain observable here.
    let mut checks = tokio::task::JoinSet::new();
    for mut stream in observers {
        checks.spawn(async move { tokio::time::timeout(WINDOW * 3, stream.next_message()).await.is_err() });
    }
    while let Some(silent) = checks.join_next().await {
        assert!(
            silent?,
            "an unrelated or no-access listener received a message or closed"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mcp1_issue_burst_preserves_counts_order_and_final_resource_reads() -> TestResult {
    let Some(stack) = Stack::start(WINDOW).await? else {
        return Ok(());
    };
    let outcome = tokio::time::timeout(Duration::from_secs(30), check_issue_burst(&stack)).await;
    stack.close().await;
    outcome?
}

async fn read_title(server: &McpServer, uri: &str) -> TestResult<String> {
    let req = serde_json::from_value(json!({
        "jsonrpc": "2.0", "id": 1, "method": "resources/read", "params": {"uri": uri},
    }))?;
    let response = serde_json::to_value(server.handle_request(req).await)?;
    let text = response
        .pointer("/result/contents/0/text")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing resource contents for {uri}: {response}"))?;
    let body: Value = serde_json::from_str(text)?;
    Ok(body
        .pointer("/data/title")
        .and_then(Value::as_str)
        .ok_or("missing title")?
        .to_owned())
}

async fn check_issue_burst(stack: &Stack) -> TestResult {
    const IDLE: i32 = 68;
    exec(
        stack.db(),
        "INSERT INTO work_items (id,project_id,title,state,created_by,sequence_number)
         SELECT gen_random_uuid(),$1,'initial','todo',$2,n FROM generate_series(1,$3) n",
        vec![stack.project.into(), stack.owner.into(), IDLE.into()],
    )
    .await?;
    let uris: Vec<_> = (1..=IDLE).map(|n| format!("sylvode://issues/PUSH-{n}")).collect();
    let first = uris.first().ok_or("no fixture URIs")?;
    let ListenAuth::Token { server, .. } = stack.auth(READER)? else {
        return Err("expected bot".into());
    };
    assert_eq!(read_title(&server, first).await?, "initial");
    let mut stream = stack.listen(READER, 1, &json!({"resourceSubscriptions":uris})).await?;
    // Drain this URI after each commit. A blanket catch-up for the subsequent
    // burst would deliver a sixth update despite there being no sixth write.
    let mut observed = HashMap::new();
    for version in 1..=5 {
        let title = format!("revision {version}");
        exec(
            stack.db(),
            "UPDATE work_items SET title=$1 WHERE project_id=$2 AND sequence_number=1",
            vec![title.clone().into(), stack.project.into()],
        )
        .await?;
        let msg = stream.next_message().await.ok_or("stream ended")?;
        assert_eq!(msg.pointer("/params/uri").and_then(Value::as_str), Some(first.as_str()));
        let read = read_title(&server, first).await?;
        assert_eq!(read, title);
        observed.insert(first.clone(), read);
    }
    let (first_observed, wait_for_read) = tokio::sync::oneshot::channel();
    let writes = async {
        let mut first_read = Some(wait_for_read);
        for version in 1..=5 {
            exec(
                stack.db(),
                "UPDATE work_items SET title=$1 WHERE project_id=$2 AND sequence_number BETWEEN 2 AND $3",
                vec![
                    format!("revision {version}").into(),
                    stack.project.into(),
                    (IDLE - 1).into(),
                ],
            )
            .await?;
            if let Some(wait) = first_read.take() {
                wait.await?;
            }
        }
        Ok::<_, Box<dyn Error>>(())
    };
    let mut counts = HashMap::<String, usize>::from([(first.clone(), 5)]);
    let reads = async {
        let mut first_observed = Some(first_observed);
        while let Ok(message) = tokio::time::timeout(WINDOW * 5, stream.next_message()).await {
            let msg = message.ok_or("stream ended during burst")?;
            let uri = msg
                .pointer("/params/uri")
                .and_then(Value::as_str)
                .ok_or("unexpected event")?;
            let title = read_title(&server, uri).await?;
            if let Some(previous) = observed.insert(uri.to_owned(), title.clone()) {
                assert!(previous <= title, "{uri}: {previous} then {title}");
            }
            if let Some(ready) = first_observed.take() {
                assert_eq!(title, "revision 1");
                ready.send(()).map_err(|()| "writer ended")?;
            }
            *counts.entry(uri.to_owned()).or_default() += 1;
        }
        Ok::<_, Box<dyn Error>>(())
    };
    tokio::try_join!(async { writes.await.map_err(|error| error.to_string()) }, async {
        reads.await.map_err(|error| error.to_string())
    })?;
    let (idle, written) = uris.split_last().ok_or("no fixture URIs")?;
    assert!(!counts.contains_key(idle), "idle URI was notified");
    assert_eq!(counts.len(), written.len());
    for (index, uri) in written.iter().enumerate() {
        assert!(
            counts.get(uri).is_some_and(|count| (1..=5).contains(count)),
            "{uri}: {counts:?}"
        );
        let row = stack
            .db()
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT title FROM work_items WHERE project_id=$1 AND sequence_number=$2",
                vec![stack.project.into(), i32::try_from(index + 1)?.into()],
            ))
            .await?
            .ok_or("missing fixture issue")?;
        let stored: String = row.try_get("", "title")?;
        assert_eq!(stored, "revision 5");
        assert_eq!(observed.get(uri), Some(&stored), "{uri}");
    }
    Ok(())
}
