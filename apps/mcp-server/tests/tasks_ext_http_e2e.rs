#![allow(clippy::indexing_slicing)]
//! The tasks extension on the shipped binary over HTTP, against a stand-in API: draft tools and held
//! writes become tasks, `tasks/get` follows the draft, `tasks/update` is acknowledged, `tasks/cancel`
//! withdraws the draft, and the capability, principal and routing rules of the extension.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use std::error::Error;
use std::sync::Arc;
use support::stand::{DRAFT, FORM, ITEM, Mcp, Options, PROJECT, Stand, full_caps, pending_draft, spawn};

type TestResult = Result<(), Box<dyn Error>>;

const TOKEN: &str = sv_credential::test_support::shaped(71);
const OTHER_TOKEN: &str = sv_credential::test_support::shaped(72);

async fn setup(options: &Options<'_>) -> Result<(Arc<Stand>, Mcp), Box<dyn Error>> {
    let stand = Stand::new();
    let api = spawn(Arc::clone(&stand)).await?;
    let mcp = Mcp::start(&api, options).await?;
    Ok((stand, mcp))
}

fn draft_args() -> Value {
    json!({
        "project_id": PROJECT, "slot_id": "form.record.detail", "scope_kind": "form",
        "scope_id": FORM, "spec": {"schema": "sv.layout.v1"}
    })
}

fn tasks_only() -> Value {
    json!({"extensions": {"io.modelcontextprotocol/tasks": {}}})
}

async fn create_task(mcp: &Mcp, extra: Value) -> Result<String, Box<dyn Error>> {
    let answer = mcp
        .call(TOKEN, &tasks_only(), "layouts.create_draft", &draft_args(), extra)
        .await?;
    let result = &answer["result"];
    assert_eq!(result["resultType"], "task", "{answer}");
    Ok(result["taskId"].as_str().ok_or("no taskId")?.to_string())
}

async fn task_call(
    mcp: &Mcp,
    token: &str,
    method: &str,
    task_id: &str,
    caps: &Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    mcp.modern(token, method, json!({"taskId": task_id}), caps).await
}

fn approved(result: Option<Value>) -> Value {
    let mut draft = pending_draft();
    draft["status"] = json!("approved");
    draft["review"] = json!({"at": "2026-12-01T10:35:00Z", "comment": null});
    draft["result"] = result.unwrap_or(Value::Null);
    draft
}

#[tokio::test]
async fn a_draft_tool_becomes_a_task_that_follows_the_draft_to_its_outcome() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let answer = mcp
        .call(TOKEN, &tasks_only(), "layouts.create_draft", &draft_args(), json!({}))
        .await?;
    let result = &answer["result"];
    assert_eq!(result["resultType"], "task", "{answer}");
    assert_eq!(result["status"], "working");
    assert_eq!(result["pollIntervalMs"], 5_000);
    assert_eq!(result["ttlMs"], 604_800_000_u64);
    assert!(result.get("cacheScope").is_none());
    let task_id = result["taskId"].as_str().ok_or("no taskId")?.to_string();
    assert!(task_id.starts_with("svt1.") && task_id.len() < 512);

    let (status, working) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(working["result"]["resultType"], "complete", "{working}");
    assert_eq!(working["result"]["status"], "working");
    assert_eq!(working["result"]["pollIntervalMs"], 5_000);
    assert!(working["result"].get("result").is_none());

    stand.set_draft(approved(None));
    let (_, done) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(done["result"]["status"], "completed", "{done}");
    assert_ne!(done["result"]["result"]["isError"], json!(true));
    assert_eq!(done["result"]["result"]["structuredContent"]["status"], "approved");

    let mut rejected = pending_draft();
    rejected["status"] = json!("rejected");
    rejected["review"] = json!({"comment": "not this layout", "at": "2026-12-01T10:36:00Z"});
    stand.set_draft(rejected);
    let (_, refused) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(
        refused["result"]["status"], "completed",
        "a business outcome is never `failed`: {refused}"
    );
    assert_eq!(refused["result"]["result"]["isError"], json!(true));
    assert!(
        refused["result"]["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("not this layout")
    );

    // The log names the handle by digest only, with the interval and the status.
    let log = mcp.log();
    let digest = mcp_server::sealed::digest12(&task_id);
    assert!(log.contains(&format!("task_out=\"{digest}\"")), "{log}");
    assert!(log.contains(&format!("task=\"{digest}\"")), "{log}");
    assert!(log.contains("poll_ms=5000"), "{log}");
    assert!(
        log.contains("status=\"working\"") && log.contains("status=\"completed\""),
        "{log}"
    );
    assert!(!log.contains(&task_id), "the raw handle must never be logged");
    Ok(())
}

