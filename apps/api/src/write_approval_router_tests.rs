//! The write-approval gate through the real router (MCP/MRTR design 2A): hold, dedup, exempt
//! routes, refusals, approval and replay, races, expiry and withdrawal.
//!
//! The cast is the fixture of `item_api_tests`: `alice` owns the workspace and approves; the bots
//! are created here with real token hashes and called with their bearer tokens.
#![allow(
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::doc_markdown
)]

use super::item_api_tests::{Answer, Api, exec};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use sea_orm::{DbBackend, FromQueryResult, Statement};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tower::ServiceExt as _;
use uuid::Uuid;

struct Bot {
    id: Uuid,
    token: &'static str,
}

#[derive(FromQueryResult)]
struct Text {
    v: Option<String>,
}

#[derive(FromQueryResult)]
struct Number {
    n: i64,
}

async fn text(api: &Api, sql: &str, values: Vec<sea_orm::Value>) -> Option<String> {
    Text::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .one(&api.db)
        .await
        .expect("query runs")
        .and_then(|row| row.v)
}

async fn count(api: &Api, sql: &str, values: Vec<sea_orm::Value>) -> i64 {
    Number::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
        .one(&api.db)
        .await
        .expect("query runs")
        .map_or(0, |row| row.n)
}

async fn issues(api: &Api) -> i64 {
    count(
        api,
        "SELECT count(*) AS n FROM work_items WHERE project_id = $1",
        vec![api.project.into()],
    )
    .await
}

async fn drafts(api: &Api, status: &str) -> i64 {
    count(
        api,
        "SELECT count(*) AS n FROM artefact_drafts WHERE kind = 'bot_write' AND status = $1",
        vec![status.to_owned().into()],
    )
    .await
}

/// A bot of the workspace with the given permissions, as `seed_bot_user` makes one plus a token.
async fn bot(api: &Api, n: u8, permissions: &str) -> Bot {
    let id = Uuid::new_v4();
    let token = sv_credential::test_support::shaped(n);
    exec(
        &api.db,
        "INSERT INTO users (id, email, password_hash, name, role, is_active, entity_type) \
         VALUES ($1, $2, '!', 'approval bot', 'user', true, 'bot')",
        vec![id.into(), format!("{id}@bot.test").into()],
    )
    .await;
    exec(
        &api.db,
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
        vec![api.ws.into(), id.into()],
    )
    .await;
    exec(
        &api.db,
        "INSERT INTO workspace_bots (id, workspace_id, name, token_hash, token_prefix, permissions, created_by) \
         VALUES ($1, $2, 'approval bot', $3, 'svb_0000', CAST($4 AS jsonb), $5)",
        vec![
            id.into(),
            api.ws.into(),
            hex::encode(Sha256::digest(token.as_bytes())).into(),
            permissions.to_owned().into(),
            api.alice.into(),
        ],
    )
    .await;
    Bot { id, token }
}

