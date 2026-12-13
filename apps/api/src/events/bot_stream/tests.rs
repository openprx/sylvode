//! Unit tests for the unified bot event stream (`GET /api/v1/bot/events/stream`).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

use axum::http::Method;
use futures_util::StreamExt;
use platform::app::{AppState, FlowPermissionCacheSlot};
use platform::config::{AppConfig, OAuthConfig, Secret};
use sea_orm::DatabaseConnection;
use sv_credential::BotToken;

use super::*;
use crate::middleware::bot_auth::EventSurface;

const TEST_SECRET: &str = "bot-stream-test-signing-secret-0123456789abcdef";

fn test_state() -> AppState {
    AppState {
        cfg: AppConfig {
            app_name: "bot-stream-test".to_owned(),
            bind_addr: "127.0.0.1:0".to_owned(),
            database_url: Secret::new("postgres://unused/unused"),
            jwt_secret: Secret::new(TEST_SECRET),
            jwt_access_ttl_seconds: 900,
            jwt_refresh_ttl_seconds: 3600,
            allow_insecure_cookies: false,
            collab_allowed_origins: Vec::new(),
        },
        db: DatabaseConnection::Disconnected,
        flow_permission_cache: FlowPermissionCacheSlot::default(),
    }
}

fn test_hub(per_bot: usize, per_process: usize) -> Arc<BotStreamHub> {
    BotStreamHub::new(BotStreamLimits { per_bot, per_process }, BotStreamTuning::default())
}

fn bot_view(access: BotProjectAccess, project_filter: Option<Uuid>) -> BotView {
    let bot_id = Uuid::new_v4();
    BotView {
        bot_id,
        bot_user_id: bot_id,
        workspace_id: Uuid::new_v4(),
        project_access: access,
        project_filter,
    }
}

fn feed_row(
    event_type: &str,
    workspace_id: Uuid,
    project_id: Option<Uuid>,
    user_id: Option<Uuid>,
    subject: Value,
) -> FeedRow {
    let now = Timestamp::from_unix_timestamp(1_795_000_000, 0).expect("timestamp");
    FeedRow {
        seq: 101,
        event_type: event_type.to_owned(),
        workspace_id,
        project_id,
        user_id,
        subject,
        occurred_at: now,
        created_at: now,
    }
}

fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(*name, HeaderValue::from_static(value));
    }
    map
}

fn sample_bot_context(bot_id: Uuid, workspace_id: Uuid) -> BotAuthContext {
    BotAuthContext {
        bot_id,
        workspace_id,
        permissions: vec!["read".to_owned()],
        surface: EventSurface::Rest,
        tool_name: None,
        request_id: Uuid::new_v4(),
    }
}

fn sample_bot_token() -> String {
    BotToken::from_random_bytes(&[0x42; 32]).expose_secret().to_owned()
}

// -----------------------------------------------------------------------------------------------
// Defaults & config
// -----------------------------------------------------------------------------------------------

#[test]
fn config_and_limit_defaults_without_and_with_oauth() {
    let defaults = BotStreamConfig::from_oauth(None);
    assert_eq!(defaults.backfill_max_age_hours, 24);
    assert_eq!(defaults.backfill_max_events, 1000);
    assert_eq!(defaults.retention_days, 7);
    assert_eq!(defaults.window_secs(), 24 * 3600);

    let limits = BotStreamLimits::from_oauth(None);
    assert_eq!(limits.per_bot, 3);
    assert_eq!(limits.per_process, 500);

    let mut oauth = OAuthConfig::with_defaults("https://sv.example.test");
    oauth.event_backfill_max_age_hours = 48;
    oauth.event_backfill_max_events = 2500;
    oauth.event_feed_retention_days = 1;
    oauth.max_streams_per_process = 1200;

    let from_oauth = BotStreamConfig::from_oauth(Some(&oauth));
    assert_eq!(from_oauth.backfill_max_age_hours, 48);
    assert_eq!(from_oauth.backfill_max_events, 2500);
    assert_eq!(from_oauth.retention_days, 1);
    assert_eq!(
        from_oauth.window_secs(),
        86_400,
        "retention caps effective backfill window"
    );

    let limits_from_oauth = BotStreamLimits::from_oauth(Some(&oauth));
    assert_eq!(limits_from_oauth.per_bot, 3);
    assert_eq!(limits_from_oauth.per_process, 1200);

    let tuning = BotStreamTuning::default();
    assert_eq!(tuning.keepalive, Duration::from_secs(20));
    assert_eq!(tuning.idle_tick, Duration::from_secs(3));
    assert_eq!(tuning.live_cache_ttl, Duration::from_secs(2));
    assert_eq!(tuning.channel_capacity, 256);
    assert_eq!(tuning.lag_timeout, Duration::from_secs(30));
}

// -----------------------------------------------------------------------------------------------
// Domain-separated cursor tests
// -----------------------------------------------------------------------------------------------