#[tokio::test]
async fn background_is_accepted_in_params_and_meta_and_logged() -> TestResult {
    let (_stand, mcp) = setup(&Options::default()).await?;
    create_task(&mcp, json!({"background": true})).await?;
    assert!(mcp.log().contains("background=true"), "{}", mcp.log());

    // The same flag in `_meta` is read too.
    let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
        "name": "layouts.create_draft", "arguments": draft_args(),
        "_meta": {support::stand::META: "2026-07-28", support::stand::META_CAPS: tasks_only(),
                  "io.openprx/background": true}}});
    let answer: Value = mcp
        .http
        .post(mcp.url())
        .bearer_auth(TOKEN)
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header("Mcp-Name", "layouts.create_draft")
        .json(&body)
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(answer["result"]["resultType"], "task", "{answer}");
    assert_eq!(mcp.log().matches("background=true").count(), 2, "{}", mcp.log());

    // Without the flag the answer is the same kind of result.
    assert!(create_task(&mcp, json!({})).await?.starts_with("svt1."));
    Ok(())
}

#[tokio::test]
async fn a_handle_works_for_its_owner_only_and_every_failure_looks_alike() -> TestResult {
    let (_stand, mcp) = setup(&Options::default()).await?;
    let task_id = create_task(&mcp, json!({})).await?;
    let (_, foreign) = task_call(&mcp, OTHER_TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(foreign["error"]["code"], -32602, "{foreign}");
    assert_eq!(foreign["error"]["message"], "Task not found");
    assert_eq!(foreign["error"]["data"]["taskId"], task_id.as_str());

    let mut bytes = task_id.clone().into_bytes();
    let last = bytes.len() - 1;
    bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
    for bad in [
        String::from_utf8(bytes)?,
        "nonsense".to_string(),
        "svt1.k1.AAAA".to_string(),
        "x".repeat(600),
    ] {
        let (_, answer) = task_call(&mcp, TOKEN, "tasks/get", &bad, &tasks_only()).await?;
        assert_eq!(answer["error"]["code"], -32602, "{answer}");
        assert_eq!(answer["error"]["message"], "Task not found");
    }
    // A request state is not a task handle.
    let (_, state_like) = task_call(&mcp, TOKEN, "tasks/get", "svs1.k1.AAAA", &tasks_only()).await?;
    assert_eq!(state_like["error"]["code"], -32602);
    // A missing or non-string handle.
    let (_, missing) = mcp
        .modern(TOKEN, "tasks/get", json!({"taskId": 5}), &tasks_only())
        .await?;
    assert_eq!(missing["error"]["code"], -32602, "{missing}");
    Ok(())
}

#[tokio::test]
async fn the_methods_need_the_extension_the_modern_era_and_a_key_ring() -> TestResult {
    let (_stand, mcp) = setup(&Options::default()).await?;
    let task_id = create_task(&mcp, json!({})).await?;

    // Modern without the extension: -32021 over HTTP 400.
    let (status, missing) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(missing["error"]["code"], -32021, "{missing}");
    assert_eq!(
        missing["error"]["data"]["requiredCapabilities"],
        json!({"extensions": {"io.modelcontextprotocol/tasks": {}}})
    );
    // The legacy era has no tasks.
    let legacy = mcp.legacy(TOKEN, "tasks/get", json!({"taskId": task_id})).await?;
    assert_eq!(legacy["error"]["code"], -32601, "{legacy}");

    // `Mcp-Name` must repeat the task id.
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tasks/get", "params": {
        "taskId": task_id, "_meta": {support::stand::META: "2026-07-28", support::stand::META_CAPS: tasks_only()}}});
    let mismatched = mcp
        .http
        .post(mcp.url())
        .bearer_auth(TOKEN)
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tasks/get")
        .header("Mcp-Name", "something-else")
        .json(&body)
        .send()
        .await?;
    assert_eq!(mismatched.status(), StatusCode::BAD_REQUEST);
    assert_eq!(mismatched.json::<Value>().await?["error"]["code"], -32020);

    // Without a key ring the server advertises no extension, returns plain results, and has no methods.
    let (_stand, bare) = setup(&Options {
        key_ring: false,
        ..Options::default()
    })
    .await?;
    let (_, discover) = bare.modern(TOKEN, "server/discover", json!({}), &tasks_only()).await?;
    let extensions = &discover["result"]["capabilities"]["extensions"];
    assert!(extensions.get("io.modelcontextprotocol/tasks").is_none(), "{discover}");
    assert!(extensions.get("io.sylvode/task-protocol").is_some());
    let plain = bare
        .call(TOKEN, &tasks_only(), "layouts.create_draft", &draft_args(), json!({}))
        .await?;
    assert_eq!(plain["result"]["resultType"], "complete", "{plain}");
    let (_, none) = task_call(&bare, TOKEN, "tasks/get", "svt1.k1.AAAA", &tasks_only()).await?;
    assert_eq!(none["error"]["code"], -32601, "{none}");
    Ok(())
}

