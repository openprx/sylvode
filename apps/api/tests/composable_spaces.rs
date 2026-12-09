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

use api::error::{ApiError, ApiErrorKind};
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
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO project_forms (id, workspace_id, project_id, key, name, description, created_by) \
             VALUES ($1, $2, $3, 'shared_catalog', 'Shared Catalog', '', $4)",
            vec![
                shared_form_id.into(),
                workspace_id.into(),
                space_b.space.id.into(),
                user_id.into(),
            ],
        ))
        .await
        .expect("insert shared form");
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

    // H4: Deleting backing projects must emit `project.deleted` business events.
    let deleted_events = scratch
        .db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT aggregate_id FROM business_events \
             WHERE workspace_id = $1 AND event_type = 'project.deleted' \
               AND aggregate_id = ANY($2)",
            vec![
                workspace_id.into(),
                vec![space_a.space.id.to_string(), space_b.space.id.to_string()].into(),
            ],
        ))
        .await
        .expect("query project.deleted events");
    assert_eq!(
        deleted_events.len(),
        2,
        "delete_space must emit project.deleted for each backing project in subtree"
    );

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

async fn seed_member(db: &DatabaseConnection, workspace_id: Uuid, role: &str) -> Uuid {
    let user_id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO users (id, email, password_hash, name, role, is_active, session_version, entity_type) \
         VALUES ($1, $2, '!', 'Member', 'user', true, 0, 'human')",
        vec![
            user_id.into(),
            format!("member-{}@example.com", user_id.simple()).into(),
        ],
    ))
    .await
    .expect("insert member user");
    db.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, $3)",
        vec![workspace_id.into(), user_id.into(), role.into()],
    ))
    .await
    .expect("insert workspace member");
    user_id
}