async fn send(api: &Api, bearer: &str, method: Method, uri: &str, body: Option<Vec<u8>>, ctype: &str) -> Answer {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, ctype);
    }
    let response = api
        .router
        .clone()
        .oneshot(
            request
                .body(body.map_or_else(Body::empty, Body::from))
                .expect("the request is well formed"),
        )
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .expect("the body is readable");
    Answer {
        status,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

async fn as_bot(api: &Api, bot: &Bot, method: Method, uri: &str, body: Option<Value>) -> Answer {
    send(
        api,
        bot.token,
        method,
        uri,
        body.map(|value| value.to_string().into_bytes()),
        "application/json",
    )
    .await
}

fn issues_uri(api: &Api) -> String {
    format!("/api/v1/projects/{}/issues", api.project)
}

fn labels_uri(api: &Api) -> String {
    format!("/api/v1/workspaces/{}/labels", api.ws)
}

fn settings_uri(api: &Api, bot: &Bot) -> String {
    format!("/api/v1/workspaces/{}/bots/{}/write-approval", api.ws, bot.id)
}

async fn require(api: &Api, bot: &Bot, default: bool, projects: Value) -> Answer {
    api.put(
        &settings_uri(api, bot),
        api.alice,
        json!({"default": default, "projects": projects}),
    )
    .await
}

fn draft_id(held: &Answer) -> Uuid {
    Uuid::parse_str(held.data()["approval"]["draft_id"].as_str().expect("a draft id")).expect("uuid")
}

async fn digest_of(api: &Api, id: Uuid) -> String {
    let read = api.get(&format!("/api/v1/drafts/{id}"), api.alice).await;
    assert_eq!(read.code(), Some(0), "{}", read.body);
    read.data()["review_digest"].as_str().expect("a digest").to_owned()
}

async fn approve(api: &Api, id: Uuid, digest: &str) -> Answer {
    api.post(
        &format!("/api/v1/drafts/{id}/approve"),
        api.alice,
        json!({"review_digest": digest}),
    )
    .await
}

#[tokio::test]
async fn a_gated_bot_write_is_held_deduplicated_and_the_exempt_routes_still_run() {
    let Some(api) = Api::new("wa_hold").await else {
        return;
    };
    let gated = bot(&api, 20, r#"["read","write","admin"]"#).await;
    let plain = bot(&api, 21, r#"["read","write","admin"]"#).await;

    // No row, no gate: today's behaviour.
    let ran = as_bot(
        &api,
        &plain,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "free"})),
    )
    .await;
    assert_eq!(ran.code(), Some(0), "{}", ran.body);
    assert_eq!(issues(&api).await, 1);
    assert_eq!(
        count(&api, "SELECT count(*) AS n FROM bot_write_approval", vec![]).await,
        0
    );

    // Settings are for people: the bot cannot read or change them.
    let by_bot = as_bot(&api, &gated, Method::GET, &settings_uri(&api, &gated), None).await;
    assert_ne!(by_bot.code(), Some(0), "{}", by_bot.body);
    let by_bot = as_bot(
        &api,
        &gated,
        Method::PUT,
        &settings_uri(&api, &gated),
        Some(json!({"default": false, "projects": []})),
    )
    .await;
    assert_ne!(by_bot.code(), Some(0), "{}", by_bot.body);
    let by_member = api
        .put(
            &settings_uri(&api, &gated),
            api.bob,
            json!({"default": true, "projects": []}),
        )
        .await;
    assert_ne!(by_member.code(), Some(0), "{}", by_member.body);

    let saved = require(&api, &gated, true, json!([])).await;
    assert_eq!(saved.code(), Some(0), "{}", saved.body);
    assert_eq!(saved.data(), &json!({"default": true, "projects": []}));
    let read = api.get(&settings_uri(&api, &gated), api.alice).await;
    assert_eq!(read.data(), &json!({"default": true, "projects": []}));
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM business_events WHERE event_type = 'bot.write_approval_changed'",
            vec![]
        )
        .await,
        1
    );

    // A write is held: 202, a draft, the handler did not run.
    let write = json!({"title": "needs approval"});
    let held = as_bot(&api, &gated, Method::POST, &issues_uri(&api), Some(write.clone())).await;
    assert_eq!(held.status, StatusCode::ACCEPTED, "{}", held.body);
    assert_eq!(held.body["message"], json!("approval_required"));
    assert_eq!(held.data()["approval"]["status"], json!("pending"));
    assert!(held.data()["approval"]["expires_at"].is_string());
    let id = draft_id(&held);
    assert_eq!(
        held.data()["approval"]["review_path"],
        json!(format!(
            "/workspace/{}/projects/{}/settings/drafts?draft={id}",
            api.ws, api.project
        ))
    );
    assert_eq!(issues(&api).await, 1);
    assert_eq!(drafts(&api, "pending").await, 1);
    // The stored request is the request, and nothing of the credential.
    let stored = text(
        &api,
        "SELECT spec::text AS v FROM artefact_drafts WHERE id = $1",
        vec![id.into()],
    )
    .await
    .expect("a spec");
    assert!(stored.contains("needs approval") && !stored.to_lowercase().contains("authorization"));
    assert!(!stored.contains(gated.token));
    // The reviewers are told.
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM notifications WHERE user_id = $1 AND kind = 'approval_requested'",
            vec![api.alice.into()]
        )
        .await,
        1
    );
    // The hold is in the operation log with its draft.
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM bot_operation_logs WHERE bot_id = $1 AND business_code = 202 \
             AND outcome = 'ok' AND approval_draft_id = $2",
            vec![gated.id.into(), id.into()]
        )
        .await,
        1
    );

    // The same request again is the same draft.
    let again = as_bot(&api, &gated, Method::POST, &issues_uri(&api), Some(write.clone())).await;
    assert_eq!(again.status, StatusCode::ACCEPTED);
    assert_eq!(draft_id(&again), id);
    assert_eq!(drafts(&api, "pending").await, 1);
    // A different body is another draft.
    let other = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "second"})),
    )
    .await;
    assert_ne!(draft_id(&other), id);

    // Reads run; so do the exempt routes (a draft request, a task ack that fails on its own terms).
    let read = as_bot(&api, &gated, Method::GET, &issues_uri(&api), None).await;
    assert_eq!(read.code(), Some(0), "{}", read.body);
    let ack = as_bot(
        &api,
        &gated,
        Method::POST,
        &format!("/api/v1/ai/tasks/{}/ack", Uuid::new_v4()),
        Some(json!({})),
    )
    .await;
    assert_ne!(ack.status, StatusCode::ACCEPTED, "{}", ack.body);
    assert_ne!(ack.body["message"], json!("approval_required"));
    let draft_request = as_bot(
        &api,
        &gated,
        Method::POST,
        "/api/v1/drafts",
        Some(json!({"kind": "layout", "project_id": api.project, "target": {}, "spec": {}})),
    )
    .await;
    assert_ne!(
        draft_request.body["message"],
        json!("approval_required"),
        "{}",
        draft_request.body
    );
    assert_eq!(drafts(&api, "pending").await, 2);

    // A project override of false lets the project run; the bot-wide default still holds a
    // workspace-level write.
    let saved = require(
        &api,
        &gated,
        true,
        json!([{"project_id": api.project, "required": false}]),
    )
    .await;
    assert_eq!(saved.code(), Some(0), "{}", saved.body);
    let ran = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "override"})),
    )
    .await;
    assert_eq!(ran.code(), Some(0), "{}", ran.body);
    assert_eq!(issues(&api).await, 2);
    let label = as_bot(
        &api,
        &gated,
        Method::POST,
        &labels_uri(&api),
        Some(json!({"name": "held"})),
    )
    .await;
    assert_eq!(label.status, StatusCode::ACCEPTED, "{}", label.body);
    assert_eq!(
        text(
            &api,
            "SELECT target->>'operation' AS v FROM artefact_drafts WHERE id = $1",
            vec![draft_id(&label).into()]
        )
        .await
        .as_deref(),
        Some("work_items.labels.create")
    );
    assert_eq!(
        count(&api, "SELECT count(*) AS n FROM labels WHERE name = 'held'", vec![]).await,
        0
    );
    // Removing the overrides and the default ungates the bot again.
    let saved = require(
        &api,
        &gated,
        false,
        json!([{"project_id": api.project, "required": null}]),
    )
    .await;
    assert_eq!(saved.data(), &json!({"default": false, "projects": []}));
    let ran = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "free again"})),
    )
    .await;
    assert_eq!(ran.code(), Some(0), "{}", ran.body);
    assert_eq!(
        count(&api, "SELECT count(*) AS n FROM bot_write_approval", vec![]).await,
        0
    );
    api.finish().await;
}