#[tokio::test]
async fn discover_advertises_the_extension_and_resource_list_changes_with_a_key_ring() -> TestResult {
    let (_stand, mcp) = setup(&Options::default()).await?;
    let (_, discover) = mcp.modern(TOKEN, "server/discover", json!({}), &json!({})).await?;
    let capabilities = &discover["result"]["capabilities"];
    assert_eq!(
        capabilities["resources"],
        json!({"subscribe": true, "listChanged": true}),
        "{discover}"
    );
    assert_eq!(capabilities["extensions"]["io.modelcontextprotocol/tasks"], json!({}));
    assert_eq!(capabilities["extensions"]["io.sylvode/task-protocol"]["version"], 1);
    Ok(())
}

#[tokio::test]
async fn update_is_acknowledged_and_cancel_withdraws_the_draft_once() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let task_id = create_task(&mcp, json!({})).await?;

    let (_, update) = mcp
        .modern(
            TOKEN,
            "tasks/update",
            json!({"taskId": task_id, "inputResponses": {"x": {"action": "accept"}}}),
            &tasks_only(),
        )
        .await?;
    assert_eq!(update["result"]["resultType"], "complete", "{update}");
    assert!(update["result"].get("status").is_none());
    let (_, bad) = mcp
        .modern(
            TOKEN,
            "tasks/update",
            json!({"taskId": task_id, "inputResponses": []}),
            &tasks_only(),
        )
        .await?;
    assert_eq!(bad["error"]["code"], -32602, "{bad}");

    let (_, cancelled) = task_call(&mcp, TOKEN, "tasks/cancel", &task_id, &tasks_only()).await?;
    assert_eq!(cancelled["result"]["resultType"], "complete", "{cancelled}");
    assert_eq!(
        stand.count("POST /api/v1/drafts/"),
        1,
        "the draft is withdrawn at the API"
    );
    let (_, after) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(after["result"]["status"], "cancelled", "{after}");
    assert!(after["result"].get("result").is_none());

    // A second cancel is acknowledged and changes nothing.
    let (_, again) = task_call(&mcp, TOKEN, "tasks/cancel", &task_id, &tasks_only()).await?;
    assert_eq!(again["result"]["resultType"], "complete");
    assert_eq!(stand.count("POST /api/v1/drafts/"), 1);
    let log = mcp.log();
    assert!(log.contains("outcome=\"cancelled\""), "{log}");
    assert!(log.contains("outcome=\"already_cancelled\""), "{log}");
    Ok(())
}

