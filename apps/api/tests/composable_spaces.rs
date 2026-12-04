//! End-to-end `PostgreSQL` tests for Stage 1A composable spaces substrate (`0186_composable_spaces.sql`,
//! `sv_spaces`, `sv_mounts`, `sv_links`, shadow compatibility, subtree moves, detach protection,
//! presets, and orphan link cleanup triggers).
//!
//! Skipped cleanly when `SYLVODE_TEST_DATABASE_URL` is not set.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements
)]

use api::error::ApiError;
use api::spaces::store;
use api::spaces::types::{
    ApplyPresetRequest, CreateMountRequest, CreateSpaceLinkRequest, CreateSpaceRequest, ListSpaceLinksQuery,
    ListSpacesQuery, UpdateMountRequest, UpdateSpaceRequest,
};
use platform::app::{AppState, FlowPermissionCacheSlot};
use platform::auth::{JwtClaims, TokenType};
use platform::config::{AppConfig, Secret};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde_json::json;
use uuid::Uuid;

const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";

struct Scratch {
    db: DatabaseConnection,
    name: String,
    admin_url: String,
}

impl Scratch {
    async fn connect(label: &str, apply_up_to: Option<&str>) -> Option<Self> {
        let admin_url = std::env::var(TEST_DATABASE_URL_ENV).ok()?;
        let admin = Database::connect(&admin_url).await.expect("maintenance connection");
        let name = format!("sv_spaces_{label}_{}", Uuid::new_v4().simple());
        admin
            .execute_unprepared(&format!("CREATE DATABASE \"{name}\""))
            .await
            .expect("scratch database");
        let (prefix, _) = admin_url.rsplit_once('/').expect("database url has a path");
        let db = Database::connect(format!("{prefix}/{name}"))
            .await
            .expect("scratch connection");
        let mut files: Vec<_> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations"))
            .expect("migrations directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
            .collect();
        files.sort();
        for file in files {
            let file_name = file.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            if let Some(limit) = apply_up_to
                && file_name > limit
            {
                break;
            }
            db.execute_unprepared(&std::fs::read_to_string(&file).expect("migration"))
                .await
                .unwrap_or_else(|err| panic!("{}: {err}", file.display()));
        }
        Some(Self { db, name, admin_url })
    }

    fn state(&self) -> AppState {
        AppState {
            cfg: AppConfig {
                app_name: "spaces-test".to_string(),
                bind_addr: "127.0.0.1:0".to_string(),
                database_url: Secret::new("postgres://unused/unused"),
                jwt_secret: Secret::new("spaces-test-jwt-secret-of-sufficient-length"),
                jwt_access_ttl_seconds: 900,
                jwt_refresh_ttl_seconds: 3600,
                allow_insecure_cookies: false,
                collab_allowed_origins: Vec::new(),
            },
            db: self.db.clone(),
            flow_permission_cache: FlowPermissionCacheSlot::default(),
        }
    }

    async fn close(self) {
        let Self { db, name, admin_url } = self;
        drop(db);
        if let Ok(admin) = Database::connect(&admin_url).await {
            let _ = admin
                .execute_unprepared(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
                .await;
        }
    }
}

fn owner_claims(user_id: Uuid) -> JwtClaims {
    let now = usize::try_from(time::OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0);
    JwtClaims {
        sub: user_id.to_string(),
        email: "owner@example.com".to_string(),
        sv: 0,
        sid: None,
        iat: now,
        exp: now + 3600,
        token_type: TokenType::Access,
    }
}

async fn seed_user_and_workspace(db: &DatabaseConnection) -> (Uuid, Uuid) {
    let user_id = Uuid::new_v4();
    let workspace_id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, password_hash, name, role, is_active, session_version, entity_type) \
         VALUES ($1, $2, '!', 'Owner', 'user', true, 0, 'human')",
        vec![user_id.into(), format!("owner-{}@example.com", user_id.simple()).into()],
    ))
    .await
    .expect("insert user");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 'Test Workspace', $3)",
        vec![
            workspace_id.into(),
            format!("ws-{}", workspace_id.simple()).into(),
            user_id.into(),
        ],
    ))
    .await
    .expect("insert workspace");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
        vec![workspace_id.into(), user_id.into()],
    ))
    .await
    .expect("insert workspace member");
    (user_id, workspace_id)
}

