#![cfg(test)]

use collab_core::{CollabEngine, LoroCollabEngine, NodeId, NodeKind, Operation};
use platform::{
    app::AppState,
    config::{AppConfig, Secret},
};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde_json::Value;
use std::time::Duration;
use uuid::Uuid;

use super::{AcceptOutcome, SnapshotAdvancer, UpdateRequest, accept_update, install_two_writer_prepared_pause};
use crate::flow::collab::authz;
use crate::flow::collab::bootstrap;
use crate::flow::collab::bootstrap::fetch_update_range;
use crate::flow::collab::cache::WarmCache;
use crate::flow::collab::coordinator::DocumentCoordinator;
use crate::flow::collab::frame::{RejectedCode, SERVER_REJECTED_REASON_DATABASE, WriteState};
use crate::flow::collab::limits::MAX_REBASE_ATTEMPTS;
use crate::flow::collab::registry::SessionRegistry;
use crate::flow::command::{CreateObjectInput, ExecuteCommandInput, create_object, execute_command};

const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";

struct Scratch {
    db: DatabaseConnection,
    name: String,
    admin_url: String,
}

/// Records every `tracing` event emitted on the installing thread, in order, so a failing
/// assertion can name *why* a write was refused: `accept_update` reports a contention reason
/// and the underlying database error through `tracing` only, never on the returned outcome.
#[derive(Clone)]
struct CapturedEvents {
    started: std::time::Instant,
    lines: std::sync::Arc<parking_lot::Mutex<Vec<String>>>,
}

impl CapturedEvents {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            lines: std::sync::Arc::default(),
        }
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().clone()
    }
}

struct EventText(String);

impl tracing::field::Visit for EventText {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl tracing::Subscriber for CapturedEvents {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.is_event() && *metadata.level() <= tracing::Level::WARN
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = EventText(format!(
            "+{}ms {} {}",
            self.started.elapsed().as_millis(),
            event.metadata().level(),
            event.metadata().target()
        ));
        event.record(&mut text);
        self.lines.lock().push(text.0);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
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

    let name = format!("sylvode_collab_write_{label}");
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

    migrate(&db).await;

    Some(Scratch { db, name, admin_url })
}

async fn migrate(db: &DatabaseConnection) {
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
            app_name: "collab-write-test".to_string(),
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: Secret::new("postgres://unused/unused"),
            jwt_secret: Secret::new("collab-write-test-secret"),
            jwt_access_ttl_seconds: 900,
            jwt_refresh_ttl_seconds: 3600,
            allow_insecure_cookies: false,
            collab_allowed_origins: Vec::new(),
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
        vec![owner_id.into(), format!("{owner_id}@collab.test").into()],
    )
    .await;
    exec(
        state,
        "INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 'collab write test', $3)",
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
            title: "Write Path Test Page".to_string(),
            idempotency_key: Uuid::new_v4().to_string(),
            message: None,
        },
    )
    .await
    .expect("object creation succeeds");
    (accepted.object.id, accepted.object.document_id)
}

async fn count_collab_updates(state: &AppState, document_id: Uuid, update_id: Uuid) -> i64 {
    #[derive(FromQueryResult)]
    struct Row {
        n: i64,
    }
    let row = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM collab_updates WHERE document_id = $1 AND update_id = $2",
        vec![document_id.into(), update_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("count query runs")
    .expect("count query returns a row");
    row.n
}

fn a_valid_update_against(document_id_snapshot: &[u8]) -> (Vec<u8>, LoroCollabEngine) {
    let mut engine = LoroCollabEngine::load(document_id_snapshot).expect("loads");
    let base_frontier = engine.frontier();
    engine.set_title("mutated by test").expect("set_title succeeds");
    let update = engine.export_from(&base_frontier).expect("export succeeds");
    (update, engine)
}

/// A deterministic database refusal must leave the write path **once**, as itself.
///
/// `events-v1.md` / `error-mapping-v1.md` (2026-09-01): 约束违约等确定性错误一次即判非可重试,
/// 不进重试循环、不套 `contention` 外衣.
///
/// The `actor_id` here is a UUID with no `users` row, which `business_events.actor_id`'s
/// foreign key refuses — deterministically, on every attempt, forever. Before
/// `ApiError::is_deterministic_database_failure` existed, that refusal was folded into
/// `LockedOutcome::NotApplied`, walked around the bounded-rebase loop `MAX_REBASE_ATTEMPTS`
/// times, and returned as `Ok(server_draining / reason="contention" / retry_after_ms: 200)` —
/// a **retryable** verdict on a write that could never succeed, with the constraint name
/// discarded. A client that believes it retries forever.
///
/// What is asserted is the whole frozen `server_rejected` row as this path produces it
/// (`error-mapping-v1.md`, 2026-09-01): the stable `code`, `recoverable=false`, the required
/// `write_state`, and a `details` that classifies without echoing the driver's text. Before
/// `server_rejected` existed this could only assert `Err` — "the error is reported at all" —
/// because the vocabulary to say *what* had been decided did not exist on the wire.
#[tokio::test]
async fn a_deterministic_constraint_violation_is_reported_once_not_retried_as_contention() {
    let scratch = scratch_or_skip!("deterministic-refusal");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    #[derive(FromQueryResult)]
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
    let (update_bytes, _engine) = a_valid_update_against(&snapshot_row.snapshot);
    let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");

    // A user id that does not exist. Everything else about this write is valid.
    let ghost_actor = Uuid::new_v4();
    let outcome = accept_update(
        &state.db,
        &WarmCache::new(),
        &DocumentCoordinator::new(),
        &SessionRegistry::new(),
        &SnapshotAdvancer::new(),
        10,
        None,
        UpdateRequest {
            rebase_policy: crate::flow::collab::write::RebasePolicy::None,
            origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                crate::flow::event_origin::EventSurface::Rest,
            ),
            document_id,
            update_id: Uuid::new_v4(),
            bytes: update_bytes,
            idempotency_key: None,
            event_idempotency_key: None,
            origin_client_id: None,
            message: None,
            actor_id: ghost_actor,
            actor_is_bot: false,
            workspace_id,
            checked_epoch,
            expected_frontier: None,
        },
    )
    .await;

    match outcome {
        Ok(AcceptOutcome::Rejected(rejected)) => {
            assert_eq!(
                rejected.code,
                RejectedCode::ServerRejected,
                "a permanent constraint violation must be reported as `server_rejected`, not as \
                 {:?} (details={:?}) — reporting it as `server_draining`/`contention` is exactly \
                 the disguise the contract forbids",
                rejected.code,
                rejected.details
            );
            assert!(
                !rejected.recoverable,
                "`server_rejected` is never recoverable (`error-mapping-v1.md`: recoverable=false)"
            );
            assert_eq!(
                rejected.write_state,
                WriteState::NotApplied,
                "the locked phase rolled back before `COMMIT`, so the write provably did not land"
            );
            let details = rejected.details.as_ref().expect("`server_rejected` carries details");
            assert_eq!(details["reason"], SERVER_REJECTED_REASON_DATABASE);
            // "details 只含安全的分类信息,不回显驱动错误原文": the classification, and nothing
            // that could carry the constraint name or the driver's message.
            let object = details.as_object().expect("details is a JSON object");
            assert_eq!(
                object.keys().collect::<Vec<_>>(),
                vec!["reason"],
                "details must carry the classification only, got {object:?}"
            );
        }
        Err(err) => panic!(
            "a classified permanent refusal must come back as a decided rejection the wire can \
             render, not as an undifferentiated error: {err:?}"
        ),
        Ok(AcceptOutcome::Accepted(_)) => {
            panic!("the write must not succeed: its actor has no `users` row")
        }
    }

    // Nothing was written, and the document still holds its pre-write head.
    #[derive(FromQueryResult)]
    struct CountRow {
        n: i64,
    }
    let count = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM collab_updates WHERE document_id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("count query runs")
    .expect("count query returns a row");
    assert_eq!(count.n, 0, "a refused write must leave no `collab_updates` row");
    let notice_count = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM flow_fanout_notices WHERE document_id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("notice count query runs")
    .expect("notice count returns a row");
    assert_eq!(notice_count.n, 0, "a rolled-back write must not leave a durable notice");

    scratch.drop_self().await;
}

#[tokio::test]
async fn accept_update_commits_and_advances_head_seq_against_a_real_database() {
    let scratch = scratch_or_skip!("accept-basic");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    #[derive(FromQueryResult)]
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

    let (update_bytes, _engine) = a_valid_update_against(&snapshot_row.snapshot);
    let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let update_id = Uuid::new_v4();
    let outcome = accept_update(
        &state.db,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        10,
        None,
        UpdateRequest {
            rebase_policy: crate::flow::collab::write::RebasePolicy::None,
            origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                crate::flow::event_origin::EventSurface::Rest,
            ),
            document_id,
            update_id,
            bytes: update_bytes,
            idempotency_key: None,
            event_idempotency_key: None,
            origin_client_id: Some("test-client".to_string()),
            message: None,
            actor_id: owner_id,
            actor_is_bot: false,
            workspace_id,
            checked_epoch,
            expected_frontier: None,
        },
    )
    .await
    .expect("accept_update does not hit a hard database error");

    let AcceptOutcome::Accepted(accepted) = outcome else {
        panic!("expected Accepted");
    };
    assert_eq!(accepted.head_seq, 1);
    assert_eq!(accepted.update_id, update_id);
    assert_eq!(count_collab_updates(&state, document_id, update_id).await, 1);
    #[derive(FromQueryResult)]
    struct NoticeRow {
        document_seq: Option<i64>,
    }
    let notice = NoticeRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT document_seq FROM flow_fanout_notices \
         WHERE document_id = $1 AND notice_kind = 'document_update'",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("notice query runs")
    .expect("committed update has one durable fanout pointer");
    assert_eq!(notice.document_seq, Some(accepted.head_seq));

    scratch.drop_self().await;
}

/// Classification of a staging error: domain refusals leave the loop, database, internal and
/// `server_draining` errors keep the retry path. Needs no database.
#[test]
fn only_decided_refusals_leave_the_rebase_loop() {
    use sea_orm::DbErr;

    use crate::error::{ApiError, ApiErrorKind, ServerDrainingReason};

    assert!(super::is_domain_refusal(&ApiError::typed_with_details(
        ApiErrorKind::FeatureDisabled,
        "not ready",
        serde_json::json!({"reason": "personal_creation_disabled"}),
    )));
    assert!(super::is_domain_refusal(&ApiError::invalid_update("bad input")));
    assert!(!super::is_domain_refusal(&ApiError::Internal));
    assert!(!super::is_domain_refusal(&ApiError::Database(DbErr::Custom(
        "lock timeout".to_string()
    ))));
    assert!(!super::is_domain_refusal(&ApiError::server_draining(
        ServerDrainingReason::Contention,
        200,
        "busy",
    )));
}

