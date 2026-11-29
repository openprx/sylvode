use std::time::Duration;

use collab_core::{CollabEngine, NodeKind, Operation};
use platform::{
    app::AppState,
    config::{AppConfig, Secret},
};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    CountRow, EmbedFaultPoint, MAX_REBASE_ATTEMPTS, engine_at_head, execute_embed_with_fault, fail_next_projection_for,
    rebuild_typed_projections,
};
use crate::error::{ApiError, ApiErrorKind, ServerDrainingReason};
use crate::flow::collab::bootstrap;
use crate::flow::command::{
    CreateObjectInput, ExecuteCommandInput, create_object, create_object_with_collection_schema, execute_command,
};
use crate::flow::event_origin::{CommandOrigin, EventSurface};
use crate::flow::repository;

const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";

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
    let name = format!("sylvode_flow_collection_{label}");
    admin
        .execute_unprepared(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
        .await
        .expect("old scratch database drops");
    admin
        .execute_unprepared(&format!("CREATE DATABASE \"{name}\""))
        .await
        .expect("scratch database creates");
    let (prefix, _) = admin_url.rsplit_once('/')?;
    let db = Database::connect(format!("{prefix}/{name}"))
        .await
        .expect("scratch database connects");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations");
    let mut files = std::fs::read_dir(dir)
        .expect("migrations directory reads")
        .map(|entry| entry.expect("migration entry reads").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "sql"))
        .collect::<Vec<_>>();
    files.sort();
    for path in files {
        let sql = std::fs::read_to_string(&path).expect("migration reads");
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
            app_name: "flow-collection-test".to_string(),
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: Secret::new("postgres://unused/unused"),
            jwt_secret: Secret::new("flow-collection-test-secret"),
            jwt_access_ttl_seconds: 900,
            jwt_refresh_ttl_seconds: 3600,
            allow_insecure_cookies: false,
            collab_allowed_origins: Vec::new(),
        },
        db,
        flow_permission_cache: platform::app::FlowPermissionCacheSlot::default(),
    }
}

async fn exec(db: &DatabaseConnection, sql: &str, values: Vec<sea_orm::Value>) {
    db.execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .await
        .unwrap_or_else(|err| panic!("fixture SQL failed: {err}"));
}

async fn seed(state: &AppState) -> (Uuid, Uuid) {
    let workspace_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    exec(
        &state.db,
        "INSERT INTO users (id, email, password_hash, name, role, is_active) \
         VALUES ($1, $2, '!', 'owner', 'user', true)",
        vec![owner_id.into(), format!("{owner_id}@collection.test").into()],
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 'collections', $3)",
        vec![
            workspace_id.into(),
            format!("collection-{workspace_id}").into(),
            owner_id.into(),
        ],
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
        vec![workspace_id.into(), owner_id.into()],
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO flow_workspace_settings (workspace_id, flow_enabled, default_member_level) \
         VALUES ($1, true, 'edit') ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled, default_member_level = EXCLUDED.default_member_level",
        vec![workspace_id.into()],
    )
    .await;
    (workspace_id, owner_id)
}

async fn create_object_for(
    state: &AppState,
    workspace_id: Uuid,
    owner_id: Uuid,
    object_type: &str,
    title: &str,
) -> Uuid {
    create_object(
        state,
        CreateObjectInput {
            workspace_id,
            credential: crate::locks::WriteCredential::Session {
                user: owner_id,
                version: 0,
                expires_at: i64::MAX,
                session: None,
            },
            object_type: object_type.to_string(),
            project_id: None,
            parent_object_id: None,
            title: title.to_string(),
            idempotency_key: Uuid::new_v4().to_string(),
            message: None,
            origin: CommandOrigin::first_request_from(EventSurface::Rest),
        },
    )
    .await
    .expect("object creates")
    .object
    .id
}

async fn command(
    state: &AppState,
    owner_id: Uuid,
    object_id: Uuid,
    kind: &str,
    payload: Value,
    key: String,
) -> Result<crate::flow::model::AcceptedChange, crate::error::ApiError> {
    for retry in 0..=MAX_REBASE_ATTEMPTS {
        match execute_command(
            state,
            ExecuteCommandInput {
                object_id,
                actor_id: owner_id,
                principal_kind: "user".to_string(),
                role: "owner".to_string(),
                command_type: kind.to_string(),
                payload: payload.clone(),
                expected_frontier: None,
                idempotency_key: key.clone(),
                message: None,
                origin_client_id: format!("test:{owner_id}"),
                origin: CommandOrigin::first_request_from(EventSurface::Rest),
            },
        )
        .await
        {
            Ok(change) => return Ok(change),
            Err(error) => {
                let retry_after_ms = match &error {
                    ApiError::Typed {
                        kind: ApiErrorKind::ServerDraining(ServerDrainingReason::Contention),
                        details: Some(details),
                        ..
                    } => details.get("retry_after_ms").and_then(Value::as_u64).unwrap_or(0),
                    _ => 0,
                };
                if retry == MAX_REBASE_ATTEMPTS || retry_after_ms == 0 {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(retry_after_ms)).await;
            }
        }
    }
    Err(ApiError::internal())
}