#[tokio::test]
async fn migration_0186_backfills_legacy_projects_and_is_idempotent() {
    let Some(scratch) = Scratch::connect("backfill", Some("0185_cli_catalog_extensible.sql")).await else {
        return;
    };

    let (user_id, workspace_id) = seed_user_and_workspace(&scratch.db).await;
    let legacy_project_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO projects (id, workspace_id, key, name, description, created_by) \
             VALUES ($1, $2, 'LEGACY', 'Legacy Project', '', $3)",
            vec![legacy_project_id.into(), workspace_id.into(), user_id.into()],
        ))
        .await
        .expect("insert legacy project");

    let sql = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../migrations/0186_composable_spaces.sql"
    ))
    .expect("read 0186");
    scratch.db.execute_unprepared(&sql).await.expect("first apply 0186");
    // Re-applying 0186 must be completely idempotent.
    scratch.db.execute_unprepared(&sql).await.expect("second apply 0186");

    let state = scratch.state();
    let claims = owner_claims(user_id);
    let tree = store::list_spaces(
        &state,
        &claims,
        None,
        workspace_id,
        ListSpacesQuery {
            region: None,
            locale: None,
            include_archived: None,
        },
    )
    .await
    .expect("list_spaces");

    assert_eq!(tree.spaces.len(), 2);
    let root = tree.spaces.iter().find(|s| s.is_system_root).expect("root space");
    assert_eq!(root.depth, 0);
    assert_eq!(root.path, vec![root.id]);

    let legacy_space = tree
        .spaces
        .iter()
        .find(|s| s.id == legacy_project_id)
        .expect("backfilled project space");
    assert_eq!(legacy_space.depth, 1);
    assert_eq!(legacy_space.parent_id, Some(root.id));
    assert_eq!(legacy_space.path, vec![root.id, legacy_project_id]);

    let legacy_mounts: Vec<&str> = tree
        .mounts
        .iter()
        .filter(|m| m.space_id == legacy_project_id)
        .map(|m| m.module_kind.as_str())
        .collect();
    assert_eq!(legacy_mounts, vec!["work_items", "board", "sprints", "forms", "flow"]);

    // Deleting a backfilled legacy space must NOT delete the non-backing `projects` row.
    store::delete_space(&state, &claims, None, workspace_id, legacy_project_id)
        .await
        .expect("delete legacy space");
    let still_exists = scratch
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT is_backing_space FROM projects WHERE id = $1",
            vec![legacy_project_id.into()],
        ))
        .await
        .expect("check legacy project");
    assert!(still_exists.is_some(), "legacy project must survive space deletion");

    scratch.close().await;
}