/// Submits one logical write through `submit` the way a contract-compliant client does and
/// returns the first outcome that does not depend on load, with how many submissions it took.
///
/// `collab-protocol-v1.md` makes a lock-wait timeout a legal answer to a write: the
/// transaction is rolled back and the caller gets recoverable `server_draining{contention}`
/// with nothing written, then resubmits the same intent. How long `PostgreSQL` holds the row
/// the write is waiting for is wall clock a test does not control — with many scratch
/// databases committing on one server it was measured past three consecutive 80 ms
/// `lock_timeout` windows — so the verdict a test asserts on is never allowed to depend on it.
/// `submit` must therefore build the *same* request every time, `update_id` included.
///
/// What stays strict:
///
/// * contention is resubmitted only when the whole bounded-rebase budget was really spent —
///   exactly `MAX_REBASE_ATTEMPTS` locked phases on `document_id`, read from this call's own
///   [`super::LockedPhaseProbe`] — and only with `write_state=not_applied`. A write that gave
///   up on its first head mismatch instead of rebasing fails here, however lucky the timing;
/// * a hard error fails immediately;
/// * every outcome that is not load-dependent is returned as it is, on the submission that
///   produced it, for the caller to assert on.
async fn resubmit_while_load_dependent<Submit, SubmitFuture>(
    label: &str,
    document_id: Uuid,
    update_id: Uuid,
    captured: &CapturedEvents,
    mut submit: Submit,
) -> (AcceptOutcome, u32)
where
    Submit: FnMut() -> SubmitFuture,
    SubmitFuture: std::future::Future<Output = Result<AcceptOutcome, crate::error::ApiError>>,
{
    let probe = super::LockedPhaseProbe::new(document_id);
    let rebase_budget = usize::try_from(MAX_REBASE_ATTEMPTS).expect("rebase budget fits usize");
    let started = std::time::Instant::now();
    let mut submissions = 0u32;
    loop {
        let outcome = probe.scope(submit()).await.unwrap_or_else(|err| {
            panic!(
                "{label} hit a hard error on submission {}: {err:?}; captured warnings: {:#?}",
                submissions + 1,
                captured.lines()
            )
        });
        submissions += 1;
        let locked_phases = probe.take_samples().len();
        if !is_load_dependent(&outcome) {
            return (outcome, submissions);
        }
        let rejected = match outcome {
            AcceptOutcome::Rejected(rejected) => rejected,
            accepted @ AcceptOutcome::Accepted(_) => return (accepted, submissions),
        };
        if rejected.code == RejectedCode::ServerDraining {
            assert_eq!(
                (rejected.write_state, locked_phases),
                (WriteState::NotApplied, rebase_budget),
                "{label} reported contention on submission {submissions} after {locked_phases} locked \
                 phase(s); contention is only a legal answer once all {rebase_budget} bounded-rebase \
                 attempts are spent and nothing was written: {rejected:?}; captured warnings: {:#?}",
                captured.lines()
            );
        }
        assert!(
            submissions < CONTENTION_RETRY_MAX_ATTEMPTS && started.elapsed() < CONTENTION_RETRY_DEADLINE,
            "{label} was still refused after {submissions} submissions over {:?}: {rejected:?}; \
             captured warnings: {:#?}",
            started.elapsed(),
            captured.lines()
        );
        tokio::time::sleep(contention_backoff(submissions - 1, update_id.as_u128())).await;
    }
}

/// One API instance's side of
/// `independent_api_instances_allocate_distinct_contiguous_document_sequences`: its own
/// connection pool, cache, coordinator and registry, submitting one logical write through
/// [`resubmit_while_load_dependent`]. Anything but a committed write fails here with the
/// outcome it carried; the caller still requires the two committed seqs, the persisted rows
/// and the fan-out notices to be exactly `[1, 2]`, so an attempt that was rolled back may
/// not leave a gap.
///
/// Returns the committed write and how many submissions it took.
#[allow(clippy::too_many_arguments)]
async fn write_as_independent_instance(
    label: &'static str,
    db: DatabaseConnection,
    start: std::sync::Arc<tokio::sync::Barrier>,
    captured: CapturedEvents,
    workspace_id: Uuid,
    document_id: Uuid,
    actor_id: Uuid,
    checked_epoch: i64,
    bytes: Vec<u8>,
) -> (super::Accepted, u32) {
    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let update_id = Uuid::new_v4();
    let instance = format!("instance {label}");

    start.wait().await;
    let (outcome, submissions) = resubmit_while_load_dependent(&instance, document_id, update_id, &captured, || {
        accept_update(
            &db,
            &cache,
            &coordinator,
            &registry,
            &snapshot_advancer,
            10,
            None,
            UpdateRequest {
                rebase_policy: crate::flow::collab::write::RebasePolicy::None,
                origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                    crate::flow::event_origin::EventSurface::Rest,
                ),
                document_id,
                update_id,
                bytes: bytes.clone(),
                idempotency_key: None,
                event_idempotency_key: None,
                origin_client_id: Some(format!("api-instance-{label}")),
                message: None,
                actor_id,
                actor_is_bot: false,
                workspace_id,
                checked_epoch,
                expected_frontier: None,
            },
        )
    })
    .await;
    match outcome {
        AcceptOutcome::Accepted(accepted) => (accepted, submissions),
        AcceptOutcome::Rejected(rejected) => panic!(
            "{instance} was rejected on submission {submissions} with a verdict that does not depend on \
             load: {rejected:?}; captured warnings: {:#?}",
            captured.lines()
        ),
    }
}

/// Two API instances that share nothing but the database — no coordinator, cache or registry
/// in common — write the same document at once, both prepared against the same head (the
/// prepared pause holds each until the other has prepared too). The document row lock and the
/// locked head check are then all that orders them, and they must hand out seq 1 and seq 2:
/// distinct, contiguous, with one persisted update and one fan-out notice each.
#[tokio::test]
async fn independent_api_instances_allocate_distinct_contiguous_document_sequences() {
    let scratch = scratch_or_skip!("multi-instance-seq");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");

    let mut client_a = LoroCollabEngine::new_empty(101);
    let base_a = client_a.frontier();
    client_a.set_title("instance-a").expect("A title sets");
    let bytes_a = client_a.export_from(&base_a).expect("A update exports");
    let mut client_b = LoroCollabEngine::new_empty(202);
    let base_b = client_b.frontier();
    client_b.set_title("instance-b").expect("B title sets");
    let bytes_b = client_b.export_from(&base_b).expect("B update exports");

    let (prefix, _) = scratch.admin_url.rsplit_once('/').expect("admin URL has database");
    let db_url = format!("{prefix}/{}", scratch.name);
    let db_a = Database::connect(&db_url).await.expect("instance A connects");
    let db_b = Database::connect(&db_url).await.expect("instance B connects");
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let captured = CapturedEvents::new();
    let _capture = tracing::subscriber::set_default(captured.clone());
    install_two_writer_prepared_pause(document_id);

    let task_a = tokio::spawn(write_as_independent_instance(
        "a",
        db_a,
        std::sync::Arc::clone(&barrier),
        captured.clone(),
        workspace_id,
        document_id,
        owner_id,
        checked_epoch,
        bytes_a,
    ));
    let task_b = tokio::spawn(write_as_independent_instance(
        "b",
        db_b,
        std::sync::Arc::clone(&barrier),
        captured.clone(),
        workspace_id,
        document_id,
        owner_id,
        checked_epoch,
        bytes_b,
    ));
    // `try_join!`, not `join!`: if one instance panics before it reaches the prepared pause,
    // the other is parked on that pause for good, and waiting for both would turn a reported
    // failure into a hang.
    let ((accepted_a, submissions_a), (accepted_b, submissions_b)) =
        tokio::try_join!(task_a, task_b).expect("both instance writes finish without panicking");
    eprintln!(
        "MULTI_INSTANCE_SEQ_EVIDENCE a_seq={} a_submissions={submissions_a} b_seq={} b_submissions={submissions_b}",
        accepted_a.head_seq, accepted_b.head_seq
    );
    let mut allocated = vec![accepted_a.head_seq, accepted_b.head_seq];
    allocated.sort_unstable();
    assert_eq!(allocated, vec![1, 2]);

    #[derive(FromQueryResult)]
    struct SeqRow {
        seq: i64,
    }
    let persisted = SeqRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT seq FROM collab_updates WHERE document_id=$1 ORDER BY seq",
        vec![document_id.into()],
    ))
    .all(&state.db)
    .await
    .expect("persisted seq query");
    assert_eq!(persisted.iter().map(|row| row.seq).collect::<Vec<_>>(), vec![1, 2]);
    let notices = SeqRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT document_seq AS seq FROM flow_fanout_notices \
         WHERE document_id=$1 AND notice_kind='document_update' ORDER BY document_seq",
        vec![document_id.into()],
    ))
    .all(&state.db)
    .await
    .expect("notice seq query");
    assert_eq!(notices.iter().map(|row| row.seq).collect::<Vec<_>>(), vec![1, 2]);

    scratch.drop_self().await;
}

/// Fanout is a post-commit hint, never the durability authority. A refusal must be observable
/// but cannot turn an already-committed update into a rejection or roll its head back.
#[tokio::test]
async fn fanout_notice_failure_after_commit_keeps_the_canonical_update_and_head() {
    let scratch = scratch_or_skip!("fanout-atomicity");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    #[derive(FromQueryResult)]
    struct DocumentRow {
        head_seq: i64,
        snapshot: Vec<u8>,
    }
    let before = DocumentRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT head_seq, snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("document query runs")
    .expect("document exists");
    let (update_bytes, _engine) = a_valid_update_against(&before.snapshot);
    let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");

    // Fail only this document's fanout insert. The SQLSTATE is a deterministic constraint
    // refusal, matching the class production schemas can produce without relying on a mock.
    state
        .db
        .execute_unprepared(&format!(
            "CREATE FUNCTION reject_test_fanout() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN IF NEW.document_id = '{document_id}'::uuid THEN \
               RAISE EXCEPTION 'test fanout refusal' USING ERRCODE = '23514'; \
             END IF; RETURN NEW; END $$; \
             CREATE TRIGGER reject_test_fanout BEFORE INSERT ON flow_fanout_notices \
             FOR EACH ROW EXECUTE FUNCTION reject_test_fanout();"
        ))
        .await
        .expect("fault trigger installs");

    let update_id = Uuid::new_v4();
    let outcome = accept_update(
        &state.db,
        &WarmCache::new(),
        &DocumentCoordinator::new(),
        &SessionRegistry::new(),
        &SnapshotAdvancer::new(),
        10,
        None,
        UpdateRequest {
            rebase_policy: crate::flow::collab::write::RebasePolicy::None,
            origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                crate::flow::event_origin::EventSurface::Rest,
            ),
            document_id,
            update_id,
            bytes: update_bytes,
            idempotency_key: None,
            event_idempotency_key: None,
            origin_client_id: Some("fanout-atomicity-test".to_string()),
            message: None,
            actor_id: owner_id,
            actor_is_bot: false,
            workspace_id,
            checked_epoch,
            expected_frontier: None,
        },
    )
    .await
    .expect("post-commit fanout refusal must not replace the accepted result");
    let AcceptOutcome::Accepted(accepted) = outcome else {
        panic!("fanout refusal must leave the already-committed write accepted");
    };
    assert_eq!(accepted.head_seq, before.head_seq + 1);
    assert_eq!(count_collab_updates(&state, document_id, update_id).await, 1);

    #[derive(FromQueryResult)]
    struct CountRow {
        n: i64,
    }
    let notice_count = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM flow_fanout_notices WHERE document_id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("notice count query runs")
    .expect("notice count returns a row");
    assert_eq!(notice_count.n, 0);
    let after = DocumentRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT head_seq, snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("document query runs")
    .expect("document exists");
    assert_eq!(
        after.head_seq,
        before.head_seq + 1,
        "fanout failure cannot undo a committed head"
    );

    scratch.drop_self().await;
}