#[test]
fn cursor_domain_separation_and_determinism() {
    let bot_key = CursorKey::derive_bot(TEST_SECRET).expect("bot key");
    let oauth_key = CursorKey::derive(TEST_SECRET).expect("oauth key");
    let bot_a = Uuid::new_v4();
    let bot_b = Uuid::new_v4();
    let pos = Position {
        seq: 9001,
        at: 1_795_000_123,
    };

    let bot_cursor = bot_key.encode(bot_a, pos).expect("seal bot cursor");
    let oauth_cursor = oauth_key.encode(bot_a, pos).expect("seal oauth cursor");

    assert_ne!(bot_cursor, oauth_cursor);
    assert_eq!(bot_key.decode(bot_a, &bot_cursor), Ok(pos));
    // Deterministic nonce -> identical cursor text for same (bot_id, position).
    assert_eq!(bot_key.encode(bot_a, pos).as_deref(), Some(bot_cursor.as_str()));
    // Cross-domain rejected in both directions.
    assert_eq!(bot_key.decode(bot_a, &oauth_cursor), Err(CursorError::Invalid));
    assert_eq!(oauth_key.decode(bot_a, &bot_cursor), Err(CursorError::Invalid));
    // Cross-bot rejected.
    assert_eq!(bot_key.decode(bot_b, &bot_cursor), Err(CursorError::Invalid));
}

// -----------------------------------------------------------------------------------------------
// Event classification, TypeFilter, and secret stripping
// -----------------------------------------------------------------------------------------------

#[test]
fn event_classification_and_type_filter() {
    let bot = bot_view(BotProjectAccess::Workspace, None);
    let other_agent = Uuid::new_v4();
    let project = Uuid::new_v4();

    // task.assigned: only for own agent.id
    let own_task = feed_row(
        "task.created",
        bot.workspace_id,
        Some(project),
        None,
        json!({"kind": "ai_task", "task_id": Uuid::new_v4(), "agent": {"id": bot.bot_user_id, "name": "Bot"}}),
    );
    assert_eq!(
        classify_event(&bot, routing_from_row(&own_task)),
        Some((BotEventKind::TaskAssigned, EventKind::TaskCreated))
    );
    let foreign_task = feed_row(
        "task.created",
        bot.workspace_id,
        Some(project),
        None,
        json!({"kind": "ai_task", "task_id": Uuid::new_v4(), "agent": {"id": other_agent, "name": "Other"}}),
    );
    assert_eq!(classify_event(&bot, routing_from_row(&foreign_task)), None);

    // task.status_changed: only for own agent.id
    let own_change = feed_row(
        "task.status_changed",
        bot.workspace_id,
        Some(project),
        None,
        json!({"kind": "ai_task", "agent": {"id": bot.bot_user_id}}),
    );
    assert_eq!(
        classify_event(&bot, routing_from_row(&own_change)),
        Some((BotEventKind::TaskStatusChanged, EventKind::TaskStatusChanged))
    );
    let foreign_change = feed_row(
        "task.status_changed",
        bot.workspace_id,
        Some(project),
        None,
        json!({"kind": "ai_task", "agent": {"id": other_agent}}),
    );
    assert_eq!(classify_event(&bot, routing_from_row(&foreign_change)), None);

    // comment.mentioned vs approval.requested vs notification.created
    let mentioned = feed_row(
        "notification.created",
        bot.workspace_id,
        Some(project),
        Some(bot.bot_user_id),
        json!({"notification_type": "mentioned", "content": "@bot check this"}),
    );
    assert_eq!(
        classify_event(&bot, routing_from_row(&mentioned)),
        Some((BotEventKind::CommentMentioned, EventKind::NotificationCreated))
    );

    let approval_note = feed_row(
        "notification.created",
        bot.workspace_id,
        Some(project),
        Some(bot.bot_user_id),
        json!({"notification_type": "approval_requested", "content": "Approve draft"}),
    );
    assert_eq!(
        classify_event(&bot, routing_from_row(&approval_note)),
        Some((BotEventKind::ApprovalRequested, EventKind::NotificationCreated))
    );

    let general_note = feed_row(
        "notification.created",
        bot.workspace_id,
        Some(project),
        Some(bot.bot_user_id),
        json!({"notification_type": "assignment", "content": "Assigned"}),
    );
    assert_eq!(
        classify_event(&bot, routing_from_row(&general_note)),
        Some((BotEventKind::NotificationCreated, EventKind::NotificationCreated))
    );

    // Notification for another user is refused.
    let other_user_note = feed_row(
        "notification.created",
        bot.workspace_id,
        Some(project),
        Some(other_agent),
        json!({"notification_type": "mentioned"}),
    );
    assert_eq!(classify_event(&bot, routing_from_row(&other_user_note)), None);

    // Direct v2 feed types
    for (raw, expected_bot, expected_feed) in [
        (
            "approval.requested",
            BotEventKind::ApprovalRequested,
            EventKind::ApprovalRequested,
        ),
        (
            "approval.resolved",
            BotEventKind::ApprovalResolved,
            EventKind::ApprovalResolved,
        ),
        (
            "form.record_submitted",
            BotEventKind::FormRecordSubmitted,
            EventKind::FormRecordSubmitted,
        ),
        (
            "alert.triggered",
            BotEventKind::AlertTriggered,
            EventKind::AlertTriggered,
        ),
        (
            "ai.input_required",
            BotEventKind::AiInputRequired,
            EventKind::AiInputRequired,
        ),
    ] {
        let row = feed_row(raw, bot.workspace_id, Some(project), None, json!({}));
        assert_eq!(
            classify_event(&bot, routing_from_row(&row)),
            Some((expected_bot, expected_feed)),
            "{raw}"
        );
        // Targeted to another user -> refused
        let targeted_other = feed_row(raw, bot.workspace_id, Some(project), Some(other_agent), json!({}));
        assert_eq!(classify_event(&bot, routing_from_row(&targeted_other)), None, "{raw}");
    }

    // notification.read and unknown types are not emitted on bot stream.
    let read_note = feed_row(
        "notification.read",
        bot.workspace_id,
        Some(project),
        Some(bot.bot_user_id),
        json!({}),
    );
    assert_eq!(classify_event(&bot, routing_from_row(&read_note)), None);
    let unknown = feed_row("unknown.event", bot.workspace_id, Some(project), None, json!({}));
    assert_eq!(classify_event(&bot, routing_from_row(&unknown)), None);
}

