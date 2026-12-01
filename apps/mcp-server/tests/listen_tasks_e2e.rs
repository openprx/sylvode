#![allow(clippy::indexing_slicing)]
//! Push on the shipped binary: `notifications/tasks` for followed tasks and
//! `notifications/resources/list_changed`, against a stand-in API whose change-hint stream the test
//! drives.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use support::stand::{DRAFT, FORM, Mcp, Options, PROJECT, Stand, next_event, pending_draft, spawn};

type TestResult = Result<(), Box<dyn Error>>;

const TOKEN: &str = sv_credential::test_support::shaped(71);
const OTHER_TOKEN: &str = sv_credential::test_support::shaped(72);
const SUB: &str = "io.modelcontextprotocol/subscriptionId";
const SHORT: Duration = Duration::from_millis(700);
const LONG: Duration = Duration::from_secs(8);

async fn setup() -> Result<(Arc<Stand>, Mcp), Box<dyn Error>> {
    let stand = Stand::new();
    let api = spawn(Arc::clone(&stand)).await?;
    let mcp = Mcp::start(&api, &Options::default()).await?;
    Ok((stand, mcp))
}

fn tasks_caps() -> Value {
    json!({"extensions": {"io.modelcontextprotocol/tasks": {}}})
}

async fn create_task(mcp: &Mcp) -> Result<String, Box<dyn Error>> {
    let args = json!({
        "project_id": PROJECT, "slot_id": "form.record.detail", "scope_kind": "form",
        "scope_id": FORM, "spec": {"schema": "sv.layout.v1"}
    });
    let answer = mcp
        .call(TOKEN, &tasks_caps(), "layouts.create_draft", &args, json!({}))
        .await?;
    Ok(answer["result"]["taskId"].as_str().ok_or("no taskId")?.to_string())
}

#[tokio::test]
async fn followed_tasks_are_acknowledged_pushed_at_once_and_on_change_then_dropped() -> TestResult {
    let (stand, mcp) = setup().await?;
    let task_id = create_task(&mcp).await?;
    let mut response = mcp.listen(TOKEN, json!({"taskIds": [task_id]}), &tasks_caps()).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut buffer = String::new();
    let ack = next_event(&mut response, &mut buffer, LONG).await?.ok_or("no ack")?;
    assert_eq!(ack["method"], "notifications/subscriptions/acknowledged", "{ack}");
    assert_eq!(ack["params"]["notifications"]["taskIds"], json!([task_id]));
    assert_eq!(ack["params"]["_meta"][SUB], 7);

    // The current state right after the acknowledgment.
    let first = next_event(&mut response, &mut buffer, LONG)
        .await?
        .ok_or("no first push")?;
    assert_eq!(first["method"], "notifications/tasks", "{first}");
    assert_eq!(first["params"]["status"], "working");
    assert_eq!(first["params"]["taskId"], task_id.as_str());
    assert_eq!(first["params"]["_meta"][SUB], 7);

    // The draft is approved: one hint, one push, `completed` with its result.
    let mut done = pending_draft();
    done["status"] = json!("approved");
    done["review"] = json!({"at": "2026-12-01T10:35:00Z", "comment": null});
    stand.set_draft(done);
    stand.push_hint("draft", &json!({"id": DRAFT}));
    let pushed = next_event(&mut response, &mut buffer, LONG)
        .await?
        .ok_or("no completion push")?;
    assert_eq!(pushed["method"], "notifications/tasks", "{pushed}");
    assert_eq!(pushed["params"]["status"], "completed");
    assert!(pushed["params"]["result"].is_object());

    // A finished task leaves the stream: later hints push nothing.
    stand.push_hint("draft", &json!({"id": DRAFT}));
    assert!(next_event(&mut response, &mut buffer, SHORT).await?.is_none());

    let log = mcp.log();
    let digest = mcp_server::sealed::digest12(&task_id);
    assert!(
        log.contains("method=\"notifications/tasks\"") || log.contains("method=notifications/tasks"),
        "{log}"
    );
    assert!(log.contains(&format!("task=\"{digest}\"")), "{log}");
    assert!(
        log.contains("task_ids_requested=1") && log.contains("task_ids_acknowledged=1"),
        "{log}"
    );
    assert!(!log.contains(&task_id), "the raw handle must never be logged");
    Ok(())
}

#[tokio::test]
async fn an_unchanged_draft_pushes_nothing_and_a_cancel_is_pushed() -> TestResult {
    let (stand, mcp) = setup().await?;
    let task_id = create_task(&mcp).await?;
    let mut response = mcp.listen(TOKEN, json!({"taskIds": [task_id]}), &tasks_caps()).await?;
    let mut buffer = String::new();
    next_event(&mut response, &mut buffer, LONG).await?.ok_or("no ack")?;
    next_event(&mut response, &mut buffer, LONG)
        .await?
        .ok_or("no first push")?;
    stand.push_hint("draft", &json!({"id": DRAFT}));
    assert!(
        next_event(&mut response, &mut buffer, SHORT).await?.is_none(),
        "same state, no push"
    );

    let cancel = mcp
        .modern(TOKEN, "tasks/cancel", json!({"taskId": task_id}), &tasks_caps())
        .await?;
    assert_eq!(cancel.1["result"]["resultType"], "complete");
    stand.push_hint("draft", &json!({"id": DRAFT}));
    let pushed = next_event(&mut response, &mut buffer, LONG)
        .await?
        .ok_or("no cancel push")?;
    assert_eq!(pushed["params"]["status"], "cancelled", "{pushed}");
    Ok(())
}

