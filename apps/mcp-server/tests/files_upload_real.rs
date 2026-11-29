//! A project-scoped bot uploads through the shipped CLI, project policy and real API.
#![allow(clippy::print_stderr, reason = "explicitly report a skipped database test")]

#[path = "support/database.rs"]
mod database;
mod support;

use api::{middleware::bot_auth::bot_or_user_auth_middleware, routes::context::get_project_agent_policy};
use axum::{
    Router, middleware,
    routing::{get, post},
};
use database::{Scratch, TEST_DATABASE_URL_ENV, seed_project, seed_workspace, state_for};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::Value;
use std::{error::Error, time::Duration};
use support::{McpSettings, write_config};
use tokio::process::Command;
use uuid::Uuid;

const TOKEN: &str = sv_credential::test_support::shaped(51);
type TestResult = Result<(), Box<dyn Error>>;

#[tokio::test]
async fn scoped_bot_uploads_through_cli_and_mcp_project_policy() -> TestResult {
    let Some(scratch) = Scratch::create().await? else {
        eprintln!("SKIPPED (no database): set {TEST_DATABASE_URL_ENV} to run this test");
        return Ok(());
    };
    let db = &scratch.db;
    let (workspace, owner) = seed_workspace(db, TOKEN, "cli").await?;
    let project = seed_project(db, workspace, owner, "FILE", &[("todo", true)]).await?;
    database::exec(
        db,
        "UPDATE workspace_bots SET project_scope='projects',default_project_level='none' WHERE workspace_id=$1",
        vec![workspace.into()],
    )
    .await?;
    database::exec(db, "INSERT INTO bot_project_grants (bot_id,project_id,level) SELECT id,$2,'write' FROM workspace_bots WHERE workspace_id=$1",vec![workspace.into(),project.into()]).await?;
    let state = state_for(db.clone());
    let app = Router::new()
        .route("/api/v1/upload", post(api::routes::upload::upload_file))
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
    let api_url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let config = write_config(&McpSettings {
        api_url: &api_url,
        bot_token: Some(TOKEN),
        workspace_id: Some(&workspace.to_string()),
        transport: Some("stdio"),
        bind_addr: None,
    })?;
    let outcome = async {
        let file = config.path().with_file_name("project.txt");
        std::fs::write(&file, b"project-scoped upload")?;
        let mut upload = Command::new(env!("CARGO_BIN_EXE_sylvode"));
        upload
            .args(["files", "upload", "--project", &project.to_string(), "--file"])
            .arg(file)
            .arg("--config")
            .arg(config.path())
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(30), upload.output()).await??;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let result: Value = serde_json::from_slice(&output.stdout)?;
        let key = result["object_key"]
            .as_str()
            .ok_or_else(|| format!("missing published key: {result}"))?;
        let row = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT workspace_id,project_id FROM multipart_uploads WHERE object_key=$1 AND uploader_kind='bot'",
                [key.into()],
            ))
            .await?
            .ok_or("missing bot owner")?;
        assert_eq!(row.try_get::<Uuid>("", "workspace_id")?, workspace);
        assert_eq!(row.try_get::<Uuid>("", "project_id")?, project);
        api::services::object_storage::ObjectStorage::from_runtime_config()?
            .delete(key)
            .await?;
        Ok::<(), Box<dyn Error>>(())
    }
    .await;
    server.abort();
    let _ = server.await;
    scratch.drop_self().await;
    outcome
}