#[test]
fn type_filter_parsing_and_rejection() {
    let parsed = parse_bot_types("task.assigned, comment.mentioned , form.record_submitted").expect("valid types");
    assert!(parsed.contains(BotEventKind::TaskAssigned));
    assert!(parsed.contains(BotEventKind::CommentMentioned));
    assert!(parsed.contains(BotEventKind::FormRecordSubmitted));
    assert!(!parsed.contains(BotEventKind::AlertTriggered));

    let all = BotTypeFilter::all();
    for kind in BotEventKind::ALL {
        assert!(all.contains(kind));
        assert_eq!(BotEventKind::from_name(kind.as_str()), Some(kind));
    }

    for bad in [
        "",
        "task.created",
        "notification.read",
        "task.assigned,",
        "task.assigned,,alert.triggered",
        "TASK.ASSIGNED",
        "nope",
    ] {
        assert!(parse_bot_types(bad).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn form_record_submitted_strips_secret_fields_in_bot_envelope() {
    let bot_id = Uuid::new_v4();
    let ws = Uuid::new_v4();
    let project = Uuid::new_v4();
    let actor_id = Uuid::new_v4();
    let row = feed_row(
        "form.record_submitted",
        ws,
        Some(project),
        None,
        json!({
            "record_id": Uuid::new_v4(),
            "form_id": Uuid::new_v4(),
            "form_key": "deploy_req",
            "form_name": "Deploy Request",
            "title": "Prod deploy",
            "status": "submitted",
            "actor": {"id": actor_id, "name": "Alice", "secret": "never-leak"},
            "secret_field_keys": ["db_dsn"],
            "values": {
                "service": "api",
                "db_dsn": "postgres://secret-pass@db/prod",
                "api_key": "sk-super-secret",
                "password": "hunter2",
                "nested_secret": {"type": "secret", "value": "top-secret"}
            }
        }),
    );
    let projects = HashMap::from([(
        project,
        ProjectInfo {
            key: "OPS".to_owned(),
            name: "Operations".to_owned(),
        },
    )]);
    let envelope = bot_event_json(
        "cursor-1",
        bot_id,
        BotEventKind::FormRecordSubmitted,
        EventKind::FormRecordSubmitted,
        &row,
        &projects,
    );

    assert_eq!(envelope["spec"], BOT_EVENT_SPEC);
    assert_eq!(envelope["id"], "cursor-1");
    assert_eq!(envelope["type"], "form.record_submitted");
    assert_eq!(envelope["workspace_id"], json!(ws));
    assert_eq!(envelope["bot_id"], json!(bot_id));
    assert_eq!(
        envelope["project"],
        json!({"id": project, "key": "OPS", "name": "Operations"})
    );
    assert_eq!(envelope["actor"], json!({"id": actor_id, "name": "Alice"}));
    assert_eq!(envelope["subject"]["values"]["service"], "api");

    let serialized = envelope.to_string();
    for forbidden in [
        "secret-pass",
        "sk-super-secret",
        "hunter2",
        "top-secret",
        "never-leak",
        "db_dsn",
    ] {
        assert!(!serialized.contains(forbidden), "leaked {forbidden} in {serialized}");
    }
}

// -----------------------------------------------------------------------------------------------
// Project visibility matrix
// -----------------------------------------------------------------------------------------------

#[test]
fn project_visibility_matrix_workspace_projects_runner_and_unscoped() {
    let p_read = Uuid::new_v4();
    let p_comment = Uuid::new_v4();
    let p_write = Uuid::new_v4();
    let p_none = Uuid::new_v4();
    let p_unlisted = Uuid::new_v4();
    let other_ws = Uuid::new_v4();
    let all = BotTypeFilter::all();

    // 1. Workspace scope sees any project in its workspace, never another workspace.
    let ws_bot = bot_view(BotProjectAccess::Workspace, None);
    let row_in_ws = feed_row(
        "alert.triggered",
        ws_bot.workspace_id,
        Some(p_unlisted),
        None,
        json!({}),
    );
    assert_eq!(
        bot_candidacy(&ws_bot, all, routing_from_row(&row_in_ws)),
        BotCandidacy::Project {
            project_id: p_unlisted,
            bot_kind: BotEventKind::AlertTriggered,
            feed_kind: EventKind::AlertTriggered,
        }
    );
    let row_other_ws = feed_row("alert.triggered", other_ws, Some(p_unlisted), None, json!({}));
    assert_eq!(
        bot_candidacy(&ws_bot, all, routing_from_row(&row_other_ws)),
        BotCandidacy::Refused
    );

    // 2. Project-scoped bot with default=none: only read/comment/write explicit grants pass.
    let grants = HashMap::from([
        (p_read, Level::Read),
        (p_comment, Level::Comment),
        (p_write, Level::Write),
        (p_none, Level::None),
    ]);
    let scoped_none = bot_view(
        BotProjectAccess::Projects {
            default_level: Level::None,
            grants: grants.clone(),
        },
        None,
    );
    for allowed_pid in [p_read, p_comment, p_write] {
        let row = feed_row(
            "alert.triggered",
            scoped_none.workspace_id,
            Some(allowed_pid),
            None,
            json!({}),
        );
        assert!(matches!(
            bot_candidacy(&scoped_none, all, routing_from_row(&row)),
            BotCandidacy::Project { project_id, .. } if project_id == allowed_pid
        ));
    }
    for denied_pid in [p_none, p_unlisted] {
        let row = feed_row(
            "alert.triggered",
            scoped_none.workspace_id,
            Some(denied_pid),
            None,
            json!({}),
        );
        assert_eq!(
            bot_candidacy(&scoped_none, all, routing_from_row(&row)),
            BotCandidacy::Refused
        );
    }

    // 3. Project-scoped bot with default=read: unlisted project passes, explicit none denied.
    let scoped_read = bot_view(
        BotProjectAccess::Projects {
            default_level: Level::Read,
            grants,
        },
        None,
    );
    let row_unlisted = feed_row(
        "alert.triggered",
        scoped_read.workspace_id,
        Some(p_unlisted),
        None,
        json!({}),
    );
    assert!(matches!(
        bot_candidacy(&scoped_read, all, routing_from_row(&row_unlisted)),
        BotCandidacy::Project { project_id, .. } if project_id == p_unlisted
    ));
    let row_explicit_none = feed_row(
        "alert.triggered",
        scoped_read.workspace_id,
        Some(p_none),
        None,
        json!({}),
    );
    assert_eq!(
        bot_candidacy(&scoped_read, all, routing_from_row(&row_explicit_none)),
        BotCandidacy::Refused
    );

    // 4. Runner bot: only enabled connections pass.
    let runner_bot = bot_view(
        BotProjectAccess::Runner {
            enabled_projects: HashSet::from([p_write]),
        },
        None,
    );
    let row_enabled = feed_row(
        "alert.triggered",
        runner_bot.workspace_id,
        Some(p_write),
        None,
        json!({}),
    );
    assert!(matches!(
        bot_candidacy(&runner_bot, all, routing_from_row(&row_enabled)),
        BotCandidacy::Project { project_id, .. } if project_id == p_write
    ));
    let row_disabled = feed_row(
        "alert.triggered",
        runner_bot.workspace_id,
        Some(p_read),
        None,
        json!({}),
    );
    assert_eq!(
        bot_candidacy(&runner_bot, all, routing_from_row(&row_disabled)),
        BotCandidacy::Refused
    );

    // 5. Unscoped (project_id = None): ONLY delivered when user_id == Some(bot_user_id).
    let unscoped_own = feed_row(
        "notification.created",
        ws_bot.workspace_id,
        None,
        Some(ws_bot.bot_user_id),
        json!({"notification_type": "system"}),
    );
    assert_eq!(
        bot_candidacy(&ws_bot, all, routing_from_row(&unscoped_own)),
        BotCandidacy::Unscoped {
            bot_kind: BotEventKind::NotificationCreated,
            feed_kind: EventKind::NotificationCreated,
        }
    );
    let unscoped_broadcast = feed_row("alert.triggered", ws_bot.workspace_id, None, None, json!({}));
    assert_eq!(
        bot_candidacy(&ws_bot, all, routing_from_row(&unscoped_broadcast)),
        BotCandidacy::Refused
    );
    let unscoped_other_user = feed_row(
        "alert.triggered",
        ws_bot.workspace_id,
        None,
        Some(Uuid::new_v4()),
        json!({}),
    );
    assert_eq!(
        bot_candidacy(&ws_bot, all, routing_from_row(&unscoped_other_user)),
        BotCandidacy::Refused
    );

    // 6. Optional ?project_id= filter strictly restricts delivery to that project (excluding other
    // projects and unscoped events).
    let filtered_bot = bot_view(BotProjectAccess::Workspace, Some(p_read));
    let row_matching = feed_row(
        "alert.triggered",
        filtered_bot.workspace_id,
        Some(p_read),
        None,
        json!({}),
    );
    assert!(matches!(
        bot_candidacy(&filtered_bot, all, routing_from_row(&row_matching)),
        BotCandidacy::Project { project_id, .. } if project_id == p_read
    ));
    let row_different_project = feed_row(
        "alert.triggered",
        filtered_bot.workspace_id,
        Some(p_write),
        None,
        json!({}),
    );
    assert_eq!(
        bot_candidacy(&filtered_bot, all, routing_from_row(&row_different_project)),
        BotCandidacy::Refused
    );
    let row_unscoped_with_filter = feed_row(
        "notification.created",
        filtered_bot.workspace_id,
        None,
        Some(filtered_bot.bot_user_id),
        json!({"notification_type": "mentioned"}),
    );
    assert_eq!(
        bot_candidacy(&filtered_bot, all, routing_from_row(&row_unscoped_with_filter)),
        BotCandidacy::Refused
    );
}

// -----------------------------------------------------------------------------------------------
// Live bot state evaluation
// -----------------------------------------------------------------------------------------------

fn live_bot_row(ws: Uuid, hash: &str) -> LiveBotRow {
    LiveBotRow {
        workspace_id: ws,
        token_hash: hash.to_owned(),
        is_active: true,
        user_active: true,
        permissions: json!(["read"]),
        project_scope: "workspace".to_owned(),
        default_project_level: "none".to_owned(),
        runner: false,
        remaining_ms: Some(60_000),
    }
}

#[test]
fn live_bot_row_evaluation_enforces_revocation_and_expiry() {
    let ws = Uuid::new_v4();
    let hash = "abc123";

    assert_eq!(
        evaluate_live_row(Some(&live_bot_row(ws, hash)), ws, hash),
        Ok(Some(Duration::from_mins(1)))
    );

    let mut no_expiry = live_bot_row(ws, hash);
    no_expiry.remaining_ms = None;
    assert_eq!(evaluate_live_row(Some(&no_expiry), ws, hash), Ok(None));

    // Missing row
    assert_eq!(
        evaluate_live_row(None, ws, hash),
        Err(BotEndReason::Revoked("bot_revoked"))
    );

    // Deactivated bot
    let mut inactive = live_bot_row(ws, hash);
    inactive.is_active = false;
    assert_eq!(
        evaluate_live_row(Some(&inactive), ws, hash),
        Err(BotEndReason::Revoked("bot_revoked"))
    );

    // Deactivated user
    let mut user_inactive = live_bot_row(ws, hash);
    user_inactive.user_active = false;
    assert_eq!(
        evaluate_live_row(Some(&user_inactive), ws, hash),
        Err(BotEndReason::Revoked("bot_revoked"))
    );

    // Rotated token hash
    let mut rotated = live_bot_row(ws, "other-hash");
    rotated.is_active = true;
    assert_eq!(
        evaluate_live_row(Some(&rotated), ws, hash),
        Err(BotEndReason::Revoked("bot_revoked"))
    );

    // Wrong workspace
    assert_eq!(
        evaluate_live_row(Some(&live_bot_row(Uuid::new_v4(), hash)), ws, hash),
        Err(BotEndReason::Revoked("bot_revoked"))
    );

    // Lost read permission
    let mut no_perms = live_bot_row(ws, hash);
    no_perms.permissions = json!([]);
    assert_eq!(
        evaluate_live_row(Some(&no_perms), ws, hash),
        Err(BotEndReason::Revoked("bot_revoked"))
    );

    // Expired token
    let mut expired = live_bot_row(ws, hash);
    expired.remaining_ms = Some(0);
    assert_eq!(
        evaluate_live_row(Some(&expired), ws, hash),
        Err(BotEndReason::Reauth("token_expired"))
    );
    expired.remaining_ms = Some(-500);
    assert_eq!(
        evaluate_live_row(Some(&expired), ws, hash),
        Err(BotEndReason::Reauth("token_expired"))
    );
}

// -----------------------------------------------------------------------------------------------
// Concurrency limits, permit drop, body behavior, and shutdown
// -----------------------------------------------------------------------------------------------

#[test]
fn concurrency_limits_per_bot_and_per_process_and_permit_release() {
    let hub = test_hub(3, 5);
    let bot_a = Uuid::new_v4();
    let bot_b = Uuid::new_v4();

    let mut held: Vec<BotPermit> = (0..3)
        .map(|_| hub.try_acquire(bot_a).expect("within per-bot limit"))
        .collect();
    assert_eq!(hub.try_acquire(bot_a).err(), Some(BotLimitExceeded::Bot));

    // Another bot can still open up to process limit.
    held.push(hub.try_acquire(bot_b).expect("bot b slot 1"));
    held.push(hub.try_acquire(bot_b).expect("bot b slot 2"));
    assert_eq!(hub.open_streams(), 5);
    assert_eq!(hub.try_acquire(bot_b).err(), Some(BotLimitExceeded::Process));

    // Releasing one slot frees capacity immediately.
    held.pop();
    assert_eq!(hub.open_streams(), 4);
    held.push(hub.try_acquire(bot_b).expect("slot reclaimed"));

    // Dropping all permits cleans registry completely.
    drop(held);
    assert_eq!(hub.open_streams(), 0);
    assert!(hub.registry.lock().bots.is_empty());
}

async fn collect_body(body: Body) -> Vec<String> {
    let mut stream = body.into_data_stream();
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        out.push(String::from_utf8(chunk.expect("chunk").to_vec()).expect("utf8"));
    }
    out
}

#[tokio::test]
async fn stream_body_delivers_frames_and_control_close_replaces_queued_frames() {
    let hub = test_hub(3, 10);
    let bot = Uuid::new_v4();
    let permit = hub.try_acquire(bot).expect("permit");
    let (tx, rx) = mpsc::channel(8);
    let (close_tx, close_rx) = watch::channel(None);
    tx.send(Bytes::from_static(b"queued-1")).await.expect("send");
    tx.send(Bytes::from_static(b"queued-2")).await.expect("send");

    let revoked = control_frame(&control::revoked("bot_revoked"));
    close_tx.send_replace(Some(revoked.clone()));

    let chunks = tokio::time::timeout(Duration::from_secs(2), collect_body(stream_body(rx, close_rx, permit)))
        .await
        .expect("stream ends");
    assert_eq!(chunks, [String::from_utf8(revoked.to_vec()).expect("utf8")]);
    assert_eq!(hub.open_streams(), 0, "permit released when body ends");
    drop(tx);
}

#[tokio::test]
async fn single_frame_resync_body_emits_control_frame_and_releases_permit() {
    let hub = test_hub(1, 10);
    let bot = Uuid::new_v4();
    let permit = hub.try_acquire(bot).expect("permit");
    assert_eq!(hub.open_streams(), 1);

    let frame = control_frame(&control::resync_required(
        BotResyncReason::CursorExpired.as_str(),
        "2026-12-04T00:00:00Z",
    ));
    let chunks = collect_body(single_frame_body(frame, permit)).await;
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0].starts_with("event: sv.control\ndata: "));
    assert!(chunks[0].contains("\"type\":\"resync_required\""));
    assert!(chunks[0].contains("\"reason\":\"cursor_expired\""));
    assert!(chunks[0].ends_with("\n\n"));
    assert_eq!(hub.open_streams(), 0);
}

