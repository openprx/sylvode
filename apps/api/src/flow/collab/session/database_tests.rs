use base64::Engine;
use collab_core::{CollabEngine, LoroCollabEngine};
use platform::{
    app::AppState,
    config::{AppConfig, Secret},
};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, FromQueryResult};
use sha2::Digest;
use uuid::Uuid;

use super::{Frame, GapResolution, PROTOCOL_VERSION, plan_gap_resolution, register_after_bootstrap, reverify_open};
use crate::error::{ApiError, ApiErrorKind};
use crate::flow::collab::authz;
use crate::flow::collab::cache::WarmCache;
use crate::flow::collab::coordinator::DocumentCoordinator;
use crate::flow::collab::registry::{RegistrationError, SessionRegistry};
use crate::flow::collab::snapshot::SnapshotAdvancer;
use crate::flow::collab::ticket::ConsumedTicket;
use crate::flow::collab::write::{self, AcceptOutcome, UpdateRequest};
use crate::flow::collab::{bootstrap, limits};
use crate::flow::command::{CreateObjectInput, create_object};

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

    let name = format!("sylvode_session_{label}");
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
            app_name: "session-test".to_string(),
            bind_addr: "127.0.0.1:0".to_string(),
            database_url: Secret::new("postgres://unused/unused"),
            jwt_secret: Secret::new("session-test-secret"),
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
        .execute(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            sql,
            values,
        ))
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
        vec![owner_id.into(), format!("{owner_id}@session-test.test").into()],
    )
    .await;
    exec(
        state,
        "INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 'session test', $3)",
        vec![
            workspace_id.into(),
            format!("ws-{workspace_id}").into(),
            owner_id.into(),
        ],
    )
    .await;
    exec(
        state,
        "INSERT INTO flow_workspace_settings (workspace_id, flow_enabled) VALUES ($1, true) ON CONFLICT (workspace_id) DO UPDATE SET flow_enabled = EXCLUDED.flow_enabled",
        vec![workspace_id.into()],
    )
    .await;
    exec(
        state,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
        vec![workspace_id.into(), owner_id.into()],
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
            title: "Gap Resolution Test Page".to_string(),
            idempotency_key: Uuid::new_v4().to_string(),
            message: None,
        },
    )
    .await
    .expect("object creation succeeds");
    (accepted.object.id, accepted.object.document_id)
}

#[tokio::test]
async fn stale_but_still_authorized_open_rechecks_and_registers_before_snapshot() {
    let scratch = scratch_or_skip!("stale-open-recheck");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let consumed = ConsumedTicket {
        console_session_id: Uuid::new_v4(),
        user_id: owner_id,
        workspace_id,
        document_id,
        client_id: "stale-open-recheck".to_string(),
    };
    let Ok(initial) = reverify_open(&state, &consumed).await else {
        panic!("initial authorization must be decidable and sufficient")
    };

    exec(
        &state,
        "UPDATE flow_workspace_settings SET authz_epoch = authz_epoch + 1 WHERE workspace_id = $1",
        vec![workspace_id.into()],
    )
    .await;
    let registry = SessionRegistry::new();
    let next_epoch = initial.checked_epoch + 1;
    assert!(
        registry
            .observe_epoch_and_workspace_sessions(workspace_id, next_epoch)
            .is_empty()
    );
    let session_id = Uuid::new_v4();
    assert!(matches!(
        registry.try_register_authorized(
            document_id,
            object_id,
            owner_id,
            workspace_id,
            session_id,
            initial.checked_epoch,
        ),
        Err(RegistrationError::StaleAuthorization)
    ));

    let Ok((_registered, refreshed)) =
        register_after_bootstrap(&state, &registry, &consumed, session_id, initial).await
    else {
        panic!("an unrelated epoch bump must re-check and admit this authorized open")
    };
    assert_eq!(refreshed.checked_epoch, next_epoch);
    assert_eq!(refreshed.object_id, object_id);
    assert_eq!(registry.session_count(document_id), 1);
    registry.unregister(document_id, session_id);
    scratch.drop_self().await;
}