#[tokio::test]
async fn writes_that_cannot_be_held_are_refused_and_nothing_is_stored() {
    let Some(api) = Api::new("wa_refuse").await else {
        return;
    };
    let gated = bot(&api, 22, r#"["read","write","admin"]"#).await;
    let saved = require(&api, &gated, true, json!([])).await;
    assert_eq!(saved.code(), Some(0), "{}", saved.body);

    // A multipart body.
    let form = Uuid::new_v4();
    exec(
        &api.db,
        "INSERT INTO project_forms (id, workspace_id, project_id, key, name, schema) \
         VALUES ($1, $2, $3, 'vault', 'Vault', CAST($4 AS jsonb))",
        vec![
            form.into(),
            api.ws.into(),
            api.project.into(),
            json!({"fields": [{"field_id": "fld_00000001", "key": "token", "label": "Token", "type": "secret"}]})
                .to_string()
                .into(),
        ],
    )
    .await;
    let multipart = send(
        &api,
        gated.token,
        Method::POST,
        &format!("/api/v1/forms/{form}/attachments"),
        Some(b"--x\r\n\r\n--x--".to_vec()),
        "multipart/form-data; boundary=x",
    )
    .await;
    assert_eq!(multipart.code(), Some(403), "{}", multipart.body);
    assert_eq!(multipart.body["message"], json!("approval_required_unsupported"));

    // A value for a secret field of a form of the project.
    let secret = as_bot(
        &api,
        &gated,
        Method::POST,
        &format!("/api/v1/forms/{form}/records"),
        Some(json!({"values": {"token": "hunter2"}})),
    )
    .await;
    assert_eq!(secret.code(), Some(403), "{}", secret.body);
    assert_eq!(secret.body["message"], json!("approval_secret_unsupported"));

    // A body over 256 KiB.
    let big = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "x".repeat(300 * 1024)})),
    )
    .await;
    assert_eq!(big.code(), Some(403), "{}", big.body);
    assert_eq!(big.body["message"], json!("approval_body_too_large"));

    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM artefact_drafts WHERE kind = 'bot_write'",
            vec![]
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM form_records WHERE form_id = $1",
            vec![form.into()]
        )
        .await,
        0
    );
    api.finish().await;
}