#[tokio::test]
async fn spaces_subtree_move_detach_protection_presets_and_link_triggers() {
    let Some(scratch) = Scratch::connect("lifecycle", None).await else {
        return;
    };

    let (user_id, workspace_id) = seed_user_and_workspace(&scratch.db).await;
    let state = scratch.state();
    let claims = owner_claims(user_id);

    // 1. Create parent space A (with backing project) and child space B, plus sibling space C.
    let space_a = store::create_space(
        &state,
        &claims,
        None,
        workspace_id,
        CreateSpaceRequest {
            parent_id: None,
            node_kind: Some("store".to_string()),
            slug: Some("flagship".to_string()),
            name: "Flagship Store".to_string(),
            icon: Some("store".to_string()),
            inherit_acl: Some(true),
            region_code: Some("cn".to_string()),
            default_locale: Some("zh-CN".to_string()),
            position: Some(0),
            properties: Some(json!({ "tier": "flagship" })),
            create_backing_project: Some(true),
            modules: Some(vec!["forms".to_string(), "work_items".to_string()]),
        },
    )
    .await
    .expect("create space A");
    assert_eq!(space_a.space.depth, 1);
    assert_eq!(space_a.mounts.len(), 2);

    // Verify backing project exists with is_backing_space = true.
    #[derive(FromQueryResult)]
    struct BackingRow {
        is_backing_space: bool,
    }
    let backing = BackingRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT is_backing_space FROM projects WHERE id = $1",
        vec![space_a.space.id.into()],
    ))
    .one(&scratch.db)
    .await
    .expect("query backing project")
    .expect("backing project exists");
    assert!(backing.is_backing_space);

    let space_b = store::create_space(
        &state,
        &claims,
        None,
        workspace_id,
        CreateSpaceRequest {
            parent_id: Some(space_a.space.id),
            node_kind: Some("space".to_string()),
            slug: None,
            name: "Inventory".to_string(),
            icon: None,
            inherit_acl: None,
            region_code: Some("cn".to_string()),
            default_locale: None,
            position: Some(0),
            properties: None,
            create_backing_project: Some(true),
            modules: None,
        },
    )
    .await
    .expect("create space B");
    assert_eq!(space_b.space.depth, 2);

    let space_c = store::create_space(
        &state,
        &claims,
        None,
        workspace_id,
        CreateSpaceRequest {
            parent_id: None,
            node_kind: Some("region".to_string()),
            slug: Some("east-china".to_string()),
            name: "East China".to_string(),
            icon: None,
            inherit_acl: None,
            region_code: Some("cn".to_string()),
            default_locale: None,
            position: Some(1),
            properties: None,
            create_backing_project: Some(true),
            modules: None,
        },
    )
    .await
    .expect("create space C");

    // 2. Cycle move must fail (moving A under its own descendant B).
    let cycle_err = store::update_space(
        &state,
        &claims,
        None,
        workspace_id,
        space_a.space.id,
        UpdateSpaceRequest {
            parent_id: Some(space_b.space.id),
            node_kind: None,
            slug: None,
            name: None,
            icon: None,
            inherit_acl: None,
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            archived_at: None,
        },
    )
    .await
    .expect_err("cycle must fail");
    assert!(matches!(
        cycle_err,
        ApiError::Coded {
            code: "space_move_cycle",
            ..
        }
    ));

    // 3. Valid subtree move: move A under C -> A becomes depth 2, B becomes depth 3 with rewritten path.
    let moved_a = store::update_space(
        &state,
        &claims,
        None,
        workspace_id,
        space_a.space.id,
        UpdateSpaceRequest {
            parent_id: Some(space_c.space.id),
            node_kind: None,
            slug: None,
            name: Some("Flagship Store Renamed".to_string()),
            icon: None,
            inherit_acl: None,
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            archived_at: None,
        },
    )
    .await
    .expect("move A under C");
    assert_eq!(moved_a.depth, 2);
    assert_eq!(moved_a.parent_id, Some(space_c.space.id));
    assert_eq!(moved_a.path.last().copied(), Some(space_a.space.id));
    assert_eq!(moved_a.path[1], space_c.space.id);

    let tree_after_move = store::list_spaces(
        &state,
        &claims,
        None,
        workspace_id,
        ListSpacesQuery {
            region: Some("cn".to_string()),
            locale: None,
            include_archived: None,
        },
    )
    .await
    .expect("list after move");
    let moved_b = tree_after_move
        .spaces
        .iter()
        .find(|s| s.id == space_b.space.id)
        .expect("B in tree");
    assert_eq!(moved_b.depth, 3);
    assert_eq!(moved_b.path.len(), 4);
    assert_eq!(moved_b.path[1], space_c.space.id);
    assert_eq!(moved_b.path[2], space_a.space.id);
    assert_eq!(moved_b.path[3], space_b.space.id);

    // 4. Owned mount in B + linked mount in C -> 409 on detaching B's owned mount AND on deleting A/B!
    let shared_form_id = Uuid::new_v4();
    let owned_mount = store::create_mount(
        &state,
        &claims,
        None,
        workspace_id,
        space_b.space.id,
        CreateMountRequest {
            module_kind: "form".to_string(),
            target_id: Some(shared_form_id),
            source_space_id: None,
            mount_mode: Some("owned".to_string()),
            position: Some(0),
            enabled: Some(true),
            regions: Some(vec!["cn".to_string()]),
            locales: Some(vec!["zh-CN".to_string()]),
            config: Some(json!({ "view": "grid" })),
        },
    )
    .await
    .expect("create owned mount");

    let linked_mount = store::create_mount(
        &state,
        &claims,
        None,
        workspace_id,
        space_c.space.id,
        CreateMountRequest {
            module_kind: "form".to_string(),
            target_id: Some(shared_form_id),
            source_space_id: Some(space_b.space.id),
            mount_mode: Some("linked".to_string()),
            position: Some(1),
            enabled: Some(true),
            regions: Some(vec!["cn".to_string()]),
            locales: None,
            config: None,
        },
    )
    .await
    .expect("create linked mount");

    let updated_mount = store::update_mount(
        &state,
        &claims,
        None,
        workspace_id,
        space_c.space.id,
        linked_mount.id,
        UpdateMountRequest {
            enabled: Some(false),
            position: Some(5),
            regions: None,
            locales: None,
            config: Some(json!({ "pinned": true })),
        },
    )
    .await
    .expect("update mount");
    assert!(!updated_mount.enabled);
    assert_eq!(updated_mount.position, 5);

    let detach_err = store::delete_mount(&state, &claims, None, workspace_id, space_b.space.id, owned_mount.id)
        .await
        .expect_err("detaching owned mount while linked must 409");
    assert!(matches!(
        detach_err,
        ApiError::Coded {
            status: 409,
            code: "mount_target_linked",
            ..
        }
    ));

    let del_space_err = store::delete_space(&state, &claims, None, workspace_id, space_a.space.id)
        .await
        .expect_err("deleting space with externally linked subtree resource must 409");
    assert!(matches!(
        del_space_err,
        ApiError::Coded {
            status: 409,
            code: "space_resources_linked",
            ..
        }
    ));

    // Unlink from C, then detaching and deleting A (and its backing projects A & B) succeeds!
    store::delete_mount(&state, &claims, None, workspace_id, space_c.space.id, linked_mount.id)
        .await
        .expect("delete linked mount");

    store::delete_space(&state, &claims, None, workspace_id, space_a.space.id)
        .await
        .expect("delete space A after unlink");

    let backing_a_left = scratch
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM projects WHERE id = $1",
            vec![space_a.space.id.into()],
        ))
        .await
        .expect("check backing project A deleted");
    assert!(backing_a_left.is_none());

    // 5. Apply preset (`retail_store`, region `cn` -> locale `zh-CN`).
    let preset_res = store::apply_preset(
        &state,
        &claims,
        None,
        workspace_id,
        ApplyPresetRequest {
            preset: "retail_store".to_string(),
            region_code: Some("cn".to_string()),
            default_locale: None,
        },
    )
    .await
    .expect("apply retail_store preset");
    assert_eq!(preset_res.preset, "retail_store");
    assert_eq!(preset_res.spaces.len(), 4);
    assert!(
        preset_res
            .spaces
            .iter()
            .all(|s| s.default_locale.as_deref() == Some("zh-CN"))
    );
    assert!(!preset_res.mounts.is_empty());

    // 6. Links CRUD + orphan delete trigger on `work_items`.
    let work_item_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO work_items (id, project_id, title, state, created_by) \
             VALUES ($1, $2, 'Restock SKU', 'backlog', $3)",
            vec![work_item_id.into(), space_c.space.id.into(), user_id.into()],
        ))
        .await
        .expect("insert work item");

    let created_link = store::create_link(
        &state,
        &claims,
        None,
        workspace_id,
        CreateSpaceLinkRequest {
            source_kind: "work_item".to_string(),
            source_id: work_item_id.to_string(),
            source_space_id: None,
            target_kind: "space".to_string(),
            target_id: space_c.space.id.to_string(),
            target_space_id: None,
            relation_type: "tracks".to_string(),
            metadata: Some(json!({ "priority": "high" })),
        },
    )
    .await
    .expect("create link");
    assert_eq!(created_link.source_space_id, Some(space_c.space.id));
    assert_eq!(created_link.target_space_id, Some(space_c.space.id));

    let bidirectional = store::list_links(
        &state,
        &claims,
        None,
        workspace_id,
        ListSpaceLinksQuery {
            source_kind: None,
            source_id: None,
            target_kind: None,
            target_id: None,
            entity_kind: Some("space".to_string()),
            entity_id: Some(space_c.space.id.to_string()),
            space_id: None,
            relation_type: Some("tracks".to_string()),
            limit: None,
        },
    )
    .await
    .expect("list bidirectional links");
    assert_eq!(bidirectional.links.len(), 1);
    assert_eq!(bidirectional.links[0].id, created_link.id);

    // Hard-deleting the work_item must trigger `sv_cleanup_links_for_deleted_entity('work_item')`!
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM work_items WHERE id = $1",
            vec![work_item_id.into()],
        ))
        .await
        .expect("delete work item");

    let after_trigger = store::list_links(
        &state,
        &claims,
        None,
        workspace_id,
        ListSpaceLinksQuery {
            source_kind: None,
            source_id: None,
            target_kind: None,
            target_id: None,
            entity_kind: Some("work_item".to_string()),
            entity_id: Some(work_item_id.to_string()),
            space_id: None,
            relation_type: None,
            limit: None,
        },
    )
    .await
    .expect("list links after trigger");
    assert!(
        after_trigger.links.is_empty(),
        "orphan cleanup trigger must delete link"
    );

    scratch.close().await;
}