/// Commits `count` real, sequential updates through the exact production write path, returning
/// each commit's `write::Accepted`.
async fn commit_n_updates(
    state: &AppState,
    document_id: Uuid,
    workspace_id: Uuid,
    actor_id: Uuid,
    count: usize,
) -> Vec<write::Accepted> {
    #[derive(FromQueryResult)]
    struct SnapshotRow {
        snapshot: Vec<u8>,
    }
    let snapshot_row = SnapshotRow::find_by_statement(sea_orm::Statement::from_sql_and_values(
        sea_orm::DbBackend::Postgres,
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

    let mut committed = Vec::with_capacity(count);
    for i in 0..count {
        let base_frontier = engine.frontier();
        engine.set_title(&format!("gap-test-{i}")).expect("set_title succeeds");
        let bytes = engine.export_from(&base_frontier).expect("export succeeds");
        let checked_epoch = authz::read_epoch(&state.db, workspace_id).await.expect("epoch reads");
        let outcome = write::accept_update(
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
                origin_client_id: Some("gap-test".to_string()),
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
        let accepted = match outcome {
            AcceptOutcome::Accepted(accepted) => accepted,
            AcceptOutcome::Rejected(rejected) => panic!("expected Accepted for commit {i}, got {rejected:?}"),
        };
        committed.push(accepted);
    }
    committed
}

fn accepted_frame(document_id: Uuid, accepted: &write::Accepted) -> Frame {
    Frame::Accepted {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: accepted.update_id,
        head_seq: accepted.head_seq,
        head_frontier: super::BASE64.encode(&accepted.head_frontier),
        projection_seq: accepted.projection_seq,
        event_id: accepted.event_id,
    }
}

#[tokio::test]
async fn plan_gap_resolution_backfills_a_full_gap_and_orders_frames_seq_then_paired_then_revealing() {
    let scratch = scratch_or_skip!("gap-plan-backfill");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    // Simulates: this session's egress next expected seq 1, but the notice that reached it
    // is seq 4 -- exactly the shape a startup race (commits 1..=3 landing between this
    // session's snapshot load and its registry registration) produces.
    let committed = commit_n_updates(&state, document_id, workspace_id, owner_id, 4).await;
    let revealing = &committed[3];
    let revealing_frame = accepted_frame(document_id, revealing);

    let plan = plan_gap_resolution(
        &state.db,
        document_id,
        1,
        3,
        revealing.head_seq,
        None,
        revealing_frame.clone(),
    )
    .await;

    let GapResolution::Backfilled { frames, advance_to } = plan else {
        panic!("expected a full backfill, got a resync");
    };
    assert_eq!(
        advance_to, 4,
        "sequencer must advance to the revealing seq, not just past the gap"
    );
    // 3 backfilled (update, accepted) pairs + the revealing frame itself.
    assert_eq!(frames.len(), 7);

    let backfilled_seqs: Vec<i64> = frames
        .iter()
        .filter_map(|f| match f {
            Frame::Accepted { head_seq, .. } => Some(*head_seq),
            _ => None,
        })
        .collect();
    assert_eq!(
        backfilled_seqs,
        vec![1, 2, 3, 4],
        "backfilled accepted frames must be seq-ordered, ending with the revealing notice itself"
    );
    // update/accepted pairing: frames[0]/[1] is seq 1, frames[2]/[3] is seq 2, etc.
    for (i, expected_seq) in [1i64, 2, 3].into_iter().enumerate() {
        let Frame::Update { update_id, .. } = &frames[i * 2] else {
            panic!("frame {} must be an Update", i * 2);
        };
        let Frame::Accepted {
            head_seq,
            update_id: accepted_update_id,
            ..
        } = &frames[i * 2 + 1]
        else {
            panic!("frame {} must be an Accepted", i * 2 + 1);
        };
        assert_eq!(*head_seq, expected_seq);
        assert_eq!(
            update_id, accepted_update_id,
            "the Update/Accepted pair must share update_id"
        );
    }
    assert_eq!(
        frames[6], revealing_frame,
        "the last frame must be the notice that revealed the gap"
    );

    scratch.drop_self().await;
}

#[tokio::test]
async fn plan_gap_resolution_includes_the_paired_update_before_the_revealing_accepted() {
    let scratch = scratch_or_skip!("gap-plan-paired");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    let committed = commit_n_updates(&state, document_id, workspace_id, owner_id, 2).await;
    let revealing = &committed[1];
    let revealing_frame = accepted_frame(document_id, revealing);
    let paired_update = Frame::Update {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: revealing.update_id,
        base_frontier: super::BASE64.encode(&revealing.before_frontier),
        bytes: "cGFpcmVk".to_string(),
        idempotency_key: None,
        origin: "gap-test".to_string(),
        message: None,
    };

    let plan = plan_gap_resolution(
        &state.db,
        document_id,
        1,
        1,
        revealing.head_seq,
        Some(paired_update.clone()),
        revealing_frame.clone(),
    )
    .await;

    let GapResolution::Backfilled { frames, .. } = plan else {
        panic!("expected a full backfill");
    };
    // 1 backfilled pair (seq 1) + the paired update + the revealing accepted.
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[2], paired_update);
    assert_eq!(frames[3], revealing_frame);

    scratch.drop_self().await;
}

#[tokio::test]
async fn plan_gap_resolution_resyncs_and_never_forwards_the_revealing_notice_when_backfill_is_short() {
    let scratch = scratch_or_skip!("gap-plan-resync");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    // Only one real commit exists; a gap claiming to cover seq 1..=5 cannot be backfilled.
    let committed = commit_n_updates(&state, document_id, workspace_id, owner_id, 1).await;
    let revealing_frame = Frame::Accepted {
        protocol_version: PROTOCOL_VERSION,
        document_id,
        update_id: Uuid::new_v4(),
        head_seq: 6,
        head_frontier: super::BASE64.encode(&committed[0].head_frontier),
        projection_seq: 6,
        event_id: Uuid::new_v4(),
    };

    let plan = plan_gap_resolution(&state.db, document_id, 1, 5, 6, None, revealing_frame).await;

    let GapResolution::Resync { frame } = plan else {
        panic!("expected a resync -- only 1 of 5 requested rows exists");
    };
    let Frame::Resync {
        reason,
        minimum_snapshot_seq,
        ..
    } = frame
    else {
        panic!("expected a Resync frame");
    };
    assert_eq!(reason, "outbound_gap");
    assert_eq!(minimum_snapshot_seq, Some(0));

    scratch.drop_self().await;
}

/// Proves `bootstrap_decoded_bytes_max` is wired into the real `bootstrap::load` call path,
/// not only into `check_bootstrap_decoded_bytes` in isolation (`session::tests`'s own
/// `bootstrap_decoded_bytes_exact_boundary_...` only calls that pure function directly, so it
/// alone could not detect the wiring itself being removed from `load`). Writes the document's
/// `snapshot` bytes directly (bypassing the real CRDT write path entirely -- `load` never
/// hashes or otherwise validates `snapshot` bytes, only the tail's `content_hash` chain, and
/// this document has zero tail rows) at the exact ceiling (accepted) and one byte over
/// (rejected `limit_exceeded`), against the real `collab_documents` row through a real
/// database. The fixture also updates the persisted checksum: v0.8 verifies snapshots before
/// applying the decoded-size ceiling, so stale checksum metadata would test corruption rather
/// than the intended exact/+1 size boundary.
#[tokio::test]
async fn bootstrap_load_enforces_the_decoded_bytes_ceiling_against_a_real_document_row() {
    let scratch = scratch_or_skip!("bootstrap-decoded-bytes-ceiling");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    let at_ceiling = vec![0u8; usize::try_from(limits::BOOTSTRAP_DECODED_BYTES_MAX).expect("fits usize")];
    let at_ceiling_checksum = hex::encode(sha2::Sha256::digest(&at_ceiling));
    exec(
        &state,
        "UPDATE collab_documents SET snapshot = $1, snapshot_checksum = $2 WHERE id = $3",
        vec![at_ceiling.into(), at_ceiling_checksum.into(), document_id.into()],
    )
    .await;
    let accepted = bootstrap::load(&state.db, document_id).await;
    assert!(
        accepted.is_ok(),
        "a document with exactly BOOTSTRAP_DECODED_BYTES_MAX decoded bytes must be accepted, got {accepted:?}"
    );

    let over_ceiling = vec![0u8; usize::try_from(limits::BOOTSTRAP_DECODED_BYTES_MAX).expect("fits usize") + 1];
    let over_ceiling_checksum = hex::encode(sha2::Sha256::digest(&over_ceiling));
    exec(
        &state,
        "UPDATE collab_documents SET snapshot = $1, snapshot_checksum = $2 WHERE id = $3",
        vec![over_ceiling.into(), over_ceiling_checksum.into(), document_id.into()],
    )
    .await;
    match bootstrap::load(&state.db, document_id).await {
        Err(ApiError::Typed {
            kind: ApiErrorKind::LimitExceeded,
            details: Some(details),
            ..
        }) => {
            assert_eq!(details["limit_kind"], "bootstrap_decoded_bytes");
            assert_eq!(details["limit"], limits::BOOTSTRAP_DECODED_BYTES_MAX);
            assert_eq!(details["observed"], limits::BOOTSTRAP_DECODED_BYTES_MAX + 1);
        }
        other => panic!(
            "expected a real bootstrap::load call to reject with limit_exceeded(bootstrap_decoded_bytes), got {other:?}"
        ),
    }

    scratch.drop_self().await;
}

/// Proves `bootstrap_response_bytes_max` is wired into the real `bootstrap::load` call path,
/// the same way the decoded-bytes test above does. `bootstrap_decoded_bytes` (snapshot + tail
/// update bytes only, per its own definition) does not count `head_frontier`, so an oversized
/// `head_frontier` pushes `estimated_response_bytes` over its ceiling while
/// `check_bootstrap_decoded_bytes` still passes -- exercising `check_bootstrap_response_bytes`
/// specifically, not `check_bootstrap_decoded_bytes` a second time. Zero tail rows means the
/// only integrity requirement `load` imposes on the frontier is
/// `snapshot_frontier == head_frontier` (`running_frontier` never advances past
/// `doc.snapshot_frontier` when there is nothing to fold in), which setting both columns to
/// the identical oversized, well-formed version vector satisfies.
/// A well-formed version-vector frontier of at least `min_bytes` bytes: `load` compares
/// frontiers as decoded version vectors, so padding bytes are no longer a valid frontier.
/// Each entry is a 9-byte peer varint plus a 1-byte counter.
fn wide_frontier(min_bytes: usize) -> Vec<u8> {
    fn varint(out: &mut Vec<u8>, mut value: u64) {
        while value >= 0x80 {
            out.push(value.to_le_bytes()[0] | 0x80);
            value >>= 7;
        }
        out.push(value.to_le_bytes()[0]);
    }
    let entries = u64::try_from(min_bytes.div_ceil(10)).unwrap();
    let mut out = Vec::with_capacity(min_bytes + 10);
    varint(&mut out, entries);
    for peer in 0..entries {
        varint(&mut out, (1_u64 << 62) + peer);
        out.push(2); // zigzag(1)
    }
    out
}

#[tokio::test]
async fn bootstrap_load_enforces_the_response_bytes_ceiling_against_a_real_document_row() {
    let scratch = scratch_or_skip!("bootstrap-response-bytes-ceiling");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (_object_id, document_id) = create_page(&state, workspace_id, owner_id).await;

    // Comfortably under `bootstrap_decoded_bytes_max` on its own (well under 1 MiB); large
    // enough that a genuinely wired response-bytes check, not merely luck, is what accepts it.
    let modest_frontier = wide_frontier(4096);
    exec(
        &state,
        "UPDATE collab_documents SET snapshot_frontier = $1, head_frontier = $1 WHERE id = $2",
        vec![modest_frontier.into(), document_id.into()],
    )
    .await;
    let accepted = bootstrap::load(&state.db, document_id).await;
    assert!(
        accepted.is_ok(),
        "a modest head_frontier must not trip bootstrap_response_bytes, got {accepted:?}"
    );

    // `estimated_response_bytes` ~= base64_len(snapshot) + base64_len(head_frontier) + a fixed
    // per-tail-update allowance (zero tail rows here, so that term is zero). This document's
    // `snapshot` is a real but tiny CRDT export (well under 1 KiB), so an oversized
    // `head_frontier` alone must decide this: `BOOTSTRAP_DECODED_BYTES_MAX` never even sees
    // `head_frontier`'s length (its own definition is `snapshot.len() + sum(tail bytes)`), so
    // this exercises `check_bootstrap_response_bytes` without `check_bootstrap_decoded_bytes`
    // ever objecting first.
    let oversized_frontier = wide_frontier(9_500_000);
    exec(
        &state,
        "UPDATE collab_documents SET snapshot_frontier = $1, head_frontier = $1 WHERE id = $2",
        vec![oversized_frontier.into(), document_id.into()],
    )
    .await;
    match bootstrap::load(&state.db, document_id).await {
        Err(ApiError::Typed {
            kind: ApiErrorKind::LimitExceeded,
            details: Some(details),
            ..
        }) => {
            assert_eq!(details["limit_kind"], "bootstrap_response_bytes");
            assert_eq!(details["limit"], limits::BOOTSTRAP_RESPONSE_BYTES_MAX);
        }
        other => panic!(
            "expected a real bootstrap::load call to reject with limit_exceeded(bootstrap_response_bytes), got {other:?}"
        ),
    }

    scratch.drop_self().await;
}