#[tokio::test]
async fn approval_replays_the_request_once_as_the_bot() {
    let Some(api) = Api::new("wa_approve").await else {
        return;
    };
    let gated = bot(&api, 23, r#"["read","write","admin"]"#).await;
    require(&api, &gated, true, json!([])).await;

    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "replayed"})),
    )
    .await;
    let id = draft_id(&held);
    let digest = digest_of(&api, id).await;

    // The bot reads its own hold, and cannot approve it; neither can a member.
    let read = as_bot(&api, &gated, Method::GET, &format!("/api/v1/drafts/{id}"), None).await;
    assert_eq!(read.code(), Some(0), "{}", read.body);
    let by_bot = as_bot(
        &api,
        &gated,
        Method::POST,
        &format!("/api/v1/drafts/{id}/approve"),
        Some(json!({"review_digest": digest})),
    )
    .await;
    assert_ne!(by_bot.code(), Some(0), "{}", by_bot.body);
    let by_member = api
        .post(
            &format!("/api/v1/drafts/{id}/approve"),
            api.bob,
            json!({"review_digest": digest}),
        )
        .await;
    assert_ne!(by_member.code(), Some(0), "{}", by_member.body);
    assert_eq!(issues(&api).await, 0);

    // A wrong digest is refused and nothing runs.
    let stale = approve(&api, id, "sha256:00").await;
    assert_eq!(stale.code(), Some(409), "{}", stale.body);
    assert_eq!(issues(&api).await, 0);

    // The shown digest approves: the issue exists once, the result is kept, the log says so.
    let approved = approve(&api, id, &digest).await;
    assert_eq!(approved.code(), Some(0), "{}", approved.body);
    assert_eq!(approved.data()["status"], json!("approved"));
    assert_eq!(approved.data()["result"]["status"], json!(200));
    assert_eq!(approved.data()["result"]["body"]["code"], json!(0));
    assert_eq!(issues(&api).await, 1);
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM bot_operation_logs WHERE bot_id = $1 AND surface = 'approved_replay' \
             AND approval_draft_id = $2 AND outcome = 'ok'",
            vec![gated.id.into(), id.into()]
        )
        .await,
        1
    );
    // The issue was written by the bot.
    assert_eq!(
        text(
            &api,
            "SELECT created_by::text AS v FROM work_items WHERE project_id = $1",
            vec![api.project.into()]
        )
        .await,
        Some(gated.id.to_string())
    );
    // A second approval changes nothing.
    let twice = approve(&api, id, &digest).await;
    assert_eq!(twice.code(), Some(409), "{}", twice.body);
    assert_eq!(issues(&api).await, 1);

    // Two concurrent approvals: one replay.
    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "raced"})),
    )
    .await;
    let id = draft_id(&held);
    let digest = digest_of(&api, id).await;
    let (first, second) = tokio::join!(approve(&api, id, &digest), approve(&api, id, &digest));
    let wins = [first.code(), second.code()]
        .iter()
        .filter(|code| **code == Some(0))
        .count();
    assert_eq!(wins, 1, "{} / {}", first.body, second.body);
    assert_eq!(issues(&api).await, 2);

    // Approval after expiry: refused, never run.
    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "late"})),
    )
    .await;
    let id = draft_id(&held);
    let digest = digest_of(&api, id).await;
    exec(
        &api.db,
        "UPDATE artefact_drafts SET expires_at = now() - interval '1 minute' WHERE id = $1",
        vec![id.into()],
    )
    .await;
    let late = approve(&api, id, &digest).await;
    assert_eq!(late.code(), Some(409), "{}", late.body);
    assert_eq!(issues(&api).await, 2);
    assert_eq!(drafts(&api, "expired").await, 1);

    // Access removed before approval: the replay is refused and the draft fails.
    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "revoked"})),
    )
    .await;
    let id = draft_id(&held);
    let digest = digest_of(&api, id).await;
    exec(
        &api.db,
        "UPDATE workspace_bots SET permissions = CAST('[\"read\"]' AS jsonb) WHERE id = $1",
        vec![gated.id.into()],
    )
    .await;
    let failed = approve(&api, id, &digest).await;
    assert_eq!(failed.code(), Some(0), "{}", failed.body);
    assert_eq!(failed.data()["status"], json!("failed"));
    assert_eq!(failed.data()["result"]["status"], json!(403));
    assert_eq!(issues(&api).await, 2);

    // A deactivated bot.
    exec(
        &api.db,
        "UPDATE workspace_bots SET permissions = CAST('[\"read\",\"write\"]' AS jsonb) WHERE id = $1",
        vec![gated.id.into()],
    )
    .await;
    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "disabled"})),
    )
    .await;
    let id = draft_id(&held);
    let digest = digest_of(&api, id).await;
    exec(
        &api.db,
        "UPDATE workspace_bots SET is_active = false WHERE id = $1",
        vec![gated.id.into()],
    )
    .await;
    // Switching the bot off ends its pending holds: there is nothing left to approve.
    let ended = approve(&api, id, &digest).await;
    assert_eq!(ended.code(), Some(409), "{}", ended.body);
    assert_eq!(ended.body["details"]["status"], json!("cancelled"));
    assert_eq!(issues(&api).await, 2);
    api.finish().await;
}