/// ★ The TOCTOU race `collab-protocol-v1.md` names verbatim: "A 重验 epoch=E → B 提交 E+1 并
/// 撤权 → A 插入 update 并在 B 之后 commit" must **not** result in "撤权后仍写入成功".
///
/// This is not a unit-level mock: `B` is a real, separate database connection that takes a
/// genuine `SELECT ... FOR UPDATE` on the workspace's `authz_epoch` row and holds it open
/// while `A`'s write is in flight, so `A`'s `fence_epoch_for_share` (`SELECT ... FOR SHARE`)
/// must actually block on Postgres's own row lock — proving the barrier is a lock, not a
/// pre-insert timestamp check that could race B and lose.
#[tokio::test]
async fn epoch_fencing_blocks_a_write_that_straddles_a_concurrent_revocation() {
    let scratch = scratch_or_skip!("epoch-toctou");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    #[derive(FromQueryResult)]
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
    let (update_bytes, _engine) = a_valid_update_against(&snapshot_row.snapshot);

    // `A` reverifies permission/reads the epoch "outside the transaction" here, exactly like
    // `session::reverify_open` does at `open` time.
    let original_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");

    // A second, independent database connection for `B` (a real separate session, not a
    // second handle to the same connection -- otherwise `FOR UPDATE` and `FOR SHARE` would
    // trivially self-block on one connection instead of exercising cross-transaction locking).
    let admin_url = std::env::var(TEST_DATABASE_URL_ENV).expect("checked by scratch_or_skip! above");
    let db_url = admin_url
        .rsplit_once('/')
        .map(|(prefix, _)| format!("{prefix}/{}", scratch.name))
        .expect("db url");
    let db_b = Database::connect(&db_url).await.expect("B connects independently");

    let (b_holding_tx, b_holding_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_b_tx, release_b_rx) = tokio::sync::oneshot::channel::<()>();

    let b_task = tokio::spawn(async move {
        let tx = db_b.begin().await.expect("B begins");
        // The real "冲突锁 FOR UPDATE" an authorization-changing transaction takes
        // (`ADR-0012` §3.1) -- held open across the `oneshot` handshake below so `A`'s
        // `FOR SHARE` genuinely has to wait on Postgres, not on test-harness timing.
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authz_epoch FROM flow_workspace_settings WHERE workspace_id = $1 FOR UPDATE",
            vec![workspace_id.into()],
        ))
        .await
        .expect("B locks the epoch row");
        b_holding_tx.send(()).expect("A is still waiting to receive this");

        release_b_rx.await.expect("A releases B");
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE flow_workspace_settings SET authz_epoch = authz_epoch + 1 WHERE workspace_id = $1",
            vec![workspace_id.into()],
        ))
        .await
        .expect("B advances the epoch");
        tx.commit().await.expect("B commits, releasing the row lock");
    });

    b_holding_rx.await.expect("B signals it holds the lock");

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let update_id = Uuid::new_v4();
    let db_for_a = state.db.clone();
    let captured = CapturedEvents::new();
    let _capture = tracing::subscriber::set_default(captured.clone());
    let captured_for_a = captured.clone();
    // `A` is one logical write under one `update_id`, still carrying the epoch it checked
    // before `B` moved it. Waiting on `B`'s row lock is bounded by the 80 ms `lock_timeout`
    // per locked phase, and how long `B`'s `COMMIT` takes once released is not this test's to
    // decide: if it outlasts all three bounded attempts, `A` is told `contention` with
    // nothing written, and resubmits the same request as the protocol asks. The verdict
    // asserted below is the first one that does not depend on that timing.
    let a_task = tokio::spawn(async move {
        resubmit_while_load_dependent("A", document_id, update_id, &captured_for_a, || {
            accept_update(
                &db_for_a,
                &cache,
                &coordinator,
                &registry,
                &snapshot_advancer,
                10,
                None,
                UpdateRequest {
                    rebase_policy: crate::flow::collab::write::RebasePolicy::None,
                    origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                        crate::flow::event_origin::EventSurface::Rest,
                    ),
                    document_id,
                    update_id,
                    bytes: update_bytes.clone(),
                    idempotency_key: None,
                    event_idempotency_key: None,
                    origin_client_id: Some("test-client-a".to_string()),
                    message: None,
                    actor_id: owner_id,
                    actor_is_bot: false,
                    workspace_id,
                    checked_epoch: original_epoch,
                    expected_frontier: None,
                },
            )
        })
        .await
    });

    // Give A a real chance to reach `fence_epoch_for_share` and block on B's `FOR UPDATE`
    // before B is allowed to proceed -- this is what makes the interleaving deterministic:
    // A's write is provably in flight, past its own permission check, when B commits. Kept
    // well under the applied 80ms `lock_timeout`
    // so this proves A is *blocked* on B's lock, not that A's own lock_timeout fired first.
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !a_task.is_finished(),
        "A must still be blocked on B's row lock at this point"
    );

    release_b_tx.send(()).expect("B is still waiting to receive this");
    b_task.await.expect("B task joins");

    let (a_result, a_submissions) = a_task.await.expect("A task joins");
    let AcceptOutcome::Rejected(rejected) = a_result else {
        panic!(
            "epoch fencing must reject A's write once B has revoked after A's permission check, got Accepted \
             on submission {a_submissions}"
        );
    };
    assert_eq!(
        rejected.code,
        RejectedCode::PolicyRejected,
        "the epoch mismatch must surface as policy_rejected, not any other rejection code \
         (submission {a_submissions}): {rejected:?}; captured warnings: {:#?}",
        captured.lines()
    );

    // The decisive assertion: "撤权后仍写入成功" must not have happened -- no collab_updates
    // row for this update_id, no matter what the in-memory outcome claimed.
    assert_eq!(
        count_collab_updates(&state, document_id, update_id).await,
        0,
        "epoch fencing failed: a write was persisted after a concurrent revocation committed first"
    );

    let final_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");
    assert_eq!(
        final_epoch,
        original_epoch + 1,
        "B's revocation must still have taken effect"
    );
    eprintln!(
        "AUTHZ_CONTENT_EPOCH_EVIDENCE checked_epoch={original_epoch} committed_epoch={final_epoch} outcome=policy_rejected persisted_updates=0"
    );
    eprintln!("AUTHZ_CONTENT_EPOCH_SUBMISSIONS submissions={a_submissions}");

    scratch.drop_self().await;
}

/// Root-cause reproduction for the full-suite flake: `fence_epoch_for_share`'s `SELECT ...
/// FOR SHARE` can fail for reasons that have nothing to do with `authz_epoch` ever moving --
/// most concretely, `PostgreSQL`'s own 80ms `lock_timeout` firing
/// while it waits on a row lock some *other* transaction happens to be holding a moment too
/// long (exactly what many scratch databases hammering one shared Postgres instance under
/// `cargo test --workspace` produce). `B` here holds a real `FOR UPDATE` on the same row for
/// 150ms -- past `A`'s 80ms `lock_timeout` -- then rolls back having never touched
/// `authz_epoch` at all. No authorization ever changed; this is pure transient contention.
///
/// Before the fix this reads as `LockedOutcome::EpochMismatch` (any `Err` from the fence
/// check was treated as a real mismatch) and surfaces as a permanent, non-recoverable
/// `PolicyRejected` on `A`'s very first attempt, with no retry. After the fix, only a genuine
/// `ApiError::Conflict` may do that; every other error (this lock timeout included)
/// propagates as a real `Err`, which `accept_update`'s existing rebase loop already retries --
/// so once B's lock is gone, the exact same write goes on to commit normally.
#[tokio::test]
async fn epoch_fence_lock_timeout_must_not_surface_as_policy_rejected() {
    let scratch = scratch_or_skip!("epoch-lock-timeout");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    #[derive(FromQueryResult)]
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
    let (update_bytes, _engine) = a_valid_update_against(&snapshot_row.snapshot);

    let original_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");

    let admin_url = std::env::var(TEST_DATABASE_URL_ENV).expect("checked by scratch_or_skip! above");
    let db_url = admin_url
        .rsplit_once('/')
        .map(|(prefix, _)| format!("{prefix}/{}", scratch.name))
        .expect("db url");
    let db_b = Database::connect(&db_url).await.expect("B connects independently");

    let (b_holding_tx, b_holding_rx) = tokio::sync::oneshot::channel::<()>();

    let b_task = tokio::spawn(async move {
        let tx = db_b.begin().await.expect("B begins");
        // The exact row `fence_epoch_for_share` takes `FOR SHARE` on -- but B here stands in
        // for *any* transient holder of this lock, not an authorization change.
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authz_epoch FROM flow_workspace_settings WHERE workspace_id = $1 FOR UPDATE",
            vec![workspace_id.into()],
        ))
        .await
        .expect("B locks the epoch row");
        b_holding_tx.send(()).expect("A is still waiting to receive this");

        // Held well past A's 80ms `lock_timeout` so A's own `FOR SHARE` is guaranteed to be
        // cancelled by Postgres (`55P03 lock_not_available`), not merely to block and then
        // succeed once granted.
        tokio::time::sleep(Duration::from_millis(150)).await;

        // B never advances `authz_epoch` and rolls back: nothing about authorization ever
        // changed here, only the row was momentarily locked.
        tx.rollback()
            .await
            .expect("B rolls back, releasing the row lock without changing authz_epoch");
    });

    b_holding_rx.await.expect("B signals it holds the lock");

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let update_id = Uuid::new_v4();
    let db_for_a = state.db.clone();
    let a_task = tokio::spawn(async move {
        accept_update(
            &db_for_a,
            &cache,
            &coordinator,
            &registry,
            &snapshot_advancer,
            10,
            None,
            UpdateRequest {
                rebase_policy: crate::flow::collab::write::RebasePolicy::None,
                origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                    crate::flow::event_origin::EventSurface::Rest,
                ),
                document_id,
                update_id,
                bytes: update_bytes,
                idempotency_key: None,
                event_idempotency_key: None,
                origin_client_id: Some("test-client-a".to_string()),
                message: None,
                actor_id: owner_id,
                actor_is_bot: false,
                workspace_id,
                checked_epoch: original_epoch,
                expected_frontier: None,
            },
        )
        .await
    });

    let (a_joined, b_joined) = tokio::join!(a_task, b_task);
    b_joined.expect("B task joins");
    let a_result = a_joined.expect("A task joins").expect("no hard database error");

    match a_result {
        AcceptOutcome::Accepted(accepted) => {
            assert_eq!(
                accepted.update_id, update_id,
                "A's own write must be the one that landed"
            );
        }
        AcceptOutcome::Rejected(rejected) => {
            panic!(
                "a transient lock_timeout on the epoch fence must never surface as a rejection -- \
                 B never changed authz_epoch, this must retry until B's lock clears instead of \
                 reporting a false permanent rejection, got {rejected:?}"
            );
        }
    }

    let final_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");
    assert_eq!(
        final_epoch, original_epoch,
        "B never touched authz_epoch -- it must be exactly what it started as"
    );
    assert_eq!(
        count_collab_updates(&state, document_id, update_id).await,
        1,
        "A's update must have been persisted exactly once, after B's lock cleared"
    );

    scratch.drop_self().await;
}

/// Raises `sqlstate` from the database itself, so the error that comes back is a real
/// driver error carrying that code rather than one fabricated in Rust.
async fn raise_sqlstate(db: &DatabaseConnection, sqlstate: &str) -> Result<(), crate::error::ApiError> {
    assert!(
        sqlstate.len() == 5 && sqlstate.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "a SQLSTATE is five alphanumeric characters"
    );
    db.execute_unprepared(&format!(
        "DO $$ BEGIN RAISE EXCEPTION 'injected' USING ERRCODE = '{sqlstate}'; END $$"
    ))
    .await?;
    Ok(())
}