#[tokio::test]
async fn shutdown_signals_all_live_hubs() {
    let registry = Mutex::new(Vec::new());
    let first = test_hub(3, 10);
    let second = test_hub(3, 10);
    let dead = test_hub(3, 10);
    for hub in [&first, &second, &dead] {
        registry.lock().push(Arc::downgrade(hub));
    }
    drop(dead);
    let mut watchers = [first.shutdown.subscribe(), second.shutdown.subscribe()];
    shutdown_registered(&registry);
    for watcher in &mut watchers {
        watcher.changed().await.expect("notified");
        assert!(*watcher.borrow());
    }
    assert_eq!(registry.lock().len(), 2);
}

// -----------------------------------------------------------------------------------------------
// Wire frame & header formatting
// -----------------------------------------------------------------------------------------------

#[test]
fn wire_frames_and_control_shapes_match_contract() {
    let bot_id = Uuid::new_v4();
    let ws = Uuid::new_v4();
    let row = feed_row(
        "notification.created",
        ws,
        None,
        Some(bot_id),
        json!({"notification_id": Uuid::new_v4(), "notification_type": "system", "content": "hi"}),
    );
    let payload = bot_event_json(
        "sealed-id",
        bot_id,
        BotEventKind::NotificationCreated,
        EventKind::NotificationCreated,
        &row,
        &HashMap::new(),
    );
    assert_eq!(payload["spec"], "sylvode.bot_event.v1");
    assert_eq!(payload["id"], "sealed-id");
    assert_eq!(payload["type"], "notification.created");
    assert_eq!(payload["project"], Value::Null);
    assert!(payload.get("actor").is_none());

    let frame = event_frame("sealed-id", &payload);
    let text = std::str::from_utf8(&frame).expect("utf8");
    assert!(text.starts_with("id: sealed-id\nevent: sv.event\ndata: "));
    assert!(text.ends_with("\n\n"));

    let revoked = control_frame(&control::revoked("bot_revoked"));
    assert_eq!(
        std::str::from_utf8(&revoked).expect("utf8"),
        "event: sv.control\ndata: {\"reason\":\"bot_revoked\",\"type\":\"revoked\"}\n\n"
    );
    let reauth = control_frame(&control::reauth("token_expired"));
    assert_eq!(
        std::str::from_utf8(&reauth).expect("utf8"),
        "event: sv.control\ndata: {\"reason\":\"token_expired\",\"type\":\"reauth\"}\n\n"
    );
    let lagged = control_frame(&control::lagged("cur-1"));
    assert_eq!(
        std::str::from_utf8(&lagged).expect("utf8"),
        "event: sv.control\ndata: {\"last_sent\":\"cur-1\",\"type\":\"lagged\"}\n\n"
    );
    assert_eq!(keep_alive_frame().as_ref(), b": keep-alive\n\n");

    let hub = test_hub(1, 1);
    let permit = hub.try_acquire(bot_id).expect("permit");
    let response = sse_response(single_frame_body(Bytes::new(), permit));
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache, no-store");
    assert_eq!(response.headers()["x-accel-buffering"], "no");
}