#[tokio::test]
async fn withdrawal_belongs_to_the_author_and_races_a_review_to_one_winner() {
    let Some(api) = Api::new("wa_withdraw").await else {
        return;
    };
    let gated = bot(&api, 24, r#"["read","write","admin"]"#).await;
    let stranger = bot(&api, 25, r#"["read","write","admin"]"#).await;
    require(&api, &gated, true, json!([])).await;

    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "taken back"})),
    )
    .await;
    let id = draft_id(&held);
    let uri = format!("/api/v1/drafts/{id}/withdraw");

    // Another bot learns nothing.
    let foreign = as_bot(&api, &stranger, Method::POST, &uri, Some(json!({}))).await;
    assert_eq!(foreign.code(), Some(404), "{}", foreign.body);
    assert_eq!(drafts(&api, "pending").await, 1);

    // The author withdraws, again without effect, and the hold is never run.
    let done = as_bot(&api, &gated, Method::POST, &uri, None).await;
    assert_eq!(done.code(), Some(0), "{}", done.body);
    assert_eq!(done.data(), &json!({"status": "cancelled"}));
    let repeat = as_bot(&api, &gated, Method::POST, &uri, None).await;
    assert_eq!(repeat.data(), &json!({"status": "cancelled"}));
    assert_eq!(drafts(&api, "cancelled").await, 1);
    let digest = digest_of(&api, id).await;
    let approved = approve(&api, id, &digest).await;
    assert_eq!(approved.code(), Some(409), "{}", approved.body);
    assert_eq!(issues(&api).await, 0);

    // After an approval the withdrawal is too late and says why.
    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "too late"})),
    )
    .await;
    let id = draft_id(&held);
    let digest = digest_of(&api, id).await;
    assert_eq!(approve(&api, id, &digest).await.code(), Some(0));
    let late = as_bot(
        &api,
        &gated,
        Method::POST,
        &format!("/api/v1/drafts/{id}/withdraw"),
        None,
    )
    .await;
    assert_eq!(late.code(), Some(409), "{}", late.body);
    assert_eq!(late.body["details"]["status"], json!("approved"));

    // Withdrawal and approval together: exactly one wins and the outcome agrees with it.
    let held = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "raced"})),
    )
    .await;
    let id = draft_id(&held);
    let digest = digest_of(&api, id).await;
    let before = issues(&api).await;
    let withdraw_uri = format!("/api/v1/drafts/{id}/withdraw");
    let (withdrawn, reviewed) = tokio::join!(
        as_bot(&api, &gated, Method::POST, &withdraw_uri, None),
        approve(&api, id, &digest)
    );
    let status = text(
        &api,
        "SELECT status AS v FROM artefact_drafts WHERE id = $1",
        vec![id.into()],
    )
    .await
    .expect("a status");
    match status.as_str() {
        "cancelled" => {
            assert_eq!(withdrawn.code(), Some(0), "{}", withdrawn.body);
            assert_eq!(reviewed.code(), Some(409), "{}", reviewed.body);
            assert_eq!(issues(&api).await, before);
        }
        "approved" => {
            assert_eq!(withdrawn.code(), Some(409), "{}", withdrawn.body);
            assert_eq!(reviewed.code(), Some(0), "{}", reviewed.body);
            assert_eq!(issues(&api).await, before + 1);
        }
        other => panic!("unexpected status {other}"),
    }
    api.finish().await;
}