/// [`super::resubmit_unwritten_database_timeouts`] is what lets a sequential scenario survive
/// a lock or statement timeout it did not cause, so what it must *not* do is pinned here
/// against real database errors: a deadlock (`40P01`) and a serialization failure (`40001`)
/// are handed back on the first occurrence without the unwritten check ever running, a
/// listed timeout is resubmitted only after that check, and a timeout that is not on the
/// caller's list is not resubmitted either.
#[tokio::test]
async fn unwritten_timeout_resubmission_never_resubmits_a_deadlock_or_an_unlisted_error() {
    let scratch = scratch_or_skip!("unwritten-timeout-resubmission");
    let db = scratch.db.clone();

    for refused in ["40P01", "40001", "57014", "23505"] {
        let attempts = std::cell::Cell::new(0u32);
        let unwritten_checks = std::cell::Cell::new(0u32);
        let (result, resubmissions) = super::resubmit_unwritten_database_timeouts(
            &["55P03"],
            || {
                attempts.set(attempts.get() + 1);
                raise_sqlstate(&db, refused)
            },
            || async { unwritten_checks.set(unwritten_checks.get() + 1) },
        )
        .await;
        let error = result.expect_err("the injected error is returned");
        assert_eq!(error.database_sqlstate().as_deref(), Some(refused));
        assert_eq!(
            (attempts.get(), resubmissions, unwritten_checks.get()),
            (1, 0, 0),
            "SQLSTATE {refused} must be returned on its first occurrence, unretried"
        );
    }

    let attempts = std::cell::Cell::new(0u32);
    let unwritten_checks = std::cell::Cell::new(0u32);
    let (result, resubmissions) = super::resubmit_unwritten_database_timeouts(
        &["55P03"],
        || {
            attempts.set(attempts.get() + 1);
            let attempt = attempts.get();
            let db = &db;
            async move {
                if attempt <= 2 {
                    raise_sqlstate(db, "55P03").await?;
                }
                Ok(attempt)
            }
        },
        || async { unwritten_checks.set(unwritten_checks.get() + 1) },
    )
    .await;
    assert_eq!(result.expect("the third attempt succeeds"), 3);
    assert_eq!(
        (resubmissions, unwritten_checks.get()),
        (2, 2),
        "each listed lock timeout is resubmitted once, after one unwritten check"
    );

    scratch.drop_self().await;
}

/// Lock-discipline proof, part 1: the locked phase never calls anything CRDT/cache-shaped.
/// `run_locked_phase` (private to this module) takes only `&Prepared` (already-applied engine
/// state) and issues five fixed, parameterized statements between `begin` and `commit` -- there
/// is no `LoroCollabEngine` method, no `WarmCache` method, and no broadcast call reachable from
/// its body. This is enforced structurally (see the module's own doc comment for the itemized
/// trace of which function does what) and is additionally exercised end-to-end by
/// [`accept_update_commits_and_advances_head_seq_against_a_real_database`]: if any lock-scoped
/// I/O leaked into `run_locked_phase`, the `SET LOCAL statement_timeout` set at its start
/// would make that test flaky/slow under contention, which it is not.
///
/// Lock-discipline proof, part 2 (a real assertion, not a comment): the document row lock
/// timeout budgets are real Postgres `SET LOCAL` values, not aspirational constants -- this
/// checks the exact frozen `limits-v1.md` numbers `run_locked_phase` sends over the wire.
#[test]
fn lock_timeout_budgets_match_the_frozen_limits_v1_numbers() {
    assert_eq!(super::super::limits::DOCUMENT_LOCK_WAIT_MS_MAX, 100);
    assert_eq!(super::DOCUMENT_LOCK_HOLD_MS_MAX, 100);
    assert_eq!(super::super::limits::document_lock_timeout_ms(1), 80);
    assert!(
        super::super::limits::document_lock_timeout_ms(1) < super::super::limits::document_lock_statement_timeout_ms(1)
    );
}

/// `flow::collab::egress::EgressSequencer`'s `SeqDecision::Gap` backfill query
/// (`collab-protocol-v1.md` "accepted 出站顺序"): proves `fetch_update_range` reads back the
/// exact `[from_seq, to_seq]` slice of real `collab_updates` rows a gap needs -- same
/// `before_frontier`/`after_frontier`/`bytes`/`event_id`/`projection_seq` the production write
/// path (`accept_update`, exercised above) actually committed, not recomputed -- and returns a
/// short read (not an error, not padding) when part of the requested range does not exist, so
/// `flow::collab::session::resolve_egress_gap` can tell "fully backfillable" from "must resync"
/// by row count alone.
#[tokio::test]
async fn fetch_update_range_returns_the_exact_persisted_slice_and_a_short_read_past_head() {
    let scratch = scratch_or_skip!("fetch-update-range");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    #[derive(FromQueryResult)]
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

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();

    // Commit 3 real updates (head_seq 1..=3) through the exact production write path.
    let mut committed = Vec::new();
    for label in ["seq-1", "seq-2", "seq-3"] {
        let base_frontier = engine.frontier();
        engine.set_title(label).expect("set_title succeeds");
        let bytes = engine.export_from(&base_frontier).expect("export succeeds");
        let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");
        let outcome = accept_update(
            &state.db,
            &cache,
            &coordinator,
            &registry,
            &snapshot_advancer,
            10,
            None,
            UpdateRequest {
                rebase_policy: crate::flow::collab::write::RebasePolicy::None,
                origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                    crate::flow::event_origin::EventSurface::Rest,
                ),
                document_id,
                update_id: Uuid::new_v4(),
                bytes,
                idempotency_key: None,
                event_idempotency_key: None,
                origin_client_id: Some("range-test".to_string()),
                message: None,
                actor_id: owner_id,
                actor_is_bot: false,
                workspace_id,
                checked_epoch,
                expected_frontier: None,
            },
        )
        .await
        .expect("accept_update does not hit a hard database error");
        let AcceptOutcome::Accepted(accepted) = outcome else {
            panic!("expected Accepted for {label}");
        };
        committed.push(accepted);
    }

    // Exact contiguous slice covering the middle two commits (seq 2..=3).
    let rows = fetch_update_range(&state.db, document_id, 2, 3)
        .await
        .expect("range query runs");
    assert_eq!(rows.len(), 2, "must return exactly the two rows in [2,3]");
    assert_eq!(rows[0].seq, 2);
    assert_eq!(rows[1].seq, 3);
    assert_eq!(rows[0].update_id, committed[1].update_id);
    assert_eq!(rows[1].update_id, committed[2].update_id);
    assert_eq!(
        rows[0].before_frontier, committed[0].head_frontier,
        "before_frontier of seq 2 must chain from seq 1's committed head_frontier"
    );
    assert_eq!(rows[0].after_frontier, committed[1].head_frontier);
    assert_eq!(rows[0].event_id, committed[1].event_id);
    assert_eq!(rows[0].projection_seq, committed[1].projection_seq);
    assert_eq!(rows[0].origin_client_id.as_deref(), Some("range-test"));

    // A range extending past the real head (only 3 updates exist) must come back short, not
    // padded and not an error -- this is exactly the signal `resolve_egress_gap` uses to
    // decide "give up and resync" instead of forwarding a partial catch-up.
    let short_rows = fetch_update_range(&state.db, document_id, 2, 10)
        .await
        .expect("range query runs even past head");
    assert_eq!(
        short_rows.len(),
        2,
        "only seq 2 and 3 exist -- a short read, not padding and not an error"
    );

    // A range entirely past head returns empty, not an error.
    let empty_rows = fetch_update_range(&state.db, document_id, 50, 60)
        .await
        .expect("range query runs for a range with no rows");
    assert!(empty_rows.is_empty());

    scratch.drop_self().await;
}

// ---- Call-direction proofs for `collab_core::limits::check_snapshot` on the WebSocket write
// path, i.e. `hydrate_and_apply` reached through the exact `accept_update` a real WebSocket
// `update` frame (and a REST content command, which shares this same function) goes through.
// Every case here builds real CRDT update bytes with a locally-owned `LoroCollabEngine` (no
// discrete `Operation` list is ever handed to the server -- exactly the "opaque update" shape
// this module's own doc comment on `check_snapshot`'s call site describes) and submits them
// through the production `accept_update`, against a real Postgres-backed document.

/// Reconstructs the document's *current* full state exactly the way the production hydrate
/// path does (`bootstrap::load`'s snapshot + tail replay -- `collab_documents.snapshot` is
/// only advanced by background snapshot advancement, never on every accepted update, so
/// reading that column directly after a prior accepted write would silently reload a stale,
/// pre-write document), runs `mutate` against an isolated fork of it, and exports the
/// resulting update relative to the pre-mutation frontier -- the exact "isolated fork, mutate,
/// `export_from(base_frontier)`" shape a real client (or `flow::command`'s own REST relay)
/// produces, just built directly here instead of through a client SDK.
async fn build_update_from_current(
    state: &AppState,
    document_id: Uuid,
    mutate: impl FnOnce(&mut LoroCollabEngine),
) -> Vec<u8> {
    let boot = bootstrap::load(&state.db, document_id).await.expect("bootstrap loads");
    let mut engine = LoroCollabEngine::load(&boot.snapshot).expect("loads");
    for tail in &boot.tail_updates {
        engine.import_update(&tail.bytes).expect("tail update re-applies");
    }
    let base_frontier = engine.frontier();
    mutate(&mut engine);
    engine.export_from(&base_frontier).expect("export succeeds")
}

