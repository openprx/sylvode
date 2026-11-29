use platform::{
    app::AppState,
    config::{AppConfig, Secret},
};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{error::Error, time::Duration};
use uuid::Uuid;

pub const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";

type TestResult = Result<(), Box<dyn Error>>;

pub struct Scratch {
    pub db: DatabaseConnection,
    name: String,
    admin_url: String,
}

impl Scratch {
    pub async fn create() -> Result<Option<Self>, Box<dyn Error>> {
        let Ok(admin_url) = std::env::var(TEST_DATABASE_URL_ENV) else {
            return Ok(None);
        };
        let admin = Database::connect(&admin_url).await?;
        let name = format!("sylvode_mcp_{}", Uuid::new_v4().simple());
        admin.execute_unprepared(&format!("CREATE DATABASE \"{name}\"")).await?;
        let (prefix, _) = admin_url
            .rsplit_once('/')
            .ok_or("test database URL has no database component")?;
        drop(admin);
        let mut options = ConnectOptions::new(format!("{prefix}/{name}"));
        options.max_connections(5).acquire_timeout(Duration::from_mins(3));
        let db = Database::connect(options).await?;
        let mut migrations: Vec<_> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations"))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "sql"))
            .collect();
        migrations.sort();
        for path in migrations {
            db.execute_unprepared(&std::fs::read_to_string(path)?).await?;
        }
        Ok(Some(Self { db, name, admin_url }))
    }

    pub async fn drop_self(self) {
        let Self { db, name, admin_url } = self;
        drop(db);
        if let Ok(admin) = Database::connect(admin_url).await {
            let _ = admin
                .execute_unprepared(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
                .await;
        }
    }
}

pub fn state_for(db: DatabaseConnection) -> AppState {
    AppState {
        cfg: AppConfig {
            app_name: "work-item-state-test".to_string(),
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: Secret::new("postgres://unused/unused"),
            jwt_secret: Secret::new("work-item-state-test-secret"),
            jwt_access_ttl_seconds: 900,
            jwt_refresh_ttl_seconds: 3600,
            allow_insecure_cookies: false,
            collab_allowed_origins: Vec::new(),
        },
        db,
        flow_permission_cache: platform::app::FlowPermissionCacheSlot::default(),
    }
}

pub async fn exec(db: &DatabaseConnection, sql: &str, values: Vec<sea_orm::Value>) -> TestResult {
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .await?;
    Ok(())
}

/// A workspace, its owner, and a bot with write access, created the way
/// `POST /workspaces/{id}/bots` creates one.
pub async fn seed_workspace(
    db: &DatabaseConnection,
    token: &str,
    transport: &str,
) -> Result<(Uuid, Uuid), Box<dyn Error>> {
    let workspace_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO users (id,email,password_hash,name,role,is_active) VALUES ($1,$2,'!','Owner','user',true)",
        vec![owner_id.into(), format!("{owner_id}@state.test").into()],
    )
    .await?;
    exec(
        db,
        "INSERT INTO workspaces (id,slug,name,created_by) VALUES ($1,$2,'State',$3)",
        vec![
            workspace_id.into(),
            format!("state-{workspace_id}").into(),
            owner_id.into(),
        ],
    )
    .await?;
    exec(
        db,
        "INSERT INTO workspace_members (workspace_id,user_id,role) VALUES ($1,$2,'owner')",
        vec![workspace_id.into(), owner_id.into()],
    )
    .await?;
    seed_bot(db, workspace_id, owner_id, token, transport).await?;
    Ok((workspace_id, owner_id))
}

pub async fn seed_bot(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    owner_id: Uuid,
    token: &str,
    transport: &str,
) -> Result<Uuid, Box<dyn Error>> {
    let bot_id = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO users (id,email,password_hash,name,role,is_active,entity_type,agent_type) \
         VALUES ($1,$2,'!','CLI bot','user',true,'bot','mcp')",
        vec![bot_id.into(), format!("{bot_id}@bot.state.test").into()],
    )
    .await?;
    exec(
        db,
        "INSERT INTO workspace_members (workspace_id,user_id,role) VALUES ($1,$2,'member')",
        vec![workspace_id.into(), bot_id.into()],
    )
    .await?;
    let token_hash = hex::encode(Sha256::digest(token.as_bytes()));
    exec(
        db,
        "INSERT INTO workspace_bots (id,workspace_id,name,token_hash,token_prefix,permissions,created_by,transport_surface) \
         VALUES ($1,$2,$7,$3,$4,$5,$6,$8)",
        vec![
            bot_id.into(),
            workspace_id.into(),
            token_hash.into(),
            token.get(..8).ok_or("token shorter than its prefix")?.into(),
            json!(["read", "write"]).into(),
            owner_id.into(),
            format!("bot-{bot_id}").into(),
            transport.into(),
        ],
    )
    .await?;
    Ok(bot_id)
}

/// A project bound to its own workflow whose states are `(key, is_initial)` in position order.
pub async fn seed_project(
    db: &DatabaseConnection,
    workspace_id: Uuid,
    owner_id: Uuid,
    key: &str,
    states: &[(&str, bool)],
) -> Result<Uuid, Box<dyn Error>> {
    let workflow_id = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO workflows (id,workspace_id,name) VALUES ($1,$2,$3)",
        vec![
            workflow_id.into(),
            workspace_id.into(),
            format!("{key} workflow").into(),
        ],
    )
    .await?;
    for (position, (state, initial)) in (1_i32..).zip(states) {
        exec(
            db,
            "INSERT INTO workflow_states (workflow_id,key,display_name,position,is_initial) VALUES ($1,$2,$2,$3,$4)",
            vec![workflow_id.into(), (*state).into(), position.into(), (*initial).into()],
        )
        .await?;
    }
    let project_id = Uuid::new_v4();
    exec(
        db,
        "INSERT INTO projects (id,workspace_id,key,name,created_by,workflow_id) VALUES ($1,$2,$3,$3,$4,$5)",
        vec![
            project_id.into(),
            workspace_id.into(),
            key.into(),
            owner_id.into(),
            workflow_id.into(),
        ],
    )
    .await?;
    Ok(project_id)
}