/// How many held writes the caller sees in the workspace list.
async fn listed(api: &Api, who: Option<&Bot>) -> usize {
    let uri = format!("/api/v1/drafts?workspace_id={}&kind=bot_write", api.ws);
    let answer = match who {
        Some(bot) => as_bot(api, bot, Method::GET, &uri, None).await,
        None => api.get(&uri, api.alice).await,
    };
    answer.data()["items"].as_array().map_or(0, Vec::len)
}

#[tokio::test]
async fn a_rule_for_one_project_is_not_bypassed_through_routes_that_name_none() {
    let Some(api) = Api::new("wa_failclosed").await else {
        return;
    };
    let gated = bot(&api, 30, r#"["read","write","admin"]"#).await;
    // Approval only in the project: no bot-wide default.
    let saved = require(
        &api,
        &gated,
        false,
        json!([{"project_id": api.project, "required": true}]),
    )
    .await;
    assert_eq!(saved.code(), Some(0), "{}", saved.body);

    // A global route (no project) is held, the handler does not run.
    let layout = as_bot(
        &api,
        &gated,
        Method::PATCH,
        &format!("/api/v1/layouts/{}", Uuid::new_v4()),
        Some(json!({})),
    )
    .await;
    assert_eq!(layout.status, StatusCode::ACCEPTED, "{}", layout.body);
    // An admin route: the project survives.
    let delete = as_bot(
        &api,
        &gated,
        Method::DELETE,
        &format!("/api/v1/projects/{}", api.project),
        None,
    )
    .await;
    assert_eq!(delete.status, StatusCode::ACCEPTED, "{}", delete.body);
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM projects WHERE id = $1",
            vec![api.project.into()]
        )
        .await,
        1
    );
    // Minting a bot is never held: it would put a token into the stored result.
    let mint = as_bot(
        &api,
        &gated,
        Method::POST,
        &format!("/api/v1/workspaces/{}/bots", api.ws),
        Some(json!({"name": "ungated", "transport_surface": "rest"})),
    )
    .await;
    assert_eq!(mint.code(), Some(403), "{}", mint.body);
    assert_eq!(mint.body["message"], json!("approval_required_unsupported"));
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM workspace_bots WHERE name = 'ungated'",
            vec![]
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM artefact_drafts WHERE result IS NOT NULL",
            vec![]
        )
        .await,
        0
    );
    api.finish().await;
}