async fn count_event_dispatch(state: &AppState, document_id: Uuid) -> i64 {
    #[derive(FromQueryResult)]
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

/// The `limit_kind`s of `limits-v1.md`'s "Isolated decode/apply" table — the three ceilings
/// that bound *how much machine* one apply may consume, not what shape the resulting document
/// may have.
///
/// They are the only `limit_exceeded` kinds whose verdict depends on the host rather than on
/// the update under test: the same update that is applied in well under
/// `decode_apply_cpu_ms_max` on an idle machine really can cross it when 500 other tests are
/// saturating every core (observed: `{"limit":50,"limit_kind":"decode_apply_cpu_ms",
/// "observed":51}` rejecting an update that is accepted every time the test runs alone). The
/// enforcement is correct in both cases — the isolated worker was killed exactly as
/// `ADR-0014` requires — which is precisely why the boundary fixtures below must not read it
/// as their own verdict.
const LOAD_DEPENDENT_LIMIT_KINDS: [&str; 3] = [
    "decode_apply_cpu_ms",
    "decode_apply_wall_ms",
    "isolated_apply_memory_bytes",
];

/// Whether `outcome` is a rejection whose *verdict* depends on concurrent machine load rather
/// than on the submitted update, and which a contract-compliant caller therefore retries.
///
/// Two families qualify, and nothing else:
/// * `server_draining` — `error-mapping-v1.md` defines it as recoverable ("客户端保留 intent
///   后重试"), and `write::contention` raises it for coordinator/lock timeouts and rebase
///   exhaustion, all of which are pure contention artifacts of many scratch databases sharing
///   one Postgres.
/// * `limit_exceeded` with one of [`LOAD_DEPENDENT_LIMIT_KINDS`] — see that constant.
///
/// A `limit_exceeded` naming any *shape* ceiling (`container_count`, `document_block_count`,
/// `text_block_chars`, `document_text_chars`, `tree_depth`, `update_bytes`, ...) is never
/// retried: those are the deterministic verdicts every caller of [`submit`] is actually
/// asserting on, and they are returned on the first attempt, unretried.
fn is_load_dependent(outcome: &AcceptOutcome) -> bool {
    let AcceptOutcome::Rejected(rejected) = outcome else {
        return false;
    };
    match rejected.code {
        RejectedCode::ServerDraining => true,
        RejectedCode::LimitExceeded => rejected
            .details
            .as_ref()
            .and_then(|details| details.get("limit_kind"))
            .and_then(Value::as_str)
            .is_some_and(|kind| LOAD_DEPENDENT_LIMIT_KINDS.contains(&kind)),
        _ => false,
    }
}

/// Wall-clock ceiling on how long any one submission below keeps retrying an
/// [`is_load_dependent`] rejection. A genuinely persistent failure must still surface as a
/// test failure rather than hang forever.
const CONTENTION_RETRY_DEADLINE: Duration = Duration::from_mins(3);
/// First backoff step of [`contention_backoff`].
const CONTENTION_RETRY_BACKOFF_BASE: Duration = Duration::from_millis(150);
/// Ceiling on [`contention_backoff`]'s exponential growth. Deliberately short: the rejections
/// being waited out (`decode_apply_cpu_ms`/`decode_apply_wall_ms`, and the lock/rebase
/// timeouts behind `server_draining`) clear in windows of hundreds of milliseconds to a few
/// seconds, so a long backoff spends the deadline sleeping through windows it could have used.
/// Measured: at a 5s cap only ~37 attempts fit inside `CONTENTION_RETRY_DEADLINE`, which was
/// observed to be too few; at 500ms roughly ten times as many do.
const CONTENTION_RETRY_BACKOFF_MAX: Duration = Duration::from_millis(500);
/// Hard upper bound on retry attempts, independent of [`CONTENTION_RETRY_DEADLINE`]: with
/// [`contention_backoff`] capped at [`CONTENTION_RETRY_BACKOFF_MAX`] this many attempts
/// already span past the deadline, so neither bound alone can turn into an unbounded loop if
/// the other is ever relaxed.
const CONTENTION_RETRY_MAX_ATTEMPTS: u32 = 512;

/// Backoff before retry attempt `attempt` (0-based): `CONTENTION_RETRY_BACKOFF_BASE * 2^attempt`,
/// saturating at [`CONTENTION_RETRY_BACKOFF_MAX`], plus up to 50% jitter derived from `seed`.
///
/// Exponential rather than a flat interval because retrying is itself expensive here: every
/// attempt spawns a fresh isolated-apply worker that decodes and re-applies the whole
/// document, which for the chunked fixtures below is already thousands of nodes. Retrying that
/// at a flat interval adds load to exactly the congestion it is waiting out -- the two
/// resource ceilings that produce most of these rejections (`decode_apply_cpu_ms`,
/// `decode_apply_wall_ms`) are measured on that very worker.
///
/// Jittered because the structural-limit fixtures below run in parallel against one Postgres
/// and all back off from the same congestion event; without it they resynchronize onto the
/// same retry instants and keep re-creating it. `seed` is the retried update's own id, so the
/// spread is stable within one submission and independent across submissions.
fn contention_backoff(attempt: u32, seed: u128) -> Duration {
    let capped = CONTENTION_RETRY_BACKOFF_BASE
        .saturating_mul(2u32.saturating_pow(attempt.min(16)))
        .min(CONTENTION_RETRY_BACKOFF_MAX);
    let ticks = u32::try_from(seed.rotate_right(attempt.min(127)) % 128).unwrap_or(0);
    capped.saturating_add(capped.saturating_mul(ticks) / 256)
}

/// One `accept_update` round trip with no retry of its own -- the single call
/// [`submit_retrying_load_dependent`] layers its bounded retry on top of.
///
/// `update_id` is a parameter rather than freshly minted here because every retry of one
/// logical submission must reuse it. A load-dependent rejection is not proof that nothing was
/// written: `accept_update`'s locked phase runs under a `tokio::time::timeout`, and a commit
/// that lands just as that timeout fires is reported to the caller as recoverable contention.
/// Retrying under the *same* `update_id` makes `accept_update`'s `find_prior_update` dedup
/// return that already-committed update as `Accepted`; retrying under a fresh one bypasses the
/// dedup and applies the same operations a second time (observed directly while building this:
/// a rebuild-and-retry variant of this helper panicked
/// `creating within the boundary must succeed locally: DuplicateNode { id: "nav-7000" }`,
/// i.e. the "rejected" chunk was in the document all along).
#[allow(clippy::too_many_arguments)]
async fn submit_once(
    state: &AppState,
    cache: &WarmCache,
    coordinator: &DocumentCoordinator,
    registry: &SessionRegistry,
    snapshot_advancer: &SnapshotAdvancer,
    workspace_id: Uuid,
    document_id: Uuid,
    actor_id: Uuid,
    update_id: Uuid,
    bytes: Vec<u8>,
    label: &str,
) -> AcceptOutcome {
    let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");
    accept_update(
        &state.db,
        cache,
        coordinator,
        registry,
        snapshot_advancer,
        10,
        None,
        UpdateRequest {
            rebase_policy: crate::flow::collab::write::RebasePolicy::None,
            origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                crate::flow::event_origin::EventSurface::Rest,
            ),
            document_id,
            update_id,
            bytes,
            idempotency_key: None,
            event_idempotency_key: None,
            origin_client_id: Some(label.to_string()),
            message: None,
            actor_id,
            actor_is_bot: false,
            workspace_id,
            checked_epoch,
            expected_frontier: None,
        },
    )
    .await
    .expect("accept_update does not hit a hard database error")
}

/// Submits `bytes` under one stable `update_id` and retries every [`is_load_dependent`]
/// rejection (`server_draining`, and `limit_exceeded` naming one of the three isolated
/// decode/apply resource ceilings) with [`contention_backoff`], until it stops happening or
/// the bounded budget ([`CONTENTION_RETRY_MAX_ATTEMPTS`] attempts,
/// [`CONTENTION_RETRY_DEADLINE`] wall clock) is spent. Returns the final outcome together with
/// how many attempts it took, so a caller can name that count in a failure message.
///
/// `error-mapping-v1.md` defines those codes as recoverable, "客户端保留 intent 后重试" --
/// keeping the intent means the same `update_id`, which is what makes the retry idempotent
/// (see [`submit_once`]); retrying is the contract-compliant caller behavior, not a way to
/// paper over a failure. This module's own
/// `epoch_fence_lock_timeout_must_not_surface_as_policy_rejected` test already documents that
/// many scratch databases hammering one shared Postgres instance under `cargo test
/// --workspace` produces real, transient lock/rebase contention independent of any application
/// bug; the several structural-limit tests below submit many real transactions in a tight loop
/// (building up to `container_count_max`/`document_block_count_max` fixture state) and are
/// exactly the shape most likely to observe it.
///
/// Retrying here changes nothing about what is under test. Every `limit_exceeded` naming a
/// *shape* ceiling -- `container_count`, `document_block_count`, `text_block_chars`,
/// `document_text_chars`, `tree_depth`, `update_bytes`, i.e. the actual assertion every caller
/// of this function cares about -- is outside [`is_load_dependent`] and is returned on the
/// first attempt, unretried and unswallowed. And because both bounds are finite, a genuinely
/// persistent failure still surfaces as a test failure rather than hanging forever.
#[allow(clippy::too_many_arguments)]
async fn submit_retrying_load_dependent(
    state: &AppState,
    cache: &WarmCache,
    coordinator: &DocumentCoordinator,
    registry: &SessionRegistry,
    snapshot_advancer: &SnapshotAdvancer,
    workspace_id: Uuid,
    document_id: Uuid,
    actor_id: Uuid,
    bytes: Vec<u8>,
    label: &str,
) -> (AcceptOutcome, u32) {
    let update_id = Uuid::new_v4();
    let started = std::time::Instant::now();
    let mut attempt = 0u32;
    loop {
        let outcome = submit_once(
            state,
            cache,
            coordinator,
            registry,
            snapshot_advancer,
            workspace_id,
            document_id,
            actor_id,
            update_id,
            bytes.clone(),
            label,
        )
        .await;
        attempt += 1;
        if !is_load_dependent(&outcome)
            || attempt >= CONTENTION_RETRY_MAX_ATTEMPTS
            || started.elapsed() >= CONTENTION_RETRY_DEADLINE
        {
            return (outcome, attempt);
        }
        tokio::time::sleep(contention_backoff(attempt - 1, update_id.as_u128())).await;
    }
}

/// [`submit_retrying_load_dependent`] for the callers that only need the outcome.
#[allow(clippy::too_many_arguments)]
async fn submit(
    state: &AppState,
    cache: &WarmCache,
    coordinator: &DocumentCoordinator,
    registry: &SessionRegistry,
    snapshot_advancer: &SnapshotAdvancer,
    workspace_id: Uuid,
    document_id: Uuid,
    actor_id: Uuid,
    bytes: Vec<u8>,
    label: &str,
) -> AcceptOutcome {
    submit_retrying_load_dependent(
        state,
        cache,
        coordinator,
        registry,
        snapshot_advancer,
        workspace_id,
        document_id,
        actor_id,
        bytes,
        label,
    )
    .await
    .0
}

/// Call-direction proof for `check_snapshot`'s `tree_depth` branch: a chain reaching exactly
/// `tree_depth_max` is accepted; one node deeper is rejected `limit_kind="tree_depth"`, and
/// the rejection advances neither the document head nor `event_dispatch`.
#[tokio::test]
async fn ws_structural_limit_tree_depth_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("limit-tree-depth");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    // The shape ceilings are decided by the limit check of the apply, not by CPU: apply in
    // process so a slow machine cannot trip the window's CPU ceiling while the page is built.
    super::in_process_apply::enable(document_id);

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let limits = crate::flow::collab::limits::document_limits();

    let exact_bytes = build_update_from_current(&state, document_id, |engine| {
        let mut parent: Option<NodeId> = None;
        for i in 0..=limits.tree_depth_max {
            let id = NodeId::from(format!("depth-node-{i}"));
            engine
                .apply_operation(&Operation::CreateNode {
                    id: id.clone(),
                    parent: parent.clone(),
                    index: 0,
                    kind: NodeKind::Block,
                })
                .expect("creating within the depth boundary must succeed locally");
            parent = Some(id);
        }
    })
    .await;

    let accepted_exact = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        exact_bytes,
        "depth-exact",
    )
    .await
    {
        AcceptOutcome::Accepted(accepted) => accepted,
        AcceptOutcome::Rejected(rejected) => {
            panic!("a chain reaching exactly tree_depth_max must be accepted, got {rejected:?}")
        }
    };
    let dispatch_after_exact = count_event_dispatch(&state, document_id).await;
    assert_eq!(
        dispatch_after_exact, 1,
        "the accepted update must produce exactly one event_dispatch row"
    );

    let plus_one_bytes = build_update_from_current(&state, document_id, |engine| {
        engine
            .apply_operation(&Operation::CreateNode {
                id: NodeId::from("depth-node-one-too-many"),
                parent: Some(NodeId::from(format!("depth-node-{}", limits.tree_depth_max))),
                index: 0,
                kind: NodeKind::Block,
            })
            .expect("the local candidate applies the op -- the server-side gate must reject it");
    })
    .await;

    let rejected = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        plus_one_bytes,
        "depth-plus-one",
    )
    .await
    {
        AcceptOutcome::Rejected(rejected) => rejected,
        AcceptOutcome::Accepted(_) => panic!("one node past tree_depth_max must be rejected"),
    };
    assert_eq!(rejected.code, RejectedCode::LimitExceeded);
    let details = rejected.details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "tree_depth");
    assert_eq!(details["limit"], limits.tree_depth_max as u64);

    let head_after_rejection = super::read_observed_head(&state.db, document_id)
        .await
        .expect("head reads")
        .expect("document row exists");
    assert_eq!(
        head_after_rejection.head_seq, accepted_exact.head_seq,
        "a rejected update must never advance the document head"
    );
    assert_eq!(
        count_event_dispatch(&state, document_id).await,
        dispatch_after_exact,
        "a rejected update must never produce a new event_dispatch row"
    );

    scratch.drop_self().await;
}