#[tokio::test]
async fn a_foreign_handle_is_omitted_and_the_extension_is_required() -> TestResult {
    let (_stand, mcp) = setup().await?;
    let task_id = create_task(&mcp).await?;
    // Another bot's credential cannot follow this handle: omitted, silently.
    let mut response = mcp
        .listen(
            OTHER_TOKEN,
            json!({"taskIds": [task_id, "svt1.k1.AAAA"]}),
            &tasks_caps(),
        )
        .await?;
    let mut buffer = String::new();
    let ack = next_event(&mut response, &mut buffer, LONG).await?.ok_or("no ack")?;
    assert_eq!(ack["params"]["notifications"]["taskIds"], json!([]), "{ack}");

    // Without the extension declared on the listen request the whole request is refused up front.
    let refused = mcp.listen(TOKEN, json!({"taskIds": [task_id]}), &json!({})).await?;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let body: Value = refused.json().await?;
    assert_eq!(body["error"]["code"], -32021, "{body}");

    // A request that does not ask for task ids has no `taskIds` in its acknowledgment.
    let mut plain = mcp.listen(TOKEN, json!({"toolsListChanged": true}), &json!({})).await?;
    let mut plain_buffer = String::new();
    let plain_ack = next_event(&mut plain, &mut plain_buffer, LONG).await?.ok_or("no ack")?;
    assert!(
        plain_ack["params"]["notifications"].get("taskIds").is_none(),
        "{plain_ack}"
    );
    Ok(())
}

#[tokio::test]
async fn the_resource_list_changes_only_when_the_active_task_set_does() -> TestResult {
    let (stand, mcp) = setup().await?;
    let mut response = mcp
        .listen(TOKEN, json!({"resourcesListChanged": true}), &json!({}))
        .await?;
    let mut buffer = String::new();
    let ack = next_event(&mut response, &mut buffer, LONG).await?.ok_or("no ack")?;
    assert_eq!(ack["params"]["notifications"]["resourcesListChanged"], true, "{ack}");
    assert!(ack["params"]["notifications"].get("promptsListChanged").is_none());

    // An inbox hint with the same (empty) set: nothing.
    stand.push_hint("inbox", &json!({}));
    assert!(
        next_event(&mut response, &mut buffer, Duration::from_secs(3))
            .await?
            .is_none()
    );

    // The active set changes: one notification, and the listing now names the task.
    let task = "c1000000-0000-4000-8000-000000000001";
    stand.state.lock().active_tasks =
        json!([{"task_id": task, "status": "processing", "created_at": "2026-12-01T10:00:00Z"}]);
    stand.push_hint("inbox", &json!({}));
    let pushed = next_event(&mut response, &mut buffer, LONG)
        .await?
        .ok_or("no list_changed")?;
    assert_eq!(pushed["method"], "notifications/resources/list_changed", "{pushed}");
    assert_eq!(pushed["params"]["_meta"][SUB], 7);
    let (_, listing) = mcp.modern(TOKEN, "resources/list", json!({}), &json!({})).await?;
    let uris: Vec<&str> = listing["result"]["resources"]
        .as_array()
        .ok_or("no resources")?
        .iter()
        .filter_map(|resource| resource["uri"].as_str())
        .collect();
    assert!(uris.contains(&format!("sylvode://tasks/{task}").as_str()), "{uris:?}");
    assert!(uris.iter().any(|uri| uri.ends_with("/inbox")), "{uris:?}");
    assert_eq!(listing["result"]["cacheScope"], "private");
    assert_eq!(listing["result"]["ttlMs"], 60_000);

    // An access change is "maybe changed": one notification without a refresh.
    stand.push_hint("access_changed", &json!({}));
    let access = next_event(&mut response, &mut buffer, LONG)
        .await?
        .ok_or("no list_changed")?;
    assert_eq!(access["method"], "notifications/resources/list_changed", "{access}");
    Ok(())
}

#[tokio::test]
async fn a_user_token_gets_no_list_change_push() -> TestResult {
    let (_stand, mcp) = setup().await?;
    let mut response = mcp
        .listen(
            "a-user-session-token",
            json!({"resourcesListChanged": true}),
            &json!({}),
        )
        .await?;
    let mut buffer = String::new();
    let ack = next_event(&mut response, &mut buffer, LONG).await?.ok_or("no ack")?;
    assert!(
        ack["params"]["notifications"].get("resourcesListChanged").is_none(),
        "{ack}"
    );
    Ok(())
}

#[tokio::test]
async fn a_draft_resource_can_be_read_and_followed() -> TestResult {
    let (stand, mcp) = setup().await?;
    let uri = format!("sylvode://drafts/{DRAFT}");
    let (_, read) = mcp
        .modern(TOKEN, "resources/read", json!({"uri": uri}), &json!({}))
        .await?;
    assert!(
        read["result"]["contents"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains(DRAFT),
        "{read}"
    );
    let mut response = mcp
        .listen(TOKEN, json!({"resourceSubscriptions": [uri]}), &json!({}))
        .await?;
    let mut buffer = String::new();
    let ack = next_event(&mut response, &mut buffer, LONG).await?.ok_or("no ack")?;
    assert_eq!(
        ack["params"]["notifications"]["resourceSubscriptions"],
        json!([uri]),
        "{ack}"
    );
    stand.push_hint("draft", &json!({"id": DRAFT}));
    let updated = next_event(&mut response, &mut buffer, LONG).await?.ok_or("no update")?;
    assert_eq!(updated["method"], "notifications/resources/updated", "{updated}");
    assert_eq!(updated["params"]["uri"], uri.as_str());
    Ok(())
}