#[tokio::test]
async fn a_hold_with_a_credential_named_value_is_refused_and_the_list_is_private() {
    let Some(api) = Api::new("wa_sensitive_list").await else {
        return;
    };
    let gated = bot(&api, 31, r#"["read","write","admin"]"#).await;
    let stranger = bot(&api, 32, r#"["read","write","admin"]"#).await;
    require(&api, &gated, true, json!([])).await;

    let body = as_bot(
        &api,
        &gated,
        Method::POST,
        &issues_uri(&api),
        Some(json!({"title": "x", "meta": {"api_token": "abc"}})),
    )
    .await;
    assert_eq!(body.code(), Some(403), "{}", body.body);
    assert_eq!(body.body["message"], json!("approval_secret_unsupported"));
    let query = as_bot(
        &api,
        &gated,
        Method::POST,
        &format!("{}?password=abc", issues_uri(&api)),
        Some(json!({"title": "x"})),
    )
    .await;
    assert_eq!(
        query.body["message"],
        json!("approval_secret_unsupported"),
        "{}",
        query.body
    );
    // A percent-encoded key is decoded before it is matched; one that cannot be decoded is refused.
    for encoded in ["%74oken=abc", "api%5Fkey=abc", "%ff=abc", "%zz=abc"] {
        let hidden = as_bot(
            &api,
            &gated,
            Method::POST,
            &format!("{}?{encoded}", issues_uri(&api)),
            Some(json!({"title": "x"})),
        )
        .await;
        assert_eq!(
            hidden.body["message"],
            json!("approval_secret_unsupported"),
            "{encoded}: {}",
            hidden.body
        );
    }
    assert_eq!(drafts(&api, "pending").await, 0);

    // Two holds of one bot: one notification while they wait.
    for title in ["one", "two"] {
        let held = as_bot(
            &api,
            &gated,
            Method::POST,
            &issues_uri(&api),
            Some(json!({"title": title})),
        )
        .await;
        assert_eq!(held.status, StatusCode::ACCEPTED, "{}", held.body);
    }
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM notifications WHERE user_id = $1 AND kind = 'approval_requested'",
            vec![api.alice.into()]
        )
        .await,
        1
    );

    // The list shows a hold to its author and to a person who reviews, to nobody else.
    assert_eq!(listed(&api, Some(&gated)).await, 2);
    assert_eq!(listed(&api, None).await, 2);
    assert_eq!(listed(&api, Some(&stranger)).await, 0);
    let by_member = api
        .get(
            &format!("/api/v1/drafts?workspace_id={}&kind=bot_write", api.ws),
            api.bob,
        )
        .await;
    assert_eq!(
        by_member.data()["items"].as_array().map_or(0, Vec::len),
        0,
        "{}",
        by_member.body
    );

    // A project-scoped bot reads its own workspace-level hold (and sees when it expires); another
    // bot does not.
    exec(
        &api.db,
        "UPDATE workspace_bots SET project_scope = 'projects', default_project_level = 'read' WHERE id = $1",
        vec![gated.id.into()],
    )
    .await;
    let workspace_level = as_bot(
        &api,
        &gated,
        Method::PATCH,
        &format!("/api/v1/layouts/{}", Uuid::new_v4()),
        Some(json!({})),
    )
    .await;
    assert_eq!(workspace_level.status, StatusCode::ACCEPTED, "{}", workspace_level.body);
    let own = as_bot(
        &api,
        &gated,
        Method::GET,
        &format!("/api/v1/drafts/{}", draft_id(&workspace_level)),
        None,
    )
    .await;
    assert_eq!(own.code(), Some(0), "{}", own.body);
    assert!(own.data()["expires_at"].is_string(), "{}", own.body);
    assert_eq!(own.data()["project_id"], Value::Null);
    let foreign = as_bot(
        &api,
        &stranger,
        Method::GET,
        &format!("/api/v1/drafts/{}", draft_id(&workspace_level)),
        None,
    )
    .await;
    assert_ne!(foreign.code(), Some(0), "{}", foreign.body);
    api.finish().await;
}