/// Submits `total` `CreateNode(kind)` operations against the document's *current* state,
/// split across as many `accept_update` calls as needed to stay well under `update_bytes_max`
/// per update (~51-54 measured bytes/op for a bare `CreateNode`, `chunk` is chosen with a
/// wide safety margin, not tuned to the exact ceiling) -- a single update carrying all
/// `container_count_max`/`document_block_count_max` (10,000) creates would itself be
/// rejected `limit_kind="update_bytes"` before ever reaching the check under test. Every
/// intermediate chunk must itself be `Accepted` (none of them are the case under test); a
/// chunk rejected for a load-dependent reason is retried by
/// [`submit_retrying_load_dependent`] before that is decided, and only a rejection that
/// outlives that bounded budget -- or any rejection outside the retried family, a real
/// structural verdict included -- panics. Returns the final chunk's outcome, i.e. the one that
/// reaches exactly `total`.
#[allow(clippy::too_many_arguments)]
async fn submit_create_nodes_in_chunks(
    state: &AppState,
    cache: &WarmCache,
    coordinator: &DocumentCoordinator,
    registry: &SessionRegistry,
    snapshot_advancer: &SnapshotAdvancer,
    workspace_id: Uuid,
    document_id: Uuid,
    actor_id: Uuid,
    id_prefix: &str,
    kind: NodeKind,
    total: usize,
    chunk: usize,
    label: &str,
) -> AcceptOutcome {
    let mut created = 0usize;
    loop {
        let this_chunk = chunk.min(total - created);
        let start = created;
        let bytes = build_update_from_current(state, document_id, |engine| {
            for i in 0..this_chunk {
                engine
                    .apply_operation(&Operation::CreateNode {
                        id: NodeId::from(format!("{id_prefix}-{}", start + i)),
                        parent: None,
                        index: 0,
                        kind,
                    })
                    .expect("creating within the boundary must succeed locally");
            }
        })
        .await;
        created += this_chunk;
        let (outcome, attempts) = submit_retrying_load_dependent(
            state,
            cache,
            coordinator,
            registry,
            snapshot_advancer,
            workspace_id,
            document_id,
            actor_id,
            bytes,
            label,
        )
        .await;
        if created >= total {
            return outcome;
        }
        match outcome {
            AcceptOutcome::Accepted(_) => {}
            AcceptOutcome::Rejected(rejected) => {
                panic!(
                    "an intermediate chunk (created {created} of {total}) was still rejected after {attempts} attempt(s): {rejected:?}"
                )
            }
        }
    }
}

/// Submits `total_chars` of `InsertText` into one block, split across as many `accept_update`
/// calls as needed to stay well under `update_bytes_max` per update (a single update carrying
/// `text_block_chars_max` (100,000) chars is itself over the 65,536-byte `update_bytes_max`
/// ceiling, rejected `limit_kind="update_bytes"` before ever reaching the check under test).
/// `first_chunk_creates_block` controls whether the very first chunk also creates `block_id`
/// (`false` when appending to a block that already exists). Every intermediate chunk must
/// itself be `Accepted`, under the same bounded [`submit_retrying_load_dependent`] retry budget
/// as [`submit_create_nodes_in_chunks`]; returns the final chunk's outcome, i.e. the one that
/// reaches exactly `total_chars`.
#[allow(clippy::too_many_arguments)]
async fn submit_block_text_in_chunks(
    state: &AppState,
    cache: &WarmCache,
    coordinator: &DocumentCoordinator,
    registry: &SessionRegistry,
    snapshot_advancer: &SnapshotAdvancer,
    workspace_id: Uuid,
    document_id: Uuid,
    actor_id: Uuid,
    block_id: &str,
    first_chunk_creates_block: bool,
    total_chars: usize,
    chunk_chars: usize,
    label: &str,
) -> AcceptOutcome {
    let mut inserted = 0usize;
    let mut create_this_chunk = first_chunk_creates_block;
    loop {
        let this_chunk = chunk_chars.min(total_chars - inserted);
        let id = NodeId::from(block_id.to_string());
        let start = inserted;
        #[allow(clippy::cast_possible_truncation)]
        let index = start as u32;
        let bytes = build_update_from_current(state, document_id, |engine| {
            if create_this_chunk {
                engine
                    .apply_content_operation(&Operation::CreateNode {
                        id: id.clone(),
                        parent: None,
                        index: 0,
                        kind: NodeKind::Block,
                    })
                    .expect("create must succeed locally");
            }
            engine
                .apply_content_operation(&Operation::InsertText {
                    id,
                    index,
                    text: "a".repeat(this_chunk),
                })
                .expect("inserting within the boundary must succeed locally");
        })
        .await;
        create_this_chunk = false;
        inserted += this_chunk;
        let (outcome, attempts) = submit_retrying_load_dependent(
            state,
            cache,
            coordinator,
            registry,
            snapshot_advancer,
            workspace_id,
            document_id,
            actor_id,
            bytes,
            label,
        )
        .await;
        if inserted >= total_chars {
            return outcome;
        }
        match outcome {
            AcceptOutcome::Accepted(_) => {}
            AcceptOutcome::Rejected(rejected) => panic!(
                "an intermediate text chunk (inserted {inserted} of {total_chars}) was still rejected after {attempts} attempt(s): {rejected:?}"
            ),
        }
    }
}

/// Chunk size for [`submit_create_nodes_in_chunks`]: 1,000 * ~54 bytes/op (measured, see this
/// module's calibration in `crates/collab-core`'s benchmark notes) is comfortably under the
/// frozen 65,536-byte `update_bytes_max`.
const CREATE_NODE_CHUNK: usize = 1_000;
/// Chunk size for [`submit_block_text_in_chunks`]: comfortably under `update_bytes_max` even
/// including the `CreateNode` overhead on a chunk that also creates the block.
const TEXT_CHUNK_CHARS: usize = 50_000;

/// Call-direction proof for `check_snapshot`'s `container_count` branch (independent of
/// `document_block_count` -- `NavigatorNode`, not `Block`).
#[tokio::test]
async fn ws_structural_limit_container_count_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("limit-container-count");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    // The shape ceilings are decided by the limit check of the apply, not by CPU: apply in
    // process so a slow machine cannot trip the window's CPU ceiling while the page is built.
    super::in_process_apply::enable(document_id);

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let limits = crate::flow::collab::limits::document_limits();

    let accepted_exact = match submit_create_nodes_in_chunks(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        "nav",
        NodeKind::NavigatorNode,
        limits.container_count_max,
        CREATE_NODE_CHUNK,
        "container-exact",
    )
    .await
    {
        AcceptOutcome::Accepted(accepted) => accepted,
        AcceptOutcome::Rejected(rejected) => {
            panic!("exactly container_count_max navigator nodes must be accepted, got {rejected:?}")
        }
    };
    let dispatch_after_exact = count_event_dispatch(&state, document_id).await;

    let plus_one_bytes = build_update_from_current(&state, document_id, |engine| {
        engine
            .apply_operation(&Operation::CreateNode {
                id: NodeId::from("nav-one-too-many"),
                parent: None,
                index: 0,
                kind: NodeKind::NavigatorNode,
            })
            .expect("the local candidate applies the op -- the server-side gate must reject it");
    })
    .await;

    let rejected = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        plus_one_bytes,
        "container-plus-one",
    )
    .await
    {
        AcceptOutcome::Rejected(rejected) => rejected,
        AcceptOutcome::Accepted(_) => panic!("one navigator node past container_count_max must be rejected"),
    };
    assert_eq!(rejected.code, RejectedCode::LimitExceeded);
    let details = rejected.details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "container_count");
    assert_eq!(details["limit"], limits.container_count_max as u64);

    let head_after_rejection = super::read_observed_head(&state.db, document_id)
        .await
        .expect("head reads")
        .expect("document row exists");
    assert_eq!(head_after_rejection.head_seq, accepted_exact.head_seq);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_after_exact);

    scratch.drop_self().await;
}

/// Call-direction proof for `check_snapshot`'s `document_block_count` branch (independent of
/// `container_count` -- `Block`, not `NavigatorNode`).
#[tokio::test]
async fn ws_structural_limit_document_block_count_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("limit-block-count");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    // The shape ceilings are decided by the limit check of the apply, not by CPU: apply in
    // process so a slow machine cannot trip the window's CPU ceiling while the page is built.
    super::in_process_apply::enable(document_id);

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let limits = crate::flow::collab::limits::document_limits();

    let initial_blocks = crate::flow::document::load_head_engine(&state.db, document_id)
        .await
        .expect("new page snapshot loads")
        .semantic_snapshot()
        .expect("new page semantics load")
        .nodes
        .values()
        .filter(|node| node.kind == NodeKind::Block && !node.deleted)
        .count();

    let accepted_exact = match submit_create_nodes_in_chunks(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        "blk",
        NodeKind::Block,
        limits
            .document_block_count_max
            .checked_sub(initial_blocks)
            .expect("bootstrap page is below the block ceiling"),
        CREATE_NODE_CHUNK,
        "block-count-exact",
    )
    .await
    {
        AcceptOutcome::Accepted(accepted) => accepted,
        AcceptOutcome::Rejected(rejected) => {
            panic!("exactly document_block_count_max blocks must be accepted, got {rejected:?}")
        }
    };
    let dispatch_after_exact = count_event_dispatch(&state, document_id).await;

    let plus_one_bytes = build_update_from_current(&state, document_id, |engine| {
        engine
            .apply_operation(&Operation::CreateNode {
                id: NodeId::from("blk-one-too-many"),
                parent: None,
                index: 0,
                kind: NodeKind::Block,
            })
            .expect("the local candidate applies the op -- the server-side gate must reject it");
    })
    .await;

    let rejected = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        plus_one_bytes,
        "block-count-plus-one",
    )
    .await
    {
        AcceptOutcome::Rejected(rejected) => rejected,
        AcceptOutcome::Accepted(_) => panic!("one block past document_block_count_max must be rejected"),
    };
    assert_eq!(rejected.code, RejectedCode::LimitExceeded);
    let details = rejected.details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "document_block_count");
    assert_eq!(details["limit"], limits.document_block_count_max as u64);

    let head_after_rejection = super::read_observed_head(&state.db, document_id)
        .await
        .expect("head reads")
        .expect("document row exists");
    assert_eq!(head_after_rejection.head_seq, accepted_exact.head_seq);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_after_exact);

    scratch.drop_self().await;
}

/// Call-direction proof for `check_snapshot`'s `text_block_chars` branch: one block's text at
/// exactly `text_block_chars_max` chars is accepted; one char more is rejected.
#[tokio::test]
async fn ws_structural_limit_text_block_chars_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("limit-text-block-chars");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    // The shape ceilings are decided by the limit check of the apply, not by CPU: apply in
    // process so a slow machine cannot trip the window's CPU ceiling while the page is built.
    super::in_process_apply::enable(document_id);

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let limits = crate::flow::collab::limits::document_limits();

    let accepted_exact = match submit_block_text_in_chunks(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        "blk-text",
        true,
        limits.text_block_chars_max,
        TEXT_CHUNK_CHARS,
        "text-chars-exact",
    )
    .await
    {
        AcceptOutcome::Accepted(accepted) => accepted,
        AcceptOutcome::Rejected(rejected) => {
            panic!("a block at exactly text_block_chars_max must be accepted, got {rejected:?}")
        }
    };
    let dispatch_after_exact = count_event_dispatch(&state, document_id).await;

    let plus_one_bytes = build_update_from_current(&state, document_id, |engine| {
        engine
            .apply_content_operation(&Operation::InsertText {
                id: NodeId::from("blk-text"),
                index: 0,
                text: "b".to_string(),
            })
            .expect("the local candidate applies the op -- the server-side gate must reject it");
    })
    .await;

    let rejected = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        plus_one_bytes,
        "text-chars-plus-one",
    )
    .await
    {
        AcceptOutcome::Rejected(rejected) => rejected,
        AcceptOutcome::Accepted(_) => panic!("one char past text_block_chars_max must be rejected"),
    };
    assert_eq!(rejected.code, RejectedCode::LimitExceeded);
    let details = rejected.details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "text_block_chars");
    assert_eq!(details["limit"], limits.text_block_chars_max as u64);

    let head_after_rejection = super::read_observed_head(&state.db, document_id)
        .await
        .expect("head reads")
        .expect("document row exists");
    assert_eq!(head_after_rejection.head_seq, accepted_exact.head_seq);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_after_exact);

    scratch.drop_self().await;
}

