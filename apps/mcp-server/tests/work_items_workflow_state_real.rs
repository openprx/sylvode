//! `work-items create` against the real API handler and a real database: the state a new work
//! item gets when the command names none.
//!
//! The MCP tool `work_items.create` leaves `state` unset so the API applies the project
//! workflow's initial state, which is not always `backlog`. The CLI used to send
//! `state=backlog` on every create, so for a project whose workflow starts elsewhere the item
//! landed in the wrong state, and for one with no `backlog` state at all the create failed. Two
//! workflows reproduce both, and `--state` is checked to still override.
#![allow(
    clippy::print_stderr,
    reason = "an explicit unavailable-environment notice when no test database is configured"
)]

mod support;

use std::{error::Error, path::Path, process::Output, time::Duration};

use api::{
    middleware::bot_auth::bot_or_user_auth_middleware,
    routes::{context::get_project_agent_policy, issue::create_issue},
};
use axum::{
    Router, middleware,
    routing::{get, post},
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use serde_json::{Value, json};
use support::{ConfigFile, McpSettings, write_config};
use tokio::process::Command;
use uuid::Uuid;

#[path = "support/database.rs"]
mod database;
use database::{Scratch, TEST_DATABASE_URL_ENV, seed_project, seed_workspace, state_for};
const TOKEN: &str = sv_credential::test_support::shaped(51);
type TestResult = Result<(), Box<dyn Error>>;

async fn run(binary: &str, config: &ConfigFile, args: &[&str]) -> Result<Output, Box<dyn Error>> {
    let cwd: &Path = config.path().parent().ok_or("config path has no parent")?;
    Ok(tokio::time::timeout(
        Duration::from_mins(1),
        Command::new(binary)
            .args(args)
            .arg("--config")
            .arg(config.path())
            .current_dir(cwd)
            .output(),
    )
    .await??)
}

async fn stored_state(db: &DatabaseConnection, project_id: Uuid, title: &str) -> Result<String, Box<dyn Error>> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT state FROM work_items WHERE project_id = $1 AND title = $2",
            vec![project_id.into(), title.into()],
        ))
        .await?
        .ok_or_else(|| format!("no work item {title:?} was created"))?;
    Ok(row.try_get::<String>("", "state")?)
}

/// Creates `title` in `project` with the `sylvode` command and returns the state it stored.
async fn create(
    db: &DatabaseConnection,
    config: &ConfigFile,
    project: Uuid,
    title: &str,
    extra: &[&str],
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut states = Vec::new();
    for (binary, suffix) in [(env!("CARGO_BIN_EXE_sylvode"), "sylvode")] {
        let title = format!("{title} ({suffix})");
        let project = project.to_string();
        let mut args = vec!["work-items", "create", "--project", &project, "--title", &title];
        args.extend_from_slice(extra);
        let output = run(binary, config, &args).await?;
        assert!(
            output.status.success(),
            "{suffix} work-items create {extra:?} failed with {:?}\nstdout: {}\nstderr: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let printed: Value = serde_json::from_slice(&output.stdout)?;
        let stored = stored_state(db, project.parse()?, &title).await?;
        assert_eq!(
            printed.pointer("/state").or_else(|| printed.pointer("/data/state")),
            Some(&json!(stored)),
            "{suffix} printed a state other than the stored one: {printed}"
        );
        states.push(stored);
    }
    Ok(states)
}

#[tokio::test]
async fn work_items_create_applies_the_project_workflows_initial_state() -> TestResult {
    let Some(scratch) = Scratch::create().await? else {
        eprintln!("SKIPPED (no database): set {TEST_DATABASE_URL_ENV} to run this test");
        return Ok(());
    };
    let db = scratch.db.clone();
    let (workspace_id, owner_id) = seed_workspace(&db, TOKEN, "cli").await?;
    // No `backlog` state at all: forcing it is not a wrong state but a refused create.
    let triage = seed_project(
        &db,
        workspace_id,
        owner_id,
        "TRI",
        &[("triage", true), ("doing", false), ("done", false)],
    )
    .await?;
    // `backlog` exists but the workflow starts at `todo`.
    let todo_first = seed_project(
        &db,
        workspace_id,
        owner_id,
        "TODO",
        &[("backlog", false), ("todo", true), ("done", false)],
    )
    .await?;

    let state = state_for(db.clone());
    let router = Router::new()
        .route("/api/v1/projects/{project_id}/issues", post(create_issue))
        // Every tool call is authorized against the project's agent policy first.
        .route(
            "/api/v1/projects/{project_id}/agent-policy",
            get(get_project_agent_policy),
        )
        .layer(middleware::from_fn_with_state(state.clone(), bot_or_user_auth_middleware))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let api_url = format!("http://{address}");
    let workspace = workspace_id.to_string();
    let config = write_config(&McpSettings {
        api_url: &api_url,
        bot_token: Some(TOKEN),
        workspace_id: Some(&workspace),
        transport: Some("stdio"),
        bind_addr: None,
    })?;

    let outcome = async {
        assert_eq!(
            create(&db, &config, triage, "No backlog here", &[]).await?,
            ["triage"],
            "a workflow without backlog must get its own initial state"
        );
        assert_eq!(
            create(&db, &config, todo_first, "Starts at todo", &[]).await?,
            ["todo"],
            "a workflow whose initial state is todo must not get backlog"
        );
        assert_eq!(
            create(&db, &config, triage, "Explicit state", &["--state", "doing"]).await?,
            ["doing"],
            "--state still overrides the initial state"
        );
        Ok::<(), Box<dyn Error>>(())
    }
    .await;

    server.abort();
    scratch.drop_self().await;
    outcome
}