#[tokio::test]
async fn a_cancel_after_the_outcome_is_acknowledged_and_too_late() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let task_id = create_task(&mcp, json!({})).await?;
    stand.set_draft(approved(None));
    let (_, answer) = task_call(&mcp, TOKEN, "tasks/cancel", &task_id, &tasks_only()).await?;
    assert_eq!(answer["result"]["resultType"], "complete", "{answer}");
    assert_eq!(stand.count("POST /api/v1/drafts/"), 0, "nothing to withdraw");
    let (_, after) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(after["result"]["status"], "completed");
    assert!(mcp.log().contains("outcome=\"too_late\""));
    Ok(())
}

#[tokio::test]
async fn a_held_write_is_a_task_for_a_client_that_declared_the_extension() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    stand.state.lock().hold_writes = true;
    let args = json!({"work_item_id": ITEM, "title": "renamed"});
    let answer = mcp
        .call(TOKEN, &tasks_only(), "work_items.update", &args, json!({}))
        .await?;
    let result = &answer["result"];
    assert_eq!(result["resultType"], "task", "{answer}");
    let task_id = result["taskId"].as_str().ok_or("no taskId")?.to_string();
    assert_eq!(stand.count("PUT "), 1);
    assert!(result["ttlMs"].as_u64().unwrap_or(0) > 0);

    let (_, waiting) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(waiting["result"]["status"], "working", "{waiting}");

    // Approved, not yet applied.
    stand.set_draft(approved(None));
    let (_, applying) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(applying["result"]["status"], "working", "{applying}");
    assert_eq!(applying["result"]["statusMessage"], "Approved; applying.");

    // Applied: the replay's response is the task's result.
    stand.set_draft(approved(Some(
        json!({"status": 200, "body": {"id": ITEM, "updated": true}}),
    )));
    let (_, done) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(done["result"]["status"], "completed", "{done}");
    assert!(
        done["result"]["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("updated")
    );
    assert_ne!(done["result"]["result"]["isError"], json!(true));

    // A replay that failed is a completed task with an error result.
    stand.set_draft(approved(Some(json!({"status": 409, "body": "conflict"}))));
    let (_, failed) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(failed["result"]["result"]["isError"], json!(true), "{failed}");
    assert_eq!(stand.count("PUT "), 1, "the write is never repeated");
    Ok(())
}

#[tokio::test]
async fn cancelling_a_held_write_withdraws_it() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    stand.state.lock().hold_writes = true;
    let args = json!({"work_item_id": ITEM, "title": "renamed"});
    let answer = mcp
        .call(TOKEN, &tasks_only(), "work_items.update", &args, json!({}))
        .await?;
    let task_id = answer["result"]["taskId"].as_str().ok_or("no taskId")?.to_string();
    let (_, _) = task_call(&mcp, TOKEN, "tasks/cancel", &task_id, &tasks_only()).await?;
    assert_eq!(stand.count("POST /api/v1/drafts/"), 1);
    let (_, after) = task_call(&mcp, TOKEN, "tasks/get", &task_id, &tasks_only()).await?;
    assert_eq!(after["result"]["status"], "cancelled", "{after}");
    // The draft the stand holds really is cancelled.
    assert_eq!(stand.state.lock().draft["status"], "cancelled");
    let _ = (DRAFT, full_caps());
    Ok(())
}