/// Call-direction proof for `check_snapshot`'s `document_text_chars` branch: ten blocks each
/// holding exactly `text_block_chars_max` chars sum to exactly `document_text_chars_max` (no
/// individual block ever exceeds `text_block_chars_max`, so that check never fires first).
/// One char more, in an eleventh block, is rejected `document_text_chars`.
#[tokio::test]
async fn ws_structural_limit_document_text_chars_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("limit-doc-text-chars");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    // The shape ceilings are decided by the limit check of the apply, not by CPU: apply in
    // process so a slow machine cannot trip the window's CPU ceiling while the page is built.
    super::in_process_apply::enable(document_id);

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();
    let limits = crate::flow::collab::limits::document_limits();
    assert_eq!(
        limits.document_text_chars_max,
        limits.text_block_chars_max * 10,
        "this fixture assumes document_text_chars_max is exactly 10x text_block_chars_max"
    );

    let mut dispatch_after_exact = 0i64;
    let mut accepted_exact = None;
    for block_index in 0..10 {
        let block_id = format!("blk-doc-{block_index}");
        let outcome = submit_block_text_in_chunks(
            &state,
            &cache,
            &coordinator,
            &registry,
            &snapshot_advancer,
            workspace_id,
            document_id,
            owner_id,
            &block_id,
            true,
            limits.text_block_chars_max,
            TEXT_CHUNK_CHARS,
            "doc-chars-exact",
        )
        .await;
        match outcome {
            AcceptOutcome::Accepted(accepted) => {
                dispatch_after_exact = count_event_dispatch(&state, document_id).await;
                accepted_exact = Some(accepted);
            }
            AcceptOutcome::Rejected(rejected) => panic!(
                "block {block_index}/10 at exactly text_block_chars_max must be accepted                      (document total is exactly document_text_chars_max only after the 10th), got {rejected:?}"
            ),
        }
    }
    let accepted_exact = accepted_exact.expect("the loop above always assigns Some on success");

    let plus_one_bytes = build_update_from_current(&state, document_id, |engine| {
        engine
            .apply_content_operation(&Operation::CreateNode {
                id: NodeId::from("blk-doc-one-too-many"),
                parent: None,
                index: 0,
                kind: NodeKind::Block,
            })
            .expect("create must succeed locally");
        engine
            .apply_content_operation(&Operation::InsertText {
                id: NodeId::from("blk-doc-one-too-many"),
                index: 0,
                text: "z".to_string(),
            })
            .expect("the local candidate applies the op -- the server-side gate must reject it");
    })
    .await;

    let rejected = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        plus_one_bytes,
        "doc-chars-plus-one",
    )
    .await
    {
        AcceptOutcome::Rejected(rejected) => rejected,
        AcceptOutcome::Accepted(_) => panic!("one char past document_text_chars_max must be rejected"),
    };
    assert_eq!(rejected.code, RejectedCode::LimitExceeded);
    let details = rejected.details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "document_text_chars");
    assert_eq!(details["limit"], limits.document_text_chars_max as u64);

    let head_after_rejection = super::read_observed_head(&state.db, document_id)
        .await
        .expect("head reads")
        .expect("document row exists");
    assert_eq!(head_after_rejection.head_seq, accepted_exact.head_seq);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_after_exact);

    scratch.drop_self().await;
}

/// Builds a real, decodable update whose exported byte length is exactly `target_len` --
/// used below to prove `update_bytes_max`'s exact-boundary-*accepted* case with genuine CRDT
/// content (unlike the plus-one case, which uses an arbitrary buffer precisely because
/// `InputLimits::validate_update` rejects on length before any decode, so its content does
/// not need to be valid at all). A single `CreateNode` + `InsertText` of `n` plain ASCII
/// characters grows the exported update by exactly one byte per character (Loro's
/// column-oriented encoding stores the text content as a contiguous byte span, no
/// per-character framing), so starting from a conservative overhead estimate and correcting
/// by the exact remaining delta converges in at most a couple of iterations.
async fn build_update_of_exact_len(state: &AppState, document_id: Uuid, block_id: &str, target_len: usize) -> Vec<u8> {
    let mut text_len = target_len.saturating_sub(200);
    for _ in 0..8 {
        let bytes = build_update_from_current(state, document_id, |engine| {
            engine
                .apply_content_operation(&Operation::CreateNode {
                    id: NodeId::from(block_id.to_string()),
                    parent: None,
                    index: 0,
                    kind: NodeKind::Block,
                })
                .expect("create must succeed locally");
            engine
                .apply_content_operation(&Operation::InsertText {
                    id: NodeId::from(block_id.to_string()),
                    index: 0,
                    text: "a".repeat(text_len),
                })
                .expect("insert must succeed locally");
        })
        .await;
        match bytes.len().cmp(&target_len) {
            std::cmp::Ordering::Equal => return bytes,
            std::cmp::Ordering::Less => text_len += target_len - bytes.len(),
            std::cmp::Ordering::Greater => text_len -= bytes.len() - target_len,
        }
    }
    panic!("could not converge on an update of exactly {target_len} bytes (last attempt used {text_len} chars)");
}

/// `update_bytes_max` (65,536 bytes) is checked by `InputLimits::validate_update` -- the very
/// first thing `accept_update` does, before `find_prior_update`, the coordinator permit, or
/// any other database access (see this module's `accept_update` doc comment). Proven here
/// with a real, decodable CRDT update at exactly the ceiling (fully applied, committed, and
/// counted in `event_dispatch`), and an arbitrary 65,537-byte buffer one byte over it:
/// rejected on length alone before ever being decoded, and provably a total no-op against the
/// document (head unchanged, no new `event_dispatch` row).
#[tokio::test]
async fn ws_structural_limit_update_bytes_exact_boundary_accepted_plus_one_rejected_zero_side_effects() {
    let scratch = scratch_or_skip!("limit-update-bytes");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    // The shape ceilings are decided by the limit check of the apply, not by CPU: apply in
    // process so a slow machine cannot trip the window's CPU ceiling while the page is built.
    super::in_process_apply::enable(document_id);

    let cache = WarmCache::new();
    let coordinator = DocumentCoordinator::new();
    let registry = SessionRegistry::new();
    let snapshot_advancer = SnapshotAdvancer::new();

    const UPDATE_BYTES_MAX: usize = 65_536;

    let exact_bytes =
        build_update_of_exact_len(&state, document_id, "update-bytes-boundary-block", UPDATE_BYTES_MAX).await;
    assert_eq!(
        exact_bytes.len(),
        UPDATE_BYTES_MAX,
        "the constructed fixture must hit the ceiling exactly"
    );

    let dispatch_before = count_event_dispatch(&state, document_id).await;
    let accepted_exact = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        exact_bytes,
        "update-bytes-exact",
    )
    .await
    {
        AcceptOutcome::Accepted(accepted) => accepted,
        AcceptOutcome::Rejected(rejected) => {
            panic!("an update of exactly update_bytes_max ({UPDATE_BYTES_MAX} bytes) must be accepted: {rejected:?}")
        }
    };
    let dispatch_after_exact = count_event_dispatch(&state, document_id).await;
    assert_eq!(
        dispatch_after_exact,
        dispatch_before + 1,
        "the accepted exact-boundary update must produce exactly one new event_dispatch row"
    );

    // update_bytes_max + 1 = 65537 bytes: arbitrary content is fine here (unlike the exact
    // boundary above) because `InputLimits::validate_update` rejects on length alone, before
    // this buffer is ever decoded.
    let plus_one_bytes = vec![0u8; UPDATE_BYTES_MAX + 1];
    let rejected = match submit(
        &state,
        &cache,
        &coordinator,
        &registry,
        &snapshot_advancer,
        workspace_id,
        document_id,
        owner_id,
        plus_one_bytes,
        "update-bytes-plus-one",
    )
    .await
    {
        AcceptOutcome::Rejected(rejected) => rejected,
        AcceptOutcome::Accepted(_) => {
            panic!(
                "a {}-byte update (one past update_bytes_max) must be rejected",
                UPDATE_BYTES_MAX + 1
            )
        }
    };
    assert_eq!(rejected.code, RejectedCode::LimitExceeded);
    let details = rejected.details.expect("a limit_exceeded rejection must carry details");
    assert_eq!(details["limit_kind"], "update_bytes");
    assert_eq!(details["limit"], UPDATE_BYTES_MAX as u64);
    assert_eq!(details["observed"], (UPDATE_BYTES_MAX + 1) as u64);

    let head_after_rejection = super::read_observed_head(&state.db, document_id)
        .await
        .expect("head reads")
        .expect("document row exists");
    assert_eq!(
        head_after_rejection.head_seq, accepted_exact.head_seq,
        "a rejected oversized update must never advance the document head"
    );
    assert_eq!(
        count_event_dispatch(&state, document_id).await,
        dispatch_after_exact,
        "a rejected oversized update must never produce a new event_dispatch row"
    );

    scratch.drop_self().await;
}

// ---- Retry / idempotency regression coverage (2026-08-30) ----