#[test]
fn cursor_precedence_and_credential_query_detection() {
    let query = HashMap::from([("cursor".to_owned(), "from-query".to_owned())]);
    assert_eq!(
        presented_cursor(&headers(&[("last-event-id", "from-header")]), &query),
        Some("from-header")
    );
    assert_eq!(
        presented_cursor(&headers(&[("last-event-id", "")]), &query),
        Some("from-query")
    );
    assert_eq!(presented_cursor(&headers(&[]), &query), Some("from-query"));
    assert_eq!(presented_cursor(&headers(&[]), &HashMap::new()), None);

    for bad in [
        "token=svb_123",
        "access_token=svb_123",
        "types=task.assigned&TOKEN=svb_123",
        "%74%6f%6b%65%6e=svb_123",
        "%61%63%63%65%73%73%5f%74%6f%6b%65%6e=svb_123",
    ] {
        assert!(query_carries_credential(bad), "should reject {bad:?}");
    }
    for ok in ["", "cursor=abc", "types=task.assigned&project_key=SV", "token_id=123"] {
        assert!(!query_carries_credential(ok), "should allow {ok:?}");
    }
}

// -----------------------------------------------------------------------------------------------
// Handler fail-closed HTTP validation tests (no DB required)
// -----------------------------------------------------------------------------------------------