#[tokio::test]
async fn pending_holds_end_when_the_bot_token_changes_or_the_bot_is_switched_off_or_removed() {
    let Some(api) = Api::new("wa_cancel_on_change").await else {
        return;
    };
    let rotated = bot(&api, 33, r#"["read","write"]"#).await;
    let disabled = bot(&api, 34, r#"["read","write"]"#).await;
    let removed = bot(&api, 35, r#"["read","write"]"#).await;
    let mut ids = Vec::new();
    for gated in [&rotated, &disabled, &removed] {
        require(&api, gated, true, json!([])).await;
        let held = as_bot(
            &api,
            gated,
            Method::POST,
            &issues_uri(&api),
            Some(json!({"title": "held"})),
        )
        .await;
        ids.push(draft_id(&held));
    }
    assert_eq!(drafts(&api, "pending").await, 3);
    exec(
        &api.db,
        "UPDATE workspace_bots SET token_hash = repeat('b', 64) WHERE id = $1",
        vec![rotated.id.into()],
    )
    .await;
    exec(
        &api.db,
        "UPDATE workspace_bots SET is_active = false WHERE id = $1",
        vec![disabled.id.into()],
    )
    .await;
    exec(
        &api.db,
        "DELETE FROM workspace_bots WHERE id = $1",
        vec![removed.id.into()],
    )
    .await;
    assert_eq!(drafts(&api, "pending").await, 0);
    assert_eq!(drafts(&api, "cancelled").await, 3);
    assert_eq!(
        count(
            &api,
            "SELECT count(*) AS n FROM artefact_drafts WHERE status = 'cancelled' AND review_comment LIKE 'cancelled:%'",
            vec![]
        )
        .await,
        3
    );
    // Approving a cancelled hold runs nothing.
    let digest = digest_of(&api, ids[0]).await;
    assert_eq!(approve(&api, ids[0], &digest).await.code(), Some(409));
    assert_eq!(issues(&api).await, 0);
    api.finish().await;
}