async fn document_snapshot(state: &AppState, document_id: Uuid) -> Vec<u8> {
    #[derive(FromQueryResult)]
    struct Row {
        snapshot: Vec<u8>,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("snapshot query runs")
    .expect("document row exists")
    .snapshot
}

async fn head_seq_of(state: &AppState, document_id: Uuid) -> i64 {
    super::read_observed_head(&state.db, document_id)
        .await
        .expect("head reads")
        .expect("document row exists")
        .head_seq
}

async fn plain_text_of(state: &AppState, object_id: Uuid) -> String {
    #[derive(FromQueryResult)]
    struct Row {
        plain_text: String,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT plain_text FROM flow_object_projections WHERE object_id = $1",
        vec![object_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("projection query runs")
    .expect("projection row exists")
    .plain_text
}

async fn update_id_at_seq(state: &AppState, document_id: Uuid, seq: i64) -> Uuid {
    #[derive(FromQueryResult)]
    struct Row {
        update_id: Uuid,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT update_id FROM collab_updates WHERE document_id = $1 AND seq = $2",
        vec![document_id.into(), seq.into()],
    ))
    .one(&state.db)
    .await
    .expect("update query runs")
    .expect("the update row exists")
    .update_id
}

async fn count_events_for_key(state: &AppState, workspace_id: Uuid, key: &str) -> i64 {
    #[derive(FromQueryResult)]
    struct Row {
        n: i64,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM business_events WHERE workspace_id = $1 AND idempotency_key = $2",
        vec![workspace_id.into(), key.into()],
    ))
    .one(&state.db)
    .await
    .expect("count query runs")
    .expect("count query returns a row")
    .n
}

async fn event_metadata(state: &AppState, event_id: Uuid) -> Value {
    #[derive(FromQueryResult)]
    struct Row {
        metadata: Value,
    }
    Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT metadata FROM business_events WHERE id = $1",
        vec![event_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("event metadata query runs")
    .expect("event row exists")
    .metadata
}

async fn event_frontiers(state: &AppState, event_id: Uuid) -> (Vec<u8>, Vec<u8>) {
    #[derive(FromQueryResult)]
    struct Row {
        before_frontier: Vec<u8>,
        after_frontier: Vec<u8>,
    }
    let row = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT before_frontier, after_frontier FROM collab_updates WHERE event_id = $1",
        vec![event_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("event frontier query runs")
    .expect("the event's update row exists");
    (row.before_frontier, row.after_frontier)
}

fn command_input(
    object_id: Uuid,
    actor_id: Uuid,
    command_type: &str,
    payload: Value,
    key: &str,
) -> ExecuteCommandInput {
    ExecuteCommandInput {
        origin: crate::flow::event_origin::CommandOrigin::first_request_from(
            crate::flow::event_origin::EventSurface::Rest,
        ),
        object_id,
        actor_id,
        principal_kind: "user".to_string(),
        role: "owner".to_string(),
        command_type: command_type.to_string(),
        payload,
        expected_frontier: None,
        idempotency_key: key.to_string(),
        message: None,
        origin_client_id: "retry-regression-test".to_string(),
    }
}

/// How long the deferred trigger below stalls `COMMIT` for, server-side.
const STALLED_COMMIT_MS: u64 = 400;
/// Staging budget the stalled-commit test runs [`super::run_locked_phase`] under: comfortably
/// longer than the five staged statements, comfortably shorter than [`STALLED_COMMIT_MS`], so
/// the deadline can only ever land *inside* `COMMIT`.
const STALL_TEST_STAGING_BUDGET_MS: u64 = 150;

/// Arms a `DEFERRABLE INITIALLY DEFERRED` constraint trigger on `collab_updates` whose body is
/// a `pg_sleep`. A deferred constraint trigger fires during commit processing, *after* the last
/// statement has already returned — so it stretches the `COMMIT` statement itself, which is the
/// only way to place a client-side deadline inside the commit window on purpose.
///
/// Measured against this `PostgreSQL`, the transaction's own `SET LOCAL statement_timeout = 100ms`
/// does not abort it (a 400 ms stall commits after 404 ms). That is a fact about the write path,
/// not just about this test: the server-side statement deadline the locked phase sets does not
/// bound `COMMIT`, so a client-side deadline wrapped around `COMMIT` is the *only* thing that
/// could ever cut one short — and cutting one short cannot roll it back.
async fn stall_commits_on_collab_updates(state: &AppState) {
    state
        .db
        .execute_unprepared(
            "CREATE FUNCTION test_stall_commit() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_sleep(0.4); RETURN NULL; END $$",
        )
        .await
        .expect("the stall function is created");
    state
        .db
        .execute_unprepared(
            "CREATE CONSTRAINT TRIGGER test_stall_commit_trigger AFTER INSERT ON collab_updates \
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION test_stall_commit()",
        )
        .await
        .expect("the stall trigger is created");
}

/// Defect 1. `collab-protocol-v1.md` ("lock wait/hold 超时...必须 rollback") and `limits-v1.md`
/// ("达到即 rollback,canonical head/event/dispatch work 不变") both define a lock-hold timeout as
/// *nothing was written*. `tokio::time::timeout` enforces a deadline by dropping the future it
/// wraps, and dropping a future that has already sent `COMMIT` does not un-send it — so while
/// the budget covered `COMMIT`, a commit landing on the deadline was reported to the caller as
/// a recoverable rejection while the row went in anyway.
///
/// The assertion is the invariant, not the branch: whatever the locked phase concludes must
/// agree with what the database actually holds once everything in flight has settled. The
/// settle sleep is essential — a commit stalled inside the trigger is not yet visible at the
/// instant the deadline fires, so reading immediately would agree with the wrong answer.
#[tokio::test]
async fn a_commit_that_outlives_the_lock_budget_is_never_reported_as_unwritten() {
    let scratch = scratch_or_skip!("commit-outlives-lock-budget");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    let snapshot = document_snapshot(&state, document_id).await;
    let (update_bytes, _engine) = a_valid_update_against(&snapshot);
    let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");
    let update_id = Uuid::new_v4();
    let head_before = head_seq_of(&state, document_id).await;

    let request = UpdateRequest {
        rebase_policy: crate::flow::collab::write::RebasePolicy::None,
        origin: crate::flow::event_origin::CommandOrigin::first_request_from(
            crate::flow::event_origin::EventSurface::Rest,
        ),
        document_id,
        update_id,
        bytes: update_bytes,
        idempotency_key: None,
        event_idempotency_key: None,
        origin_client_id: Some("stalled-commit".to_string()),
        message: None,
        actor_id: owner_id,
        actor_is_bot: false,
        workspace_id,
        checked_epoch,
        expected_frontier: None,
    };

    stall_commits_on_collab_updates(&state).await;

    let cache = WarmCache::new();
    let prepared = match super::hydrate_and_apply(&state.db, &cache, document_id, update_id, &request.bytes, None)
        .await
        .expect("hydrate does not hit a hard database error")
    {
        super::HydrateOutcome::Prepared(prepared) => prepared,
        super::HydrateOutcome::Rejected(_) => panic!("a valid update must hydrate cleanly"),
    };

    let outcome = super::run_locked_phase(
        &state.db,
        &request,
        &prepared,
        10,
        Duration::from_millis(STALL_TEST_STAGING_BUDGET_MS),
    )
    .await;

    // Let a commit that is still stalled inside the trigger finish before observing anything.
    tokio::time::sleep(Duration::from_millis(STALLED_COMMIT_MS * 3)).await;

    let rows = count_collab_updates(&state, document_id, update_id).await;
    let head_after = head_seq_of(&state, document_id).await;

    match outcome {
        super::LockedOutcome::Committed(accepted) => {
            assert_eq!(rows, 1, "a committed write must be in collab_updates");
            assert_eq!(
                head_after, accepted.head_seq,
                "a committed write must leave the head it reported"
            );
        }
        super::LockedOutcome::DeterministicRefusal => {
            // A deterministic refusal is rolled back exactly as `NotApplied` is; the only
            // difference is that it never re-enters the rebase loop.
            assert_eq!(
                rows, 0,
                "the locked phase refused deterministically, but the update is in collab_updates"
            );
            assert_eq!(
                head_after, head_before,
                "the locked phase refused deterministically, but the canonical head moved"
            );
        }
        super::LockedOutcome::Refused(err) => {
            assert_eq!(
                rows, 0,
                "the locked phase refused with {err:?}, but the update is in collab_updates"
            );
            assert_eq!(
                head_after, head_before,
                "the locked phase refused with {err:?}, but the canonical head moved"
            );
        }
        super::LockedOutcome::NotApplied(reason) => {
            assert_eq!(
                rows, 0,
                "the locked phase reported `{reason}` (write_state=not_applied), but the update is in \
                 collab_updates: the caller was told nothing was written while it was"
            );
            assert_eq!(
                head_after, head_before,
                "the locked phase reported `{reason}` (write_state=not_applied), but the canonical head moved"
            );
        }
        super::LockedOutcome::EpochMismatch => {
            panic!("no authorization change happened in this test")
        }
        // The one honest `unknown`: `COMMIT` itself errored, so neither answer is assertable.
        super::LockedOutcome::CommitUnknown => {}
    }

    scratch.drop_self().await;
}

/// Defect 2. The REST command surface has no `update_id` field, so it used to mint a fresh
/// `Uuid::new_v4()` per call — and, re-exporting its bytes from whatever head it then observed,
/// a fresh `content_hash` too. Both of `collab_updates`' dedup keys bypassed, one logical
/// command retried after a lost response applied its operations twice.
///
/// Asserts both halves: the retry adds no second copy of the text, *and* the id actually
/// persisted is the one derived from `(document_id, idempotency_key)`. The second assertion is
/// what carries the guarantee into the cases the application-level replay guard cannot reach —
/// notably two concurrent submissions of one key, where both pass that guard before either
/// commits and only the dedup key can stop the double apply.
#[tokio::test]
async fn retrying_a_semantic_patch_under_one_idempotency_key_applies_it_once() {
    let scratch = scratch_or_skip!("semantic-patch-retry-once");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    execute_command(
        &state,
        command_input(
            object_id,
            owner_id,
            "insert_block",
            serde_json::json!({"block_id": "blk-retry", "index": 0}),
            &Uuid::new_v4().to_string(),
        ),
    )
    .await
    .expect("the block is created");

    let key = Uuid::new_v4().to_string();
    let patch = serde_json::json!({
        "operations": [{"op": "insert_text", "id": "blk-retry", "index": 0, "text": "ONCE"}]
    });

    let first = execute_command(
        &state,
        command_input(object_id, owner_id, "semantic_patch", patch.clone(), &key),
    )
    .await
    .expect("the first submission is accepted");

    let metadata = event_metadata(&state, first.event_id).await;
    let (before_frontier, after_frontier) = event_frontiers(&state, first.event_id).await;
    assert_eq!(
        metadata["before_frontier"],
        super::encode_bytes(&before_frontier),
        "the audit envelope must carry the exact pre-update frontier"
    );
    assert_eq!(
        metadata["after_frontier"],
        super::encode_bytes(&after_frontier),
        "the audit envelope must carry the exact committed frontier"
    );
    assert_eq!(
        metadata["semantic_summary"],
        serde_json::json!({"action": "content_update"}),
        "the audit summary must stay on the safe action-only whitelist"
    );

    let persisted = update_id_at_seq(&state, document_id, first.accepted_seq).await;
    assert_eq!(
        persisted,
        super::replay_stable_update_id(document_id, &key),
        "the REST surface must derive `update_id` from (document_id, idempotency_key), so that a \
         retry of one logical command carries the same dedup key instead of a fresh random one"
    );

    // The retry a client makes after a lost/recoverable response: same intent, same key.
    let second = execute_command(
        &state,
        command_input(object_id, owner_id, "semantic_patch", patch, &key),
    )
    .await
    .expect("the retry must not fail");

    assert_eq!(
        plain_text_of(&state, object_id).await.matches("ONCE").count(),
        1,
        "retrying one logical semantic_patch must not insert its text a second time"
    );
    assert_eq!(
        second.accepted_seq, first.accepted_seq,
        "the retry must replay the original accepted seq, not advance the head again"
    );
    assert_eq!(head_seq_of(&state, document_id).await, first.accepted_seq);

    scratch.drop_self().await;
}

/// Defect 3. `flow.content.accepted` was the one business event written with
/// `idempotency_key: None`, which made `execute_command_authorized`'s `find_idempotent_event`
/// replay guard unreachable for all six content commands: a replayed key fell through to
/// `apply_content_command`, which for `insert_block` re-runs `CreateNode` on a node that now
/// exists and fails `DuplicateNode` — reporting a *permanent*, non-recoverable `invalid_update`
/// for a write that had in fact already succeeded. (With the raw insert still reachable, the
/// same replay hit `idx_collab_updates_idempotency` and came back as a retryable
/// `server_draining{contention}` instead — a compliant client retrying that forever.)
#[tokio::test]
async fn replaying_an_insert_block_key_returns_the_original_change_instead_of_duplicate_node() {
    let scratch = scratch_or_skip!("insert-block-key-replay");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    let key = Uuid::new_v4().to_string();
    let payload = serde_json::json!({"block_id": "blk-replay", "index": 0, "text": "BODY"});

    let first = execute_command(
        &state,
        command_input(object_id, owner_id, "insert_block", payload.clone(), &key),
    )
    .await
    .expect("the first insert_block is accepted");

    assert_eq!(
        count_events_for_key(&state, workspace_id, &key).await,
        1,
        "a content command must record its business event under the caller's idempotency_key, \
         or the replay guard can never match it"
    );

    let second = execute_command(
        &state,
        command_input(object_id, owner_id, "insert_block", payload, &key),
    )
    .await
    .expect("replaying the key must return the original change, not an error");

    assert_eq!(
        second.event_id, first.event_id,
        "the replay must come back from the idempotency guard with the original event"
    );
    assert_eq!(
        head_seq_of(&state, document_id).await,
        first.accepted_seq,
        "a replay must not advance the canonical head"
    );
    assert_eq!(
        plain_text_of(&state, object_id).await.matches("BODY").count(),
        1,
        "a replay must not add a second copy of the block's text"
    );
    assert_eq!(
        count_events_for_key(&state, workspace_id, &key).await,
        1,
        "a replay must not write a second business event under the same key"
    );

    scratch.drop_self().await;
}

/// `fanout::publish_document_update` inserts the durable notice, emits its wake-up hint and
/// returns the notice id. Its callers only log a failure (the canonical write stays accepted),
/// so no write-path test above can observe a wrongly reported failure; this pins the function
/// itself against a real database: `Ok(id)`, exactly one new `flow_fanout_notices` row with
/// that id, and a notification on the fanout channel carrying it.
mod base_cache_tests;
mod busy_tests;
mod timing_tests;

mod publication_tests;
mod tree_history_scan_tests;