async fn call_open(
    ctx: Arc<BotStreamContext>,
    uri: &str,
    extra_headers: &[(&'static str, String)],
    bot_ctx: Option<BotAuthContext>,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder().method(Method::GET).uri(uri);
    for (k, v) in extra_headers {
        builder = builder.header(*k, v.as_str());
    }
    let mut request = builder.body(Body::empty()).expect("request");
    if let Some(ctx) = bot_ctx {
        request.extensions_mut().insert(ctx);
    }
    let response = open(&test_state(), &ctx, request)
        .await
        .unwrap_or_else(|err_resp| *err_resp);
    let status = response.status();
    let resp_headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, resp_headers, json)
}

#[tokio::test]
async fn handler_rejects_query_credentials_non_bots_bad_params_and_invalid_cursors() {
    let ctx = BotStreamContext::new(
        BotStreamConfig::default(),
        BotStreamLimits::default(),
        BotStreamTuning::default(),
    );
    let bot_id = Uuid::new_v4();
    let ws_id = Uuid::new_v4();
    let token = sample_bot_token();
    let auth = vec![("authorization", format!("Bearer {token}"))];

    // 1. ?token= and ?access_token= rejected with 400 Bad Request
    for uri in [
        format!("{BOT_STREAM_PATH}?token={token}"),
        format!("{BOT_STREAM_PATH}?access_token={token}"),
    ] {
        let (status, _, body) = call_open(Arc::clone(&ctx), &uri, &auth, Some(sample_bot_context(bot_id, ws_id))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
    }

    // 2. Human JWT / OAuth (missing BotAuthContext) rejected with 403 Forbidden
    let (status, _, body) = call_open(Arc::clone(&ctx), BOT_STREAM_PATH, &[], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["message"], "bot token required");

    // 3. Unknown ?types= -> 400 Bad Request
    let (status, _, _) = call_open(
        Arc::clone(&ctx),
        &format!("{BOT_STREAM_PATH}?types=bogus.type"),
        &auth,
        Some(sample_bot_context(bot_id, ws_id)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 4. Malformed ?project_id= -> 400 Bad Request
    let (status, _, _) = call_open(
        Arc::clone(&ctx),
        &format!("{BOT_STREAM_PATH}?project_id=not-a-uuid"),
        &auth,
        Some(sample_bot_context(bot_id, ws_id)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 5. Blank ?project_key= -> 400 Bad Request
    let (status, _, _) = call_open(
        Arc::clone(&ctx),
        &format!("{BOT_STREAM_PATH}?project_key=%20%20"),
        &auth,
        Some(sample_bot_context(bot_id, ws_id)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 6. Malformed cursor -> 400 invalid_cursor
    let (status, _, body) = call_open(
        Arc::clone(&ctx),
        &format!("{BOT_STREAM_PATH}?cursor=not-valid"),
        &auth,
        Some(sample_bot_context(bot_id, ws_id)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_cursor");

    // 7. OAuth cursor presented to bot endpoint -> 400 invalid_cursor
    let oauth_key = CursorKey::derive(TEST_SECRET).expect("oauth key");
    let oauth_cursor = oauth_key
        .encode(
            bot_id,
            Position {
                seq: 10,
                at: 1_795_000_000,
            },
        )
        .expect("cursor");
    let mut headers_with_id = auth.clone();
    headers_with_id.push(("last-event-id", oauth_cursor));
    let (status, _, body) = call_open(
        Arc::clone(&ctx),
        BOT_STREAM_PATH,
        &headers_with_id,
        Some(sample_bot_context(bot_id, ws_id)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_cursor");

    // 8. Wrong-bot cursor -> 400 invalid_cursor
    let bot_key = CursorKey::derive_bot(TEST_SECRET).expect("bot key");
    let other_bot_cursor = bot_key
        .encode(
            Uuid::new_v4(),
            Position {
                seq: 10,
                at: 1_795_000_000,
            },
        )
        .expect("cursor");
    let (status, _, body) = call_open(
        Arc::clone(&ctx),
        &format!("{BOT_STREAM_PATH}?cursor={other_bot_cursor}"),
        &auth,
        Some(sample_bot_context(bot_id, ws_id)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_cursor");

    // 9. Hub shutting down -> 503 Service Unavailable with Retry-After
    ctx.hub.shutdown();
    let (status, resp_headers, _) = call_open(
        Arc::clone(&ctx),
        BOT_STREAM_PATH,
        &auth,
        Some(sample_bot_context(bot_id, ws_id)),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resp_headers[header::RETRY_AFTER], "30");
}

#[tokio::test]
async fn enforce_http_error_status_promotes_middleware_envelopes_and_preserves_sse() {
    use crate::error::ApiError;
    use axum::{Router, middleware as axum_middleware, routing::get};
    use tower::ServiceExt as _;

    async fn fake_auth(request: Request, next: axum_middleware::Next) -> Response {
        match request.uri().query() {
            Some("case=unauth") => ApiError::Unauthorized("missing access token".to_owned()).into_response(),
            Some("case=surface") => {
                ApiError::Unauthorized("bot credential is not valid for the presented transport".to_owned())
                    .into_response()
            }
            Some("case=forbidden") => ApiError::Forbidden("insufficient permissions".to_owned()).into_response(),
            Some("case=json_only") => (
                StatusCode::OK,
                axum::Json(json!({"code": 401, "message": "unauthorized"})),
            )
                .into_response(),
            _ => next.run(request).await,
        }
    }

    async fn ok_sse() -> Response {
        sse_response(Body::from(": keep-alive\n\n"))
    }

    let app = Router::new().route(
        BOT_STREAM_PATH,
        get(ok_sse)
            .route_layer(axum_middleware::from_fn(fake_auth))
            .route_layer(axum_middleware::from_fn(enforce_http_error_status)),
    );

    // Missing Authorization -> real HTTP 401 + WWW-Authenticate: Bearer
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{BOT_STREAM_PATH}?case=unauth"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(resp.headers()[header::WWW_AUTHENTICATE], "Bearer");

    // Surface mismatch -> real HTTP 401 + WWW-Authenticate: Bearer
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{BOT_STREAM_PATH}?case=surface"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(resp.headers()[header::WWW_AUTHENTICATE], "Bearer");

    // Forbidden envelope -> real HTTP 403
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{BOT_STREAM_PATH}?case=forbidden"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // JSON envelope without OperationResponseMeta -> fallback still promotes to real HTTP 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{BOT_STREAM_PATH}?case=json_only"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(resp.headers()[header::WWW_AUTHENTICATE], "Bearer");

    // Valid SSE response -> untouched HTTP 200 text/event-stream
    let resp = app
        .oneshot(
            Request::builder()
                .uri(BOT_STREAM_PATH)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/event-stream");
}