#[tokio::test]
async fn security_hardening_regression_h1_h2_h5_m1_m2_m3_m4_l3_l5() {
    let Some(scratch) = Scratch::connect("security", None).await else {
        return;
    };

    let (owner1_id, ws1) = seed_user_and_workspace(&scratch.db).await;
    let (owner2_id, ws2) = seed_user_and_workspace(&scratch.db).await;
    let member1_id = seed_member(&scratch.db, ws1, "member").await;

    let state = scratch.state();
    let owner1 = owner_claims(owner1_id);
    let owner2 = owner_claims(owner2_id);
    let member1 = owner_claims(member1_id);

    // L3: GET /spaces on a fresh workspace with no sv_spaces rows must NOT write to DB.
    let fresh_tree = store::list_spaces(
        &state,
        &owner1,
        None,
        ws1,
        ListSpacesQuery {
            region: None,
            locale: None,
            include_archived: None,
        },
    )
    .await
    .expect("list_spaces on fresh workspace");
    assert_eq!(fresh_tree.spaces.len(), 1);
    assert!(fresh_tree.spaces[0].is_system_root);
    let persisted_count = scratch
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT COUNT(*)::bigint AS cnt FROM sv_spaces WHERE workspace_id = $1",
            vec![ws1.into()],
        ))
        .await
        .expect("count sv_spaces")
        .expect("count row")
        .try_get::<i64>("", "cnt")
        .expect("cnt");
    assert_eq!(persisted_count, 0, "L3: GET /spaces must not insert rows");

    // Seed spaces in ws1 and ws2.
    let s1 = store::create_space(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceRequest {
            parent_id: None,
            node_kind: Some("space".to_string()),
            slug: Some("s1".to_string()),
            name: "Space 1".to_string(),
            icon: None,
            inherit_acl: Some(true),
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            create_backing_project: Some(true),
            modules: None,
        },
    )
    .await
    .expect("create s1");

    let s1_other = store::create_space(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceRequest {
            parent_id: None,
            node_kind: Some("space".to_string()),
            slug: Some("s1-other".to_string()),
            name: "Space 1 Other".to_string(),
            icon: None,
            inherit_acl: Some(true),
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            create_backing_project: Some(true),
            modules: None,
        },
    )
    .await
    .expect("create s1_other");

    let s2 = store::create_space(
        &state,
        &owner2,
        None,
        ws2,
        CreateSpaceRequest {
            parent_id: None,
            node_kind: Some("space".to_string()),
            slug: Some("s2".to_string()),
            name: "Space 2".to_string(),
            icon: None,
            inherit_acl: Some(true),
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            create_backing_project: Some(true),
            modules: None,
        },
    )
    .await
    .expect("create s2");

    // Insert real forms and work items in ws1 and ws2.
    let form1_id = Uuid::new_v4();
    let form2_id = Uuid::new_v4();
    let wi1_id = Uuid::new_v4();
    let wi2_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO project_forms (id, workspace_id, project_id, key, name, description, created_by) \
             VALUES ($1, $2, $3, 'f1', 'Form 1', '', $4), ($5, $6, $7, 'f2', 'Form 2', '', $8)",
            vec![
                form1_id.into(),
                ws1.into(),
                s1.space.id.into(),
                owner1_id.into(),
                form2_id.into(),
                ws2.into(),
                s2.space.id.into(),
                owner2_id.into(),
            ],
        ))
        .await
        .expect("insert forms");
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO work_items (id, project_id, title, state, created_by) \
             VALUES ($1, $2, 'WI 1', 'backlog', $3), ($4, $5, 'WI 2', 'backlog', $6)",
            vec![
                wi1_id.into(),
                s1.space.id.into(),
                owner1_id.into(),
                wi2_id.into(),
                s2.space.id.into(),
                owner2_id.into(),
            ],
        ))
        .await
        .expect("insert work items");

    // H1: Cross-workspace entity IDOR blocked in create_mount (both owned and linked, even with spoofed source_space_id).
    let idor_mount_owned = store::create_mount(
        &state,
        &owner1,
        None,
        ws1,
        s1.space.id,
        CreateMountRequest {
            module_kind: "form".to_string(),
            target_id: Some(form2_id),
            source_space_id: Some(s1.space.id),
            mount_mode: Some("owned".to_string()),
            position: None,
            enabled: None,
            regions: None,
            locales: None,
            config: None,
        },
    )
    .await
    .expect_err("H1: cross-workspace owned mount must fail");
    assert!(
        matches!(
            idor_mount_owned,
            ApiError::Typed {
                kind: ApiErrorKind::NotFound,
                ..
            } | ApiError::NotFound(_)
        ),
        "got {idor_mount_owned:?}"
    );

    let idor_mount_linked = store::create_mount(
        &state,
        &owner1,
        None,
        ws1,
        s1.space.id,
        CreateMountRequest {
            module_kind: "form".to_string(),
            target_id: Some(form2_id),
            source_space_id: Some(s1.space.id),
            mount_mode: Some("linked".to_string()),
            position: None,
            enabled: None,
            regions: None,
            locales: None,
            config: None,
        },
    )
    .await
    .expect_err("H1: cross-workspace linked mount must fail");
    assert!(
        matches!(
            idor_mount_linked,
            ApiError::Typed {
                kind: ApiErrorKind::NotFound,
                ..
            } | ApiError::NotFound(_)
        ),
        "got {idor_mount_linked:?}"
    );

    // H1: Owned mount targeting a form owned by another space in the same workspace fails with 400.
    let wrong_owner_mount = store::create_mount(
        &state,
        &owner1,
        None,
        ws1,
        s1_other.space.id,
        CreateMountRequest {
            module_kind: "form".to_string(),
            target_id: Some(form1_id),
            source_space_id: None,
            mount_mode: Some("owned".to_string()),
            position: None,
            enabled: None,
            regions: None,
            locales: None,
            config: None,
        },
    )
    .await
    .expect_err("H1: owned mount on non-owning space must fail");
    assert!(matches!(
        wrong_owner_mount,
        ApiError::Coded {
            code: "mount_target_space_mismatch",
            ..
        }
    ));

    // H1: Cross-workspace entity IDOR blocked in create_link even when spoofing source_space_id.
    let idor_link = store::create_link(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceLinkRequest {
            source_kind: "work_item".to_string(),
            source_id: wi2_id.to_string(),
            source_space_id: Some(s1.space.id),
            target_kind: "space".to_string(),
            target_id: s1.space.id.to_string(),
            target_space_id: Some(s1.space.id),
            relation_type: "tracks".to_string(),
            metadata: None,
        },
    )
    .await
    .expect_err("H1: cross-workspace link must fail");
    assert!(
        matches!(
            idor_link,
            ApiError::Typed {
                kind: ApiErrorKind::NotFound,
                ..
            } | ApiError::NotFound(_)
        ),
        "got {idor_link:?}"
    );

    // H1: Spoofed source_space_id disagreeing with authoritative space fails with 400.
    let spoofed_space_link = store::create_link(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceLinkRequest {
            source_kind: "work_item".to_string(),
            source_id: wi1_id.to_string(),
            source_space_id: Some(s1_other.space.id),
            target_kind: "space".to_string(),
            target_id: s1.space.id.to_string(),
            target_space_id: Some(s1.space.id),
            relation_type: "tracks".to_string(),
            metadata: None,
        },
    )
    .await
    .expect_err("H1: mismatched source_space_id must fail");
    assert!(matches!(
        spoofed_space_link,
        ApiError::Coded {
            code: "link_space_mismatch",
            ..
        }
    ));

    // H2: Non-admin workspace member blocked from create_space, apply_preset, delete_space.
    let member_create = store::create_space(
        &state,
        &member1,
        None,
        ws1,
        CreateSpaceRequest {
            parent_id: None,
            node_kind: None,
            slug: None,
            name: "Unauthorized Space".to_string(),
            icon: None,
            inherit_acl: None,
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            create_backing_project: None,
            modules: None,
        },
    )
    .await
    .expect_err("H2: member cannot create space");
    assert!(
        matches!(
            member_create,
            ApiError::Typed {
                kind: ApiErrorKind::Forbidden,
                ..
            } | ApiError::Forbidden(_)
        ),
        "got {member_create:?}"
    );

    let member_preset = store::apply_preset(
        &state,
        &member1,
        None,
        ws1,
        ApplyPresetRequest {
            preset: "blank_diy".to_string(),
            region_code: None,
            default_locale: None,
        },
    )
    .await
    .expect_err("H2: member cannot apply preset");
    assert!(
        matches!(
            member_preset,
            ApiError::Typed {
                kind: ApiErrorKind::Forbidden,
                ..
            } | ApiError::Forbidden(_)
        ),
        "got {member_preset:?}"
    );

    let member_delete = store::delete_space(&state, &member1, None, ws1, s1_other.space.id)
        .await
        .expect_err("H2: member cannot delete space");
    assert!(
        matches!(
            member_delete,
            ApiError::Typed {
                kind: ApiErrorKind::Forbidden,
                ..
            } | ApiError::Forbidden(_)
        ),
        "got {member_delete:?}"
    );

    // M1: Non-member (owner2) gets uniform 404 "workspace not found" regardless of whether target link exists.
    let real_link = store::create_link(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceLinkRequest {
            source_kind: "work_item".to_string(),
            source_id: wi1_id.to_string(),
            source_space_id: None,
            target_kind: "space".to_string(),
            target_id: s1.space.id.to_string(),
            target_space_id: None,
            relation_type: "tracks".to_string(),
            metadata: None,
        },
    )
    .await
    .expect("create real link in ws1");

    let oracle_real = store::delete_link(&state, &owner2, None, ws1, real_link.id)
        .await
        .expect_err("M1: non-member delete_link on existing id must 404 workspace");
    let oracle_fake = store::delete_link(&state, &owner2, None, ws1, Uuid::new_v4())
        .await
        .expect_err("M1: non-member delete_link on random id must 404 workspace");
    assert!(
        matches!(
            oracle_real,
            ApiError::Typed {
                kind: ApiErrorKind::NotFound,
                ref message,
                ..
            } if message == "workspace not found"
        ),
        "got {oracle_real:?}"
    );
    assert!(
        matches!(
            oracle_fake,
            ApiError::Typed {
                kind: ApiErrorKind::NotFound,
                ref message,
                ..
            } if message == "workspace not found"
        ),
        "got {oracle_fake:?}"
    );

    // M2: `inherit_acl = false` hides space & its children & its links from non-admin member and blocks mutations.
    let isolated_parent = store::create_space(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceRequest {
            parent_id: None,
            node_kind: Some("space".to_string()),
            slug: Some("finance-vault".to_string()),
            name: "Finance Vault".to_string(),
            icon: None,
            inherit_acl: Some(false),
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            create_backing_project: Some(true),
            modules: None,
        },
    )
    .await
    .expect("create isolated parent");
    let isolated_child = store::create_space(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceRequest {
            parent_id: Some(isolated_parent.space.id),
            node_kind: Some("space".to_string()),
            slug: Some("payroll".to_string()),
            name: "Payroll".to_string(),
            icon: None,
            inherit_acl: Some(true),
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            create_backing_project: Some(true),
            modules: None,
        },
    )
    .await
    .expect("create isolated child");

    let isolated_link = store::create_link(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceLinkRequest {
            source_kind: "space".to_string(),
            source_id: isolated_child.space.id.to_string(),
            source_space_id: None,
            target_kind: "external".to_string(),
            target_id: "https://sylvode.org/payroll-policy".to_string(),
            target_space_id: None,
            relation_type: "references".to_string(),
            metadata: None,
        },
    )
    .await
    .expect("create link on isolated child");

    let member_tree = store::list_spaces(
        &state,
        &member1,
        None,
        ws1,
        ListSpacesQuery {
            region: None,
            locale: None,
            include_archived: None,
        },
    )
    .await
    .expect("member list_spaces");
    assert!(
        !member_tree
            .spaces
            .iter()
            .any(|s| s.id == isolated_parent.space.id || s.id == isolated_child.space.id),
        "M2: member must not see inherit_acl=false space or its descendants"
    );

    let member_links = store::list_links(
        &state,
        &member1,
        None,
        ws1,
        ListSpaceLinksQuery {
            source_kind: None,
            source_id: None,
            target_kind: None,
            target_id: None,
            entity_kind: None,
            entity_id: None,
            space_id: None,
            relation_type: None,
            limit: None,
        },
    )
    .await
    .expect("member list_links");
    assert!(
        !member_links.links.iter().any(|l| l.id == isolated_link.id),
        "M2: member must not see links touching isolated space"
    );

    let member_update_isolated = store::update_space(
        &state,
        &member1,
        None,
        ws1,
        isolated_child.space.id,
        UpdateSpaceRequest {
            parent_id: None,
            node_kind: None,
            slug: None,
            name: Some("Hacked Payroll".to_string()),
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
    .expect_err("M2: member cannot mutate isolated descendant");
    assert!(
        matches!(
            member_update_isolated,
            ApiError::Typed {
                kind: ApiErrorKind::Forbidden,
                ..
            } | ApiError::Forbidden(_)
        ),
        "got {member_update_isolated:?}"
    );

    // M3: System root mutation and mounting blocked for non-admin member.
    let owner_tree = store::list_spaces(
        &state,
        &owner1,
        None,
        ws1,
        ListSpacesQuery {
            region: None,
            locale: None,
            include_archived: None,
        },
    )
    .await
    .expect("owner list_spaces");
    let root_id = owner_tree.spaces.iter().find(|s| s.is_system_root).expect("root").id;

    let member_root_update = store::update_space(
        &state,
        &member1,
        None,
        ws1,
        root_id,
        UpdateSpaceRequest {
            parent_id: None,
            node_kind: None,
            slug: None,
            name: Some("Hijacked Root".to_string()),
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
    .expect_err("M3: member cannot update system root");
    assert!(
        matches!(
            member_root_update,
            ApiError::Typed {
                kind: ApiErrorKind::Forbidden,
                ..
            } | ApiError::Forbidden(_)
        ),
        "got {member_root_update:?}"
    );

    let member_root_mount = store::create_mount(
        &state,
        &member1,
        None,
        ws1,
        root_id,
        CreateMountRequest {
            module_kind: "flow".to_string(),
            target_id: None,
            source_space_id: None,
            mount_mode: Some("owned".to_string()),
            position: None,
            enabled: None,
            regions: None,
            locales: None,
            config: None,
        },
    )
    .await
    .expect_err("M3: member cannot attach mount to system root");
    assert!(
        matches!(
            member_root_mount,
            ApiError::Typed {
                kind: ApiErrorKind::Forbidden,
                ..
            } | ApiError::Forbidden(_)
        ),
        "got {member_root_mount:?}"
    );

    // M4: Unsafe scheme (`javascript:`) rejected on external link.
    let xss_link = store::create_link(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceLinkRequest {
            source_kind: "space".to_string(),
            source_id: s1.space.id.to_string(),
            source_space_id: None,
            target_kind: "external".to_string(),
            target_id: "javascript:alert(1)".to_string(),
            target_space_id: None,
            relation_type: "references".to_string(),
            metadata: None,
        },
    )
    .await
    .expect_err("M4: javascript: external link must be rejected");
    assert!(matches!(
        xss_link,
        ApiError::Coded {
            code: "link_external_url_invalid",
            ..
        }
    ));

    // H5: Workspace-scoped cleanup trigger deletes ONLY links in the deleted entity's workspace.
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO proposals (id, workspace_id, title, proposal_type, author_id, author_type, content) \
             VALUES ('PROP-TENANT-1', $1, 'Tenant 1 Proposal', 'feature', $2, 'human', 'body')",
            vec![ws1.into(), owner1_id.to_string().into()],
        ))
        .await
        .expect("insert proposal in ws1");

    let ws1_prop_link = store::create_link(
        &state,
        &owner1,
        None,
        ws1,
        CreateSpaceLinkRequest {
            source_kind: "space".to_string(),
            source_id: s1.space.id.to_string(),
            source_space_id: None,
            target_kind: "proposal".to_string(),
            target_id: "PROP-TENANT-1".to_string(),
            target_space_id: None,
            relation_type: "governed_by".to_string(),
            metadata: None,
        },
    )
    .await
    .expect("create proposal link in ws1");

    // Simulate a link row in ws2 carrying the same target_id text to verify workspace scoping.
    let ws2_link_id = Uuid::new_v4();
    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO sv_links (id, workspace_id, source_kind, source_id, source_space_id, target_kind, target_id, relation_type) \
             VALUES ($1, $2, 'space', $3, $4, 'proposal', 'PROP-TENANT-1', 'governed_by')",
            vec![
                ws2_link_id.into(),
                ws2.into(),
                s2.space.id.to_string().into(),
                s2.space.id.into(),
            ],
        ))
        .await
        .expect("insert ws2 link with same target_id");

    scratch
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM proposals WHERE id = 'PROP-TENANT-1'",
            vec![],
        ))
        .await
        .expect("delete proposal in ws1");

    let ws1_link_left = scratch
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM sv_links WHERE id = $1",
            vec![ws1_prop_link.id.into()],
        ))
        .await
        .expect("check ws1 link");
    assert!(ws1_link_left.is_none(), "H5: ws1 link must be cleaned up by trigger");

    let ws2_link_left = scratch
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM sv_links WHERE id = $1",
            vec![ws2_link_id.into()],
        ))
        .await
        .expect("check ws2 link");
    assert!(
        ws2_link_left.is_some(),
        "H5: trigger MUST NOT delete links belonging to a different workspace"
    );

    // L5: Archiving a space with active children fails cleanly.
    let archive_parent_err = store::update_space(
        &state,
        &owner1,
        None,
        ws1,
        isolated_parent.space.id,
        UpdateSpaceRequest {
            parent_id: None,
            node_kind: None,
            slug: None,
            name: None,
            icon: None,
            inherit_acl: None,
            region_code: None,
            default_locale: None,
            position: None,
            properties: None,
            archived_at: Some(Some(platform::timestamp::Timestamp::now())),
        },
    )
    .await
    .expect_err("L5: archiving space with active child must fail");
    assert!(matches!(
        archive_parent_err,
        ApiError::Coded {
            code: "space_has_active_children",
            ..
        }
    ));

    scratch.close().await;
}