#[tokio::test]
async fn flow_collection_commands_keep_stable_schema_ids_and_independent_record_documents() {
    let scratch = scratch_or_skip!("commands");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let collection_id = create_object_for(&state, workspace_id, owner_id, "collection", "Issues").await;
    let root = repository::fetch_workspace_navigator_root(&state.db, workspace_id)
        .await
        .expect("root query runs")
        .expect("root exists");
    let collection = repository::fetch_object_view(&state.db, collection_id)
        .await
        .expect("collection query runs")
        .expect("collection exists");
    assert_eq!(collection.parent_id, Some(root));

    let field_types = [
        ("text", json!("hello")),
        ("number", json!(3.5)),
        ("boolean", json!(true)),
        ("date", json!("2026-09-11T12:00:00Z")),
        ("select", json!("todo")),
        ("multi_select", json!(["a", "b"])),
        ("relation", json!([collection_id.to_string()])),
    ];
    let mut properties = serde_json::Map::new();
    let mut field_ids = Vec::new();
    for (index, (field_type, value)) in field_types.into_iter().enumerate() {
        let field_id = Uuid::new_v4();
        field_ids.push(field_id);
        properties.insert(field_id.to_string(), value);
        command(
            &state,
            owner_id,
            collection_id,
            "field_create",
            json!({
                "field_id": field_id,
                "label": format!("Field {index}"),
                "field_type": field_type,
                "index": index,
            }),
            Uuid::new_v4().to_string(),
        )
        .await
        .expect("field creates");
    }
    // The first attempt reaches the production transaction tail and fails after staging the
    // canonical document writes. A successful command therefore proves both that the
    // transient database error was retried and that its first transaction was rolled back.
    fail_next_projection_for(collection_id);
    command(
        &state,
        owner_id,
        collection_id,
        "field_update",
        json!({"field_id": field_ids[0], "label": "Renamed"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("field label updates");
    #[derive(FromQueryResult)]
    struct LabelRow {
        field_id: Uuid,
        label: String,
    }
    let label = LabelRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT field_id, label FROM flow_field_projections WHERE collection_id = $1 AND field_id = $2",
        vec![collection_id.into(), field_ids[0].into()],
    ))
    .one(&state.db)
    .await
    .expect("field projection query runs")
    .expect("field projection exists");
    assert_eq!(label.field_id, field_ids[0]);
    assert_eq!(label.label, "Renamed");

    for view_type in ["table", "board"] {
        command(
            &state,
            owner_id,
            collection_id,
            "view_create",
            json!({"view_id": Uuid::new_v4(), "name": view_type, "view_type": view_type}),
            Uuid::new_v4().to_string(),
        )
        .await
        .expect("view creates");
    }
    let mut records = Vec::new();
    for _ in 0..2 {
        let created = command(
            &state,
            owner_id,
            collection_id,
            "record_create",
            json!({"properties": properties, "body": "record body"}),
            Uuid::new_v4().to_string(),
        )
        .await
        .expect("record creates");
        records.push(created.object);
    }
    assert_ne!(records[0].id, records[1].id);
    assert_ne!(records[0].document_id, records[1].document_id);
    assert_ne!(records[0].document_id, collection.document_id);
    assert_ne!(records[1].document_id, collection.document_id);

    command(
        &state,
        owner_id,
        collection_id,
        "record_patch",
        json!({"record_id": records[0].id, "properties": {field_ids[1].to_string(): 42}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record patch commits");
    #[derive(FromQueryResult)]
    struct TypedRow {
        number_value: String,
        document_seq: i64,
    }
    let typed = TypedRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT number_value::text AS number_value, document_seq FROM flow_record_value_projections \
         WHERE record_id = $1 AND field_id = $2",
        vec![records[0].id.into(), field_ids[1].into()],
    ))
    .one(&state.db)
    .await
    .expect("typed projection query runs")
    .expect("typed projection exists");
    assert_eq!(typed.number_value, "42");
    assert_eq!(typed.document_seq, 1);

    let (other_workspace_id, other_owner_id) = seed(&state).await;
    let outside_page = create_object_for(&state, other_workspace_id, other_owner_id, "page", "Outside workspace").await;
    let cross_workspace = command(
        &state,
        owner_id,
        collection_id,
        "record_patch",
        json!({
            "record_id": records[0].id,
            "properties": {field_ids[6].to_string(): [outside_page.to_string()]}
        }),
        Uuid::new_v4().to_string(),
    )
    .await;
    assert!(
        cross_workspace.is_err(),
        "typed relation values must reject objects outside the Collection workspace"
    );
    command(
        &state,
        owner_id,
        collection_id,
        "field_archive",
        json!({"field_id": field_ids[0]}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("field archives");
    #[derive(FromQueryResult)]
    struct Count {
        count: i64,
    }
    let archived_values = Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS count FROM flow_record_value_projections \
         WHERE collection_id = $1 AND field_id = $2",
        vec![collection_id.into(), field_ids[0].into()],
    ))
    .one(&state.db)
    .await
    .expect("archived typed values query runs")
    .expect("archived typed values count exists");
    assert_eq!(archived_values.count, 0);
    command(
        &state,
        owner_id,
        collection_id,
        "record_patch",
        json!({"record_id": records[0].id, "properties": {field_ids[1].to_string(): 43}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record remains patchable after a field is archived");

    let generic_record = create_object(
        &state,
        CreateObjectInput {
            workspace_id,
            credential: crate::locks::WriteCredential::Session {
                user: owner_id,
                version: 0,
                expires_at: i64::MAX,
                session: None,
            },
            object_type: "record".to_string(),
            project_id: None,
            parent_object_id: Some(collection_id),
            title: "forbidden".to_string(),
            idempotency_key: Uuid::new_v4().to_string(),
            message: None,
            origin: CommandOrigin::first_request_from(EventSurface::Rest),
        },
    )
    .await;
    assert!(generic_record.is_err(), "generic object create must reject Record");
    scratch.drop_self().await;
}

#[tokio::test]
async fn collection_commands_emit_the_frozen_semantic_event_family() {
    #[derive(FromQueryResult)]
    struct EventRow {
        event_type: String,
        aggregate_type: String,
        aggregate_id: String,
        payload: Value,
        dispatch_event_type: String,
        document_id: Option<Uuid>,
        accepted_seq: Option<i64>,
    }
    async fn event(db: &DatabaseConnection, id: Uuid) -> EventRow {
        EventRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT b.event_type, b.aggregate_type, b.aggregate_id, b.payload, \
                    d.event_type AS dispatch_event_type, d.document_id, d.accepted_seq \
             FROM business_events b JOIN event_dispatch d ON d.event_id = b.id WHERE b.id = $1",
            vec![id.into()],
        ))
        .one(db)
        .await
        .expect("semantic event query runs")
        .expect("semantic event exists")
    }

    let scratch = scratch_or_skip!("semantic_events");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let collection_id = create_object_for(&state, workspace_id, owner_id, "collection", "Events").await;
    let field_id = Uuid::new_v4();
    let field_create_key = Uuid::new_v4().to_string();
    let mut field_events = Vec::new();
    let mut field_event_ids = Vec::new();
    for (kind, payload, key) in [
        (
            "field_create",
            json!({"field_id": field_id, "label": "Name", "field_type": "text"}),
            field_create_key.clone(),
        ),
        (
            "field_update",
            json!({"field_id": field_id, "label": "Renamed"}),
            Uuid::new_v4().to_string(),
        ),
        (
            "field_reorder",
            json!({"field_id": field_id, "index": 0}),
            Uuid::new_v4().to_string(),
        ),
        (
            "field_archive",
            json!({"field_id": field_id}),
            Uuid::new_v4().to_string(),
        ),
    ] {
        let changed = command(&state, owner_id, collection_id, kind, payload, key)
            .await
            .expect("field command succeeds");
        field_event_ids.push(changed.event_id);
        field_events.push(event(&state.db, changed.event_id).await);
    }
    assert_eq!(field_events.len(), 4);
    for (row, change_kind) in field_events.iter().zip(["create", "update", "reorder", "archive"]) {
        assert_eq!(row.event_type, "flow.schema.changed");
        assert_eq!(row.aggregate_type, "flow_collection");
        assert_eq!(row.aggregate_id, collection_id.to_string());
        assert_eq!(row.payload["field_id"], json!(field_id));
        assert_eq!(row.payload["change_kind"], json!(change_kind));
        assert!(row.payload["schema_seq"].as_i64().is_some());
        assert_eq!(row.dispatch_event_type, row.event_type);
        assert_eq!(row.document_id, None);
        assert_eq!(row.accepted_seq, None);
    }
    let replay = command(
        &state,
        owner_id,
        collection_id,
        "field_create",
        json!({"field_id": field_id, "label": "Name", "field_type": "text"}),
        field_create_key,
    )
    .await
    .expect("semantic command replay succeeds");
    assert_eq!(replay.event_id, field_event_ids[0]);

    let view_id = Uuid::new_v4();
    let view_create = command(
        &state,
        owner_id,
        collection_id,
        "view_create",
        json!({"view_id": view_id, "name": "Main", "view_type": "table"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("view creates");
    let second_view_id = Uuid::new_v4();
    let second_view = command(
        &state,
        owner_id,
        collection_id,
        "view_create",
        json!({"view_id": second_view_id, "name": "Second", "view_type": "board", "index": 1}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("second view creates");
    let view_update = command(
        &state,
        owner_id,
        collection_id,
        "view_update",
        json!({"view_id": view_id, "name": "Renamed"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("view updates");
    let view_reorder = command(
        &state,
        owner_id,
        collection_id,
        "view_reorder",
        json!({"view_id": second_view_id, "index": 0}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("view reorders");
    for (id, expected_type) in [
        (view_create.event_id, "flow.view.created"),
        (second_view.event_id, "flow.view.created"),
        (view_update.event_id, "flow.view.updated"),
        (view_reorder.event_id, "flow.view.reordered"),
    ] {
        let row = event(&state.db, id).await;
        assert_eq!(row.event_type, expected_type);
        assert_eq!(row.aggregate_type, "flow_view");
        assert!(
            matches!(row.payload["view_id"].as_str(), Some(raw) if raw == view_id.to_string() || raw == second_view_id.to_string())
        );
        assert_eq!(row.payload["view_id"].as_str(), Some(row.aggregate_id.as_str()));
        assert!(row.payload["schema_seq"].as_i64().is_some());
        assert_eq!(row.dispatch_event_type, row.event_type);
        assert_eq!((row.document_id, row.accepted_seq), (None, None));
    }

    let active_field_id = Uuid::new_v4();
    command(
        &state,
        owner_id,
        collection_id,
        "field_create",
        json!({"field_id": active_field_id, "label": "Active", "field_type": "text"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("active field creates");
    let created = command(
        &state,
        owner_id,
        collection_id,
        "record_create",
        json!({"properties": {active_field_id.to_string(): "secret"}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record creates");
    let patched = command(
        &state,
        owner_id,
        collection_id,
        "record_patch",
        json!({"record_id": created.object.id, "properties": {active_field_id.to_string(): "new secret"}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record patches");
    let archived = command(
        &state,
        owner_id,
        collection_id,
        "record_archive",
        json!({"record_id": created.object.id}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record archives");
    for (id, expected_type) in [
        (created.event_id, "flow.record.created"),
        (patched.event_id, "flow.record.updated"),
        (archived.event_id, "flow.record.archived"),
    ] {
        let row = event(&state.db, id).await;
        assert_eq!(row.event_type, expected_type);
        assert_eq!(row.aggregate_type, "flow_record");
        assert_eq!(row.aggregate_id, created.object.id.to_string());
        assert_eq!(row.dispatch_event_type, row.event_type);
        assert_eq!((row.document_id, row.accepted_seq), (None, None));
        let encoded = serde_json::to_string(&row.payload).expect("event payload serializes");
        assert!(
            !encoded.contains("secret"),
            "semantic event payload leaked record values"
        );
    }
    scratch.drop_self().await;
}

#[derive(FromQueryResult, Debug, PartialEq, Eq)]
struct OrphanCounts {
    collections: i64,
    page_blocks: i64,
    page_updates: i64,
    embeds: i64,
    dispatches: i64,
}

async fn orphan_counts(db: &DatabaseConnection, page_document_id: Uuid) -> OrphanCounts {
    OrphanCounts::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT \
           (SELECT count(*) FROM flow_objects WHERE object_type = 'collection') AS collections, \
           (SELECT count(*) FROM flow_object_projections p, \
              LATERAL jsonb_each(p.state->'nodes') node \
             WHERE p.object_id = (SELECT object_id FROM collab_documents WHERE id = $1) \
               AND node.value->>'deleted' = 'false') AS page_blocks, \
           (SELECT count(*) FROM collab_updates WHERE document_id = $1) AS page_updates, \
           (SELECT count(*) FROM flow_relations WHERE relation_type = 'embeds') AS embeds, \
           (SELECT count(*) FROM event_dispatch) AS dispatches",
        vec![page_document_id.into()],
    ))
    .one(db)
    .await
    .expect("orphan counts query runs")
    .expect("orphan counts returns one row")
}

#[tokio::test]
async fn flow_collection_atomic_create_each_fault_point_rolls_back_every_orphan_class() {
    let scratch = scratch_or_skip!("faults");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    for fault in [
        EmbedFaultPoint::Object,
        EmbedFaultPoint::Document,
        EmbedFaultPoint::Block,
        EmbedFaultPoint::Relation,
        EmbedFaultPoint::Dispatch,
    ] {
        let page_id = create_object_for(&state, workspace_id, owner_id, "page", "Embed host").await;
        let page = repository::fetch_object_view(&state.db, page_id)
            .await
            .expect("page query runs")
            .expect("page exists");
        let before = orphan_counts(&state.db, page.document_id).await;
        let input = ExecuteCommandInput {
            object_id: page_id,
            actor_id: owner_id,
            principal_kind: "user".to_string(),
            role: "owner".to_string(),
            command_type: "create_collection_embed".to_string(),
            payload: json!({"title": "Embedded"}),
            expected_frontier: None,
            idempotency_key: Uuid::new_v4().to_string(),
            message: None,
            origin_client_id: format!("fault:{owner_id}"),
            origin: CommandOrigin::first_request_from(EventSurface::Rest),
        };
        let epoch = crate::flow::collab::authz::read_epoch(&state.db, workspace_id)
            .await
            .expect("epoch reads");
        let result = execute_embed_with_fault(&state, &input, workspace_id, &page, epoch, fault).await;
        assert!(result.is_err(), "fault {fault:?} must abort the command");
        let after = orphan_counts(&state.db, page.document_id).await;
        assert_eq!(after, before, "fault {fault:?} left an orphan row");
    }
    scratch.drop_self().await;
}

#[tokio::test]
async fn flow_collection_typed_projection_failure_rolls_back_the_record_accepted_update() {
    #[derive(FromQueryResult, Debug, PartialEq, Eq)]
    struct RecordState {
        head_seq: i64,
        properties: Value,
    }

    let scratch = scratch_or_skip!("typed_atomic");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let collection_id = create_object_for(&state, workspace_id, owner_id, "collection", "Atomic typed").await;
    let field_id = Uuid::new_v4();
    command(
        &state,
        owner_id,
        collection_id,
        "field_create",
        json!({"field_id": field_id, "label": "Count", "field_type": "number"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("field creates");
    let record = command(
        &state,
        owner_id,
        collection_id,
        "record_create",
        json!({"properties": {field_id.to_string(): 1}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record creates")
    .object;
    let before = RecordState::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT cd.head_seq, rp.properties FROM collab_documents cd \
         JOIN flow_record_projections rp ON rp.document_id = cd.id WHERE rp.record_id = $1",
        vec![record.id.into()],
    ))
    .one(&state.db)
    .await
    .expect("record state query runs")
    .expect("record state exists");
    state
        .db
        .execute_unprepared(
            "CREATE FUNCTION test_fail_typed_projection() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN RAISE EXCEPTION 'injected typed projection failure'; END $$; \
             CREATE TRIGGER test_fail_typed_projection BEFORE INSERT ON flow_record_value_projections \
             FOR EACH ROW EXECUTE FUNCTION test_fail_typed_projection()",
        )
        .await
        .expect("failure trigger installs");
    let rejected = command(
        &state,
        owner_id,
        collection_id,
        "record_patch",
        json!({"record_id": record.id, "properties": {field_id.to_string(): 2}}),
        Uuid::new_v4().to_string(),
    )
    .await;
    assert!(
        rejected.is_err(),
        "projection failure must reject the whole accepted update"
    );
    let after = RecordState::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT cd.head_seq, rp.properties FROM collab_documents cd \
         JOIN flow_record_projections rp ON rp.document_id = cd.id WHERE rp.record_id = $1",
        vec![record.id.into()],
    ))
    .one(&state.db)
    .await
    .expect("record state query runs")
    .expect("record state exists");
    assert_eq!(
        after, before,
        "record head and typed projection must roll back together"
    );
    scratch.drop_self().await;
}

#[tokio::test]
async fn typed_projection_rebuild_matches_canonical() {
    #[derive(Debug, FromQueryResult, PartialEq)]
    struct ProjectionRow {
        record_id: Uuid,
        properties: Value,
        values: Value,
    }

    async fn projection_rows(db: &DatabaseConnection, collection_id: Uuid) -> Vec<ProjectionRow> {
        ProjectionRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT rp.record_id, rp.properties, COALESCE(jsonb_object_agg(v.field_id::text, \
             COALESCE(to_jsonb(v.number_value), to_jsonb(v.text_value))) \
             FILTER (WHERE v.field_id IS NOT NULL), '{}'::jsonb) AS values \
             FROM flow_record_projections rp LEFT JOIN flow_record_value_projections v \
             ON v.record_id = rp.record_id WHERE rp.collection_id = $1 \
             GROUP BY rp.record_id, rp.properties ORDER BY rp.record_id",
            vec![collection_id.into()],
        ))
        .all(db)
        .await
        .expect("projection rows query runs")
    }

    #[derive(FromQueryResult)]
    struct CanonicalDocumentRow {
        record_id: Uuid,
        document_id: Uuid,
    }

    async fn canonical_rows(state: &AppState, collection_id: Uuid) -> Vec<ProjectionRow> {
        let documents = CanonicalDocumentRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT record_id, document_id FROM flow_record_projections \
             WHERE collection_id = $1 ORDER BY record_id",
            vec![collection_id.into()],
        ))
        .all(&state.db)
        .await
        .expect("canonical document registry query runs");
        let mut rows = Vec::with_capacity(documents.len());
        for document in documents {
            let boot = bootstrap::load(&state.db, document.document_id)
                .await
                .expect("canonical Record document loads");
            let semantic = engine_at_head(&boot)
                .expect("canonical Record engine loads")
                .semantic_snapshot()
                .expect("canonical Record semantic snapshot reads");
            let properties = semantic
                .nodes
                .iter()
                .filter(|(_, node)| node.kind == NodeKind::RecordProperty && !node.deleted)
                .map(|(field_id, node)| {
                    let value = node.properties.get("value").expect("canonical property has a value");
                    (
                        field_id.to_string(),
                        serde_json::from_str(value).expect("canonical property value is JSON"),
                    )
                })
                .collect::<serde_json::Map<_, _>>();
            rows.push(ProjectionRow {
                record_id: document.record_id,
                properties: Value::Object(properties.clone()),
                values: Value::Object(properties),
            });
        }
        rows
    }

    let scratch = scratch_or_skip!("projection_rebuild");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let collection_id = create_object_for(&state, workspace_id, owner_id, "collection", "Rebuild").await;
    let number_id = Uuid::new_v4();
    let text_id = Uuid::new_v4();
    for (field_id, label, field_type) in [(number_id, "Count", "number"), (text_id, "Title", "text")] {
        command(
            &state,
            owner_id,
            collection_id,
            "field_create",
            json!({"field_id": field_id, "label": label, "field_type": field_type}),
            Uuid::new_v4().to_string(),
        )
        .await
        .expect("field creates");
    }
    for (count, title) in [(7, "seven"), (11, "eleven"), (19, "nineteen")] {
        command(
            &state,
            owner_id,
            collection_id,
            "record_create",
            json!({"properties": {number_id.to_string(): count, text_id.to_string(): title}}),
            Uuid::new_v4().to_string(),
        )
        .await
        .expect("record creates");
    }
    let expected = canonical_rows(&state, collection_id).await;
    exec(
        &state.db,
        "UPDATE flow_record_projections SET properties = '{}'::jsonb WHERE collection_id = $1",
        vec![collection_id.into()],
    )
    .await;
    exec(
        &state.db,
        "DELETE FROM flow_record_value_projections WHERE collection_id = $1",
        vec![collection_id.into()],
    )
    .await;
    let rebuilt = rebuild_typed_projections(&state, collection_id)
        .await
        .expect("canonical rebuild succeeds");
    assert_eq!(rebuilt.record_count, 3);
    assert_eq!(rebuilt.field_count, 2);
    assert_eq!(rebuilt.value_count, 6);
    assert_eq!(
        projection_rows(&state.db, collection_id).await,
        expected,
        "rebuilt typed rows must match values decoded independently from canonical Record documents"
    );
    scratch.drop_self().await;
}

// ---------------------------------------------------------------------------------------------
// Record reads, value and option validation, embed position
// ---------------------------------------------------------------------------------------------

async fn collection_member(state: &AppState, workspace_id: Uuid) -> Uuid {
    let member_id = Uuid::new_v4();
    exec(
        &state.db,
        "INSERT INTO users (id, email, password_hash, name, role, is_active) \
         VALUES ($1, $2, '!', 'member', 'user', true)",
        vec![member_id.into(), format!("{member_id}@collection.test").into()],
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
        vec![workspace_id.into(), member_id.into()],
    )
    .await;
    member_id
}

fn refusal_reason(error: &ApiError) -> (ApiErrorKind, Option<String>, Option<String>) {
    let details = match error {
        ApiError::Typed { details, .. } => details.clone(),
        _ => None,
    };
    let text = |key: &str| {
        details
            .as_ref()
            .and_then(|details| details.get(key))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    (error.kind(), text("reason"), text("field_id"))
}

/// `config.options` of a `select`/`multi_select` field must be an array of distinct,
/// non-empty strings, on `field_create`, `field_update` and an initial schema.
#[tokio::test]
async fn select_options_config_is_validated() {
    let scratch = scratch_or_skip!("surface_select_options");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let collection_id = create_object_for(&state, workspace_id, owner_id, "collection", "Options").await;
    for field_type in ["select", "multi_select"] {
        for options in [
            json!([1, 2]),
            json!(["a", ""]),
            json!(["a", "a"]),
            json!("a"),
            json!(["a", null]),
        ] {
            let refused = command(
                &state,
                owner_id,
                collection_id,
                "field_create",
                json!({"field_id": Uuid::new_v4(), "label": "Bad options", "field_type": field_type, "config": {"options": options.clone()}}),
                Uuid::new_v4().to_string(),
            )
            .await
            .expect_err("malformed options are refused");
            assert_eq!(
                refused.kind(),
                ApiErrorKind::InvalidUpdate,
                "{field_type} {options}: {refused:?}"
            );
        }
    }
    let field_id = Uuid::new_v4();
    command(
        &state,
        owner_id,
        collection_id,
        "field_create",
        json!({"field_id": field_id, "label": "Status", "field_type": "select", "config": {"options": ["todo", "done"]}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("well-formed options are accepted");
    let refused_update = command(
        &state,
        owner_id,
        collection_id,
        "field_update",
        json!({"field_id": field_id, "config": {"options": ["todo", "todo"]}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect_err("field_update refuses duplicate options");
    assert_eq!(refused_update.kind(), ApiErrorKind::InvalidUpdate, "{refused_update:?}");
    let refused_schema = create_object_with_collection_schema(
        &state,
        CreateObjectInput {
            workspace_id,
            credential: crate::locks::WriteCredential::Session {
                user: owner_id,
                version: 0,
                expires_at: i64::MAX,
                session: None,
            },
            object_type: "collection".to_string(),
            project_id: None,
            parent_object_id: None,
            title: "Bad initial options".to_string(),
            idempotency_key: Uuid::new_v4().to_string(),
            message: None,
            origin: CommandOrigin::first_request_from(EventSurface::Rest),
        },
        json!({"initial_fields": [{
            "field_id": Uuid::new_v4(), "label": "Status", "field_type": "select",
            "config": {"options": ["x", ""]}, "index": 0
        }]}),
    )
    .await
    .expect_err("an initial schema with malformed options is refused");
    assert_eq!(refused_schema.kind(), ApiErrorKind::InvalidUpdate, "{refused_schema:?}");
    scratch.drop_self().await;
}

#[tokio::test]
async fn editor_block_embed_anchor_is_explicitly_refused_without_a_write() {
    let scratch = scratch_or_skip!("surface_editor_embed_after");
    let state = state_for(scratch.db.clone());
    let (workspace, owner) = seed(&state).await;
    let page = create_object_for(&state, workspace, owner, "page", "Editor embed host").await;
    let inserted = command(
        &state,
        owner,
        page,
        "insert_block",
        json!({"block_id": "editor-anchor", "index": 0, "text": "Editor block"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("editor block inserts");
    let refused = command(
        &state,
        owner,
        page,
        "create_collection_embed",
        json!({"title": "Editor embed", "after_block_id": "editor-anchor"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect_err("current editor anchors do not support relative embed placement");
    assert_eq!(
        refusal_reason(&refused).1.as_deref(),
        Some("editor_relative_embed_position_unsupported")
    );
    let head = repository::fetch_object_view(&state.db, page).await.unwrap().unwrap();
    assert_eq!(head.document_seq, inserted.accepted_seq);
    scratch.drop_self().await;
}

async fn page_root_blocks(state: &AppState, page_id: Uuid) -> Vec<String> {
    let page = repository::fetch_object_view(&state.db, page_id)
        .await
        .expect("page reads")
        .expect("page exists");
    let boot = bootstrap::load(&state.db, page.document_id).await.expect("page loads");
    let snapshot = engine_at_head(&boot)
        .expect("page engine loads")
        .semantic_snapshot()
        .expect("semantic snapshot reads");
    let mut roots = snapshot
        .nodes
        .iter()
        .filter(|(_, node)| node.parent.is_none() && !node.deleted)
        .map(|(id, node)| (node.order_key.clone(), id.to_string()))
        .collect::<Vec<_>>();
    roots.sort();
    roots.into_iter().map(|(_, id)| id).collect()
}

/// `create_collection_embed` honours `after_block_id` (inserted right after that
/// block), appends without it, refuses an unknown block id with `invalid_update` and writes
/// nothing, and treats `after_block_id` as part of the idempotent request body.
#[tokio::test]
async fn create_collection_embed_inserts_after_the_named_block() {
    let scratch = scratch_or_skip!("surface_embed_after");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let page_id = create_object_for(&state, workspace_id, owner_id, "page", "Embed host").await;
    // The relative placement contract is supported by the legacy tree renderer.
    // Attach a historical head to this freshly created fixture before driving commands.
    let mut legacy = collab_core::LoroCollabEngine::new_empty(71);
    legacy.set_title("Embed host").expect("fixture title succeeds");
    for (index, block) in ["b1", "b2"].into_iter().enumerate() {
        legacy
            .apply_operation(&Operation::CreateNode {
                id: block.into(),
                parent: None,
                index: u32::try_from(index).expect("fixture index fits"),
                kind: NodeKind::Block,
            })
            .expect("legacy block fixture inserts");
    }
    let snapshot = legacy.export_snapshot().expect("fixture snapshot exports");
    let frontier = legacy.frontier().as_bytes().to_vec();
    let semantic = legacy.semantic_snapshot().expect("fixture semantics");
    let projection = crate::flow::projection::state_json(&semantic).expect("fixture projection");
    state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "WITH fixture AS (
            UPDATE collab_documents SET snapshot=$2,snapshot_checksum=$3,snapshot_frontier=$4,head_frontier=$4
            WHERE object_id=$1 AND head_seq=0 RETURNING object_id
         )
         UPDATE flow_object_projections SET state=$5,document_frontier=$4
         WHERE object_id IN (SELECT object_id FROM fixture)",
            vec![
                page_id.into(),
                snapshot.clone().into(),
                bootstrap::content_hash(&snapshot).into(),
                frontier.into(),
                projection.into(),
            ],
        ))
        .await
        .expect("legacy fixture installs");
    assert_eq!(page_root_blocks(&state, page_id).await, ["b1", "b2"]);

    let key = Uuid::new_v4().to_string();
    let payload = json!({"title": "After b1", "after_block_id": "b1"});
    let placed = command(
        &state,
        owner_id,
        page_id,
        "create_collection_embed",
        payload.clone(),
        key.clone(),
    )
    .await
    .expect("embed after b1 creates");
    let block_id = placed.command_result.as_ref().expect("command result")["block_id"]
        .as_str()
        .expect("block id")
        .to_string();
    assert_eq!(page_root_blocks(&state, page_id).await, ["b1", block_id.as_str(), "b2"]);
    let replay = command(
        &state,
        owner_id,
        page_id,
        "create_collection_embed",
        payload,
        key.clone(),
    )
    .await
    .expect("identical request replays");
    assert_eq!(replay.command_result, placed.command_result);
    let drift = command(
        &state,
        owner_id,
        page_id,
        "create_collection_embed",
        json!({"title": "After b1", "after_block_id": "b2"}),
        key,
    )
    .await
    .expect_err("a different after_block_id under the same key is body drift");
    assert_eq!(
        refusal_reason(&drift).1.as_deref(),
        Some("idempotency_key_body_drift"),
        "{drift:?}"
    );

    let appended = command(
        &state,
        owner_id,
        page_id,
        "create_collection_embed",
        json!({"title": "Appended"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("embed without after_block_id appends");
    let appended_block = appended.command_result.as_ref().expect("command result")["block_id"]
        .as_str()
        .expect("block id")
        .to_string();
    assert_eq!(
        page_root_blocks(&state, page_id).await,
        ["b1", block_id.as_str(), "b2", appended_block.as_str()]
    );

    let collections_before = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS count FROM flow_objects WHERE object_type = 'collection'",
        vec![],
    ))
    .one(&state.db)
    .await
    .expect("count runs")
    .expect("count row");
    let refused = command(
        &state,
        owner_id,
        page_id,
        "create_collection_embed",
        json!({"title": "Nowhere", "after_block_id": "no-such-block"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect_err("an unknown after_block_id is refused");
    assert_eq!(refused.kind(), ApiErrorKind::InvalidUpdate, "{refused:?}");
    let collections_after = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS count FROM flow_objects WHERE object_type = 'collection'",
        vec![],
    ))
    .one(&state.db)
    .await
    .expect("count runs")
    .expect("count row");
    assert_eq!(
        collections_after.count, collections_before.count,
        "a refused embed writes nothing"
    );
    assert_eq!(page_root_blocks(&state, page_id).await.len(), 4);
    scratch.drop_self().await;
}

async fn export_bytes(
    state: &AppState,
    scope: crate::flow::export::ExportScope,
    format: &str,
    principal: &crate::flow::export::ExportPrincipal,
) -> Result<Vec<u8>, ApiError> {
    let receipt = crate::flow::export::create_package_export(
        &state.db,
        &crate::flow::export::CreateExportRequest {
            object_types: None,
            scope,
            format: format.to_string(),
            at_seq: None,
            include_history: false,
            idempotency_key: Uuid::new_v4().to_string(),
            source_head: "0123456789abcdef0123456789abcdef01234567".to_string(),
            principal: principal.clone(),
        },
    )
    .await?;
    assert_eq!(receipt.status, "completed", "{receipt:?}");
    let (bytes, _, _) = crate::flow::export::download_package_export(&state.db, receipt.job_id, principal).await?;
    Ok(bytes)
}

/// Rendered typed exports retain current field secrecy. Following the scope migration
/// baseline audit, NEW raw typed packages are refused for both object and scope selections
/// until validated typed roundtrip exists; existing files/IDs are not destroyed.
#[tokio::test]
async fn exports_of_a_secret_record_apply_field_secrecy_on_every_format() {
    let scratch = scratch_or_skip!("export_field_secrecy");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let member_id = collection_member(&state, workspace_id).await;
    let collection_id = create_object_for(&state, workspace_id, owner_id, "collection", "Restricted export").await;
    let salary = Uuid::new_v4();
    let diagnosis = Uuid::new_v4();
    for (field_id, label, field_type) in [(salary, "Salary", "number"), (diagnosis, "Diagnosis", "text")] {
        command(
            &state,
            owner_id,
            collection_id,
            "field_create",
            json!({"field_id": field_id, "label": label, "field_type": field_type, "config": {"restricted": true}}),
            Uuid::new_v4().to_string(),
        )
        .await
        .expect("restricted field creates");
    }
    let record = command(
        &state,
        owner_id,
        collection_id,
        "record_create",
        json!({"properties": {salary.to_string(): 731_001, diagnosis.to_string(): "SECRETDIAG"}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record creates")
    .object;
    command(
        &state,
        owner_id,
        collection_id,
        "record_patch",
        json!({"record_id": record.id, "properties": {salary.to_string(): 731_002}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("record patches");
    let plain_collection = create_object_for(&state, workspace_id, owner_id, "collection", "Plain export").await;
    let plain_field = Uuid::new_v4();
    command(
        &state,
        owner_id,
        plain_collection,
        "field_create",
        json!({"field_id": plain_field, "label": "Name", "field_type": "text"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("plain field creates");
    let plain_record = command(
        &state,
        owner_id,
        plain_collection,
        "record_create",
        json!({"properties": {plain_field.to_string(): "PLAINEXPORT"}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("plain record creates")
    .object;

    let member = crate::flow::export::ExportPrincipal {
        id: member_id,
        kind: "user".to_string(),
        role: "member".to_string(),
        workspace_export_capability: false,
    };
    let secrets = ["SECRETDIAG", "731001", "731002"];
    let leaks = |bytes: &[u8]| -> Vec<&str> {
        secrets
            .iter()
            .copied()
            .filter(|secret| bytes.windows(secret.len()).any(|window| window == secret.as_bytes()))
            .collect()
    };
    for format in ["json", "markdown", "csv"] {
        let bytes = export_bytes(
            &state,
            crate::flow::export::ExportScope::Object(record.id),
            format,
            &member,
        )
        .await
        .unwrap_or_else(|error| panic!("{format} export of a secret record runs: {error:?}"));
        assert!(
            leaks(&bytes).is_empty(),
            "{format} export leaked {:?}: {}",
            leaks(&bytes),
            String::from_utf8_lossy(&bytes)
        );
        if format == "json" {
            let body: Value = serde_json::from_slice(&bytes).expect("json export parses");
            assert_eq!(
                body["semantic_content"],
                json!({}),
                "same redaction as the records query"
            );
        }
    }
    let refused = export_bytes(
        &state,
        crate::flow::export::ExportScope::Object(record.id),
        "package",
        &member,
    )
    .await
    .expect_err("a package of a secret record is refused");
    let (kind, reason, _) = refusal_reason(&refused);
    assert_eq!(kind, ApiErrorKind::UnsupportedFormat, "{refused:?}");
    assert_eq!(
        reason.as_deref(),
        Some("typed_package_roundtrip_unsupported"),
        "{refused:?}"
    );

    // Control: the open Record keeps its content in json.
    let plain_json = export_bytes(
        &state,
        crate::flow::export::ExportScope::Object(plain_record.id),
        "json",
        &member,
    )
    .await
    .expect("plain record json export runs");
    assert!(String::from_utf8_lossy(&plain_json).contains("PLAINEXPORT"));

    // Scope defaults cannot silently skip unsupported typed resources.
    let owner = crate::flow::export::ExportPrincipal {
        id: owner_id,
        kind: "user".into(),
        role: "owner".into(),
        workspace_export_capability: false,
    };
    let refused = export_bytes(
        &state,
        crate::flow::export::ExportScope::Workspace {
            workspace_id,
            project_id: None,
        },
        "package",
        &owner,
    )
    .await
    .expect_err("raw typed scope package is refused");
    let (kind, reason, _) = refusal_reason(&refused);
    assert_eq!(kind, ApiErrorKind::UnsupportedFormat);
    assert_eq!(reason.as_deref(), Some("typed_package_roundtrip_unsupported"));
    scratch.drop_self().await;
}

/// A relation value that names the same in-workspace object twice is a valid value: the
/// workspace check counts distinct ids, so a repeated id is not mistaken for one outside the
/// workspace (`invalid_field_value`). An id that really is missing is still refused.
#[tokio::test]
async fn a_relation_value_repeating_an_id_is_not_invalid_field_value() {
    let scratch = scratch_or_skip!("relation_duplicate_ids");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed(&state).await;
    let collection_id = create_object_for(&state, workspace_id, owner_id, "collection", "Relations").await;
    let target = create_object_for(&state, workspace_id, owner_id, "page", "Target").await;
    let relation_field = Uuid::new_v4();
    command(
        &state,
        owner_id,
        collection_id,
        "field_create",
        json!({"field_id": relation_field, "label": "Links", "field_type": "relation"}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("relation field creates");
    command(
        &state,
        owner_id,
        collection_id,
        "record_create",
        json!({"properties": {relation_field.to_string(): [target.to_string(), target.to_string()]}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect("a repeated in-workspace id is accepted");
    let refused = command(
        &state,
        owner_id,
        collection_id,
        "record_create",
        json!({"properties": {relation_field.to_string(): [target.to_string(), Uuid::new_v4().to_string()]}}),
        Uuid::new_v4().to_string(),
    )
    .await
    .expect_err("an id outside the workspace is refused");
    let (kind, reason, field_id) = refusal_reason(&refused);
    assert_eq!(kind, ApiErrorKind::InvalidUpdate, "{refused:?}");
    assert_eq!(reason.as_deref(), Some("invalid_field_value"), "{refused:?}");
    assert_eq!(field_id, Some(relation_field.to_string()), "{refused:?}");
    scratch.drop_self().await;
}
