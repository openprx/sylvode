#![allow(clippy::indexing_slicing)]
//! The multi round-trip flows on the shipped binary over HTTP, against a stand-in API: confirmation
//! of a destructive tool (R1), missing required fields (R2), secret entry on a Sylvode page (R3), a
//! write held for approval, the capability matrix, state binding, the request log and the modern
//! `tools/list` / `structuredContent` rules. Pattern of `modern_http_e2e.rs`.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use std::error::Error;
use std::sync::Arc;
use support::stand::{
    BOT_A, DRAFT, FORM, ITEM, Mcp, Options, PROJECT, PUBLIC_URL, RECORD, Stand, WS, full_caps, spawn,
};

type TestResult = Result<(), Box<dyn Error>>;

const TOKEN: &str = sv_credential::test_support::shaped(71);
const OTHER_TOKEN: &str = sv_credential::test_support::shaped(72);

async fn setup(options: &Options<'_>) -> Result<(Arc<Stand>, Mcp), Box<dyn Error>> {
    let stand = Stand::new();
    let api = spawn(Arc::clone(&stand)).await?;
    let mcp = Mcp::start(&api, options).await?;
    Ok((stand, mcp))
}

fn accept(key: &str, content: &Value) -> Value {
    json!({"inputResponses": {key: {"action": "accept", "content": content}}})
}

fn with_state(state: &str, mut more: Value) -> Value {
    if let Some(fields) = more.as_object_mut() {
        fields.insert("requestState".to_string(), json!(state));
    }
    more
}

fn text_of(result: &Value) -> String {
    result["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

// ---- R1 ----

#[tokio::test]
async fn r1_accept_deletes_exactly_once_and_the_log_carries_digests_not_values() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = json!({"work_item_id": ITEM});
    let first = mcp
        .call(TOKEN, &full_caps(), "work_items.delete", &args, json!({}))
        .await?;
    let result = &first["result"];
    assert_eq!(result["resultType"], "input_required", "{first}");
    let request = &result["inputRequests"]["sv_confirm"];
    assert_eq!(request["method"], "elicitation/create");
    assert_eq!(request["params"]["mode"], "form");
    assert_eq!(request["params"]["requestedSchema"]["required"], json!(["confirm"]));
    assert!(
        result.get("cacheScope").is_none(),
        "an input_required result is never cached"
    );
    let state = result["requestState"].as_str().ok_or("no requestState")?.to_string();
    assert!(state.starts_with("svs1."));
    assert_eq!(
        stand.count("DELETE /api/v1/issues/"),
        0,
        "nothing is deleted before the answer"
    );

    let second = mcp
        .call(
            TOKEN,
            &full_caps(),
            "work_items.delete",
            &args,
            with_state(&state, accept("sv_confirm", &json!({"confirm": true}))),
        )
        .await?;
    assert_eq!(second["result"]["resultType"], "complete", "{second}");
    assert_ne!(second["result"]["isError"], json!(true), "{second}");
    assert_eq!(stand.count("DELETE /api/v1/issues/"), 1);

    let log = mcp.log();
    let digest = mcp_server::sealed::digest12(&state);
    assert!(log.contains(&format!("rs_out=\"{digest}\"")), "{log}");
    assert!(log.contains(&format!("rs_in=\"{digest}\"")), "{log}");
    assert!(log.contains("sv_confirm:form"), "{log}");
    assert!(!log.contains(&state), "the raw state must never be logged");
    assert!(log.contains("version=2026-07-28"), "{log}");
    assert!(
        log.contains("tool=work_items.delete") || log.contains("tool=\"work_items.delete\""),
        "{log}"
    );
    Ok(())
}

#[tokio::test]
async fn r1_decline_and_an_unchecked_box_delete_nothing() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = json!({"work_item_id": ITEM});
    let first = mcp
        .call(TOKEN, &full_caps(), "work_items.delete", &args, json!({}))
        .await?;
    let state = first["result"]["requestState"].as_str().ok_or("no state")?.to_string();
    for response in [
        json!({"inputResponses": {"sv_confirm": {"action": "decline"}}}),
        json!({"inputResponses": {"sv_confirm": {"action": "cancel"}}}),
        accept("sv_confirm", &json!({"confirm": false})),
    ] {
        let answer = mcp
            .call(
                TOKEN,
                &full_caps(),
                "work_items.delete",
                &args,
                with_state(&state, response),
            )
            .await?;
        assert_eq!(answer["result"]["isError"], json!(true), "{answer}");
        assert!(text_of(&answer["result"]).contains("not confirmed"), "{answer}");
    }
    assert_eq!(stand.count("DELETE /api/v1/issues/"), 0);
    // A malformed answer asks again.
    let malformed = mcp
        .call(
            TOKEN,
            &full_caps(),
            "work_items.delete",
            &args,
            with_state(&state, json!({"inputResponses": {"sv_confirm": {"action": "maybe"}}})),
        )
        .await?;
    assert_eq!(malformed["result"]["resultType"], "input_required", "{malformed}");
    Ok(())
}

#[tokio::test]
async fn a_client_cannot_pre_confirm_and_a_state_binds_principal_tool_and_arguments() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = json!({"work_item_id": ITEM});
    let confirm = accept("sv_confirm", &json!({"confirm": true}));
    // Answers without a state are ignored: the first-call answer comes back, nothing is deleted.
    let pre = mcp
        .call(TOKEN, &full_caps(), "work_items.delete", &args, confirm.clone())
        .await?;
    assert_eq!(pre["result"]["resultType"], "input_required", "{pre}");
    assert_eq!(stand.count("DELETE /api/v1/issues/"), 0);

    let state = pre["result"]["requestState"].as_str().ok_or("no state")?.to_string();
    // Another bot's token.
    let foreign = mcp
        .call(
            OTHER_TOKEN,
            &full_caps(),
            "work_items.delete",
            &args,
            with_state(&state, confirm.clone()),
        )
        .await?;
    assert_eq!(foreign["error"]["code"], -32602, "{foreign}");
    assert_eq!(foreign["error"]["message"], "Invalid requestState");
    // A tampered state.
    let mut bytes = state.clone().into_bytes();
    let last = bytes.len() - 1;
    bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(bytes)?;
    let altered = mcp
        .call(
            TOKEN,
            &full_caps(),
            "work_items.delete",
            &args,
            with_state(&tampered, confirm.clone()),
        )
        .await?;
    assert_eq!(altered["error"]["code"], -32602, "{altered}");
    // Other arguments, other tool.
    let other_args = json!({"work_item_id": "11111111-1111-4111-8111-111111111111"});
    let moved = mcp
        .call(
            TOKEN,
            &full_caps(),
            "work_items.delete",
            &other_args,
            with_state(&state, confirm.clone()),
        )
        .await?;
    assert_eq!(moved["error"]["code"], -32602, "{moved}");
    let other_tool = mcp
        .call(
            TOKEN,
            &full_caps(),
            "comments.delete",
            &json!({"comment_id": ITEM}),
            with_state(&state, confirm),
        )
        .await?;
    assert_eq!(other_tool["error"]["code"], -32602, "{other_tool}");
    assert_eq!(stand.count("DELETE "), 0, "no refusal may reach the API");
    Ok(())
}

#[tokio::test]
async fn without_the_capability_or_with_the_switch_off_the_delete_runs_at_once() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = json!({"work_item_id": ITEM});
    // Legacy era.
    let legacy = mcp
        .legacy(
            TOKEN,
            "tools/call",
            json!({"name": "work_items.delete", "arguments": args}),
        )
        .await?;
    assert_ne!(legacy["result"]["isError"], json!(true), "{legacy}");
    assert_eq!(stand.count("DELETE "), 1);
    // Modern without elicitation.
    let bare = mcp
        .call(TOKEN, &json!({}), "work_items.delete", &args, json!({}))
        .await?;
    assert_eq!(bare["result"]["resultType"], "complete", "{bare}");
    assert_eq!(stand.count("DELETE "), 2);
    // URL-only elicitation cannot show the form.
    let url_only = mcp
        .call(
            TOKEN,
            &json!({"elicitation": {"url": {}}}),
            "work_items.delete",
            &args,
            json!({}),
        )
        .await?;
    assert_eq!(url_only["result"]["resultType"], "complete", "{url_only}");
    assert_eq!(stand.count("DELETE "), 3);

    let (switched_stand, switched) = setup(&Options {
        input_required: false,
        ..Options::default()
    })
    .await?;
    let off = switched
        .call(TOKEN, &full_caps(), "work_items.delete", &args, json!({}))
        .await?;
    assert_eq!(off["result"]["resultType"], "complete", "{off}");
    assert_eq!(switched_stand.count("DELETE "), 1);
    Ok(())
}

#[tokio::test]
async fn the_wrapper_call_is_confirmed_under_the_target_name() -> TestResult {
    let (stand, mcp) = setup(&Options {
        tool_mode: "search",
        ..Options::default()
    })
    .await?;
    let args = json!({"tool": "work_items.delete", "arguments": {"work_item_id": ITEM}});
    let first = mcp.call(TOKEN, &full_caps(), "sylvode_write", &args, json!({})).await?;
    assert_eq!(first["result"]["resultType"], "input_required", "{first}");
    let state = first["result"]["requestState"].as_str().ok_or("no state")?.to_string();
    let second = mcp
        .call(
            TOKEN,
            &full_caps(),
            "sylvode_write",
            &args,
            with_state(&state, accept("sv_confirm", &json!({"confirm": true}))),
        )
        .await?;
    assert_eq!(second["result"]["resultType"], "complete", "{second}");
    assert_eq!(stand.count("DELETE "), 1);
    let log = mcp.log();
    assert!(
        log.contains("sylvode_write") && log.contains("work_items.delete"),
        "{log}"
    );
    Ok(())
}

// ---- R2 ----

#[tokio::test]
async fn r2_asks_for_the_missing_field_and_the_retry_creates_the_record_once() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = json!({"form_id": FORM, "values": {"note": "n"}, "idempotency_key": "k"});
    let first = mcp
        .call(TOKEN, &full_caps(), "form_records.create", &args, json!({}))
        .await?;
    let result = &first["result"];
    assert_eq!(result["resultType"], "input_required", "{first}");
    let schema = &result["inputRequests"]["sv_fields"]["params"]["requestedSchema"];
    assert_eq!(schema["required"], json!(["company"]));
    assert_eq!(schema["properties"]["company"]["type"], "string");
    assert_eq!(schema["properties"]["company"]["title"], "Company");
    assert_eq!(stand.state.lock().records, 0, "nothing was stored by the refused call");
    let state = result["requestState"].as_str().ok_or("no state")?.to_string();

    let second = mcp
        .call(
            TOKEN,
            &full_caps(),
            "form_records.create",
            &args,
            with_state(&state, accept("sv_fields", &json!({"company": "Acme"}))),
        )
        .await?;
    assert_eq!(second["result"]["resultType"], "complete", "{second}");
    assert_ne!(second["result"]["isError"], json!(true), "{second}");
    assert_eq!(stand.state.lock().records, 1);
    let log = mcp.log();
    assert!(log.contains("fields=\"company\""), "{log}");
    assert!(!log.contains("Acme"), "field values must never be logged");

    // An answer of the wrong shape is asked again; a decline names the field.
    let again = mcp
        .call(
            TOKEN,
            &full_caps(),
            "form_records.create",
            &args,
            with_state(&state, accept("sv_fields", &json!({"company": 5}))),
        )
        .await?;
    assert_eq!(again["result"]["resultType"], "input_required", "{again}");
    let declined = mcp
        .call(
            TOKEN,
            &full_caps(),
            "form_records.create",
            &args,
            with_state(&state, json!({"inputResponses": {"sv_fields": {"action": "decline"}}})),
        )
        .await?;
    assert_eq!(declined["result"]["isError"], json!(true));
    assert!(text_of(&declined["result"]).contains("Company"), "{declined}");
    assert_eq!(stand.state.lock().records, 1);

    // Without the capability the validation error is what the caller gets, as before.
    let plain = mcp
        .call(TOKEN, &json!({}), "form_records.create", &args, json!({}))
        .await?;
    assert_eq!(plain["result"]["isError"], json!(true), "{plain}");
    assert!(text_of(&plain["result"]).contains("validation failed"), "{plain}");
    Ok(())
}

// ---- R3 ----

fn secret_args(key: &str) -> Value {
    json!({"form_id": FORM, "values": {"company": "Acme"}, "idempotency_key": key, "secret_entry": ["api_key"]})
}

#[tokio::test]
async fn r3_creates_once_points_at_the_record_page_and_reads_markers_on_retry() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = secret_args("k1");
    let first = mcp
        .call(TOKEN, &full_caps(), "form_records.create", &args, json!({}))
        .await?;
    let result = &first["result"];
    assert_eq!(result["resultType"], "input_required", "{first}");
    let request = &result["inputRequests"]["sv_secret"]["params"];
    assert_eq!(request["mode"], "url");
    assert_eq!(
        request["url"],
        format!("{PUBLIC_URL}/workspace/{WS}/projects/{PROJECT}/forms/records/{RECORD}")
    );
    assert!(request["elicitationId"].is_string());
    assert_eq!(stand.state.lock().records, 1);
    assert_eq!(stand.count("POST /api/v1/forms/"), 1);
    let state = result["requestState"].as_str().ok_or("no state")?.to_string();

    // Not entered yet: asked again, and nothing is written a second time.
    let again = mcp
        .call(
            TOKEN,
            &full_caps(),
            "form_records.create",
            &args,
            with_state(&state, json!({"inputResponses": {"sv_secret": {"action": "accept"}}})),
        )
        .await?;
    assert_eq!(again["result"]["resultType"], "input_required", "{again}");
    assert_eq!(stand.count("POST /api/v1/forms/"), 1);

    // Declined.
    let declined = mcp
        .call(
            TOKEN,
            &full_caps(),
            "form_records.create",
            &args,
            with_state(&state, json!({"inputResponses": {"sv_secret": {"action": "decline"}}})),
        )
        .await?;
    assert_eq!(declined["result"]["isError"], json!(true));
    assert!(text_of(&declined["result"]).contains("API key"), "{declined}");

    // Entered: complete, with markers only.
    stand.state.lock().secret_set = true;
    let done = mcp
        .call(
            TOKEN,
            &full_caps(),
            "form_records.create",
            &args,
            with_state(&state, json!({})),
        )
        .await?;
    assert_eq!(done["result"]["resultType"], "complete", "{done}");
    assert_ne!(done["result"]["isError"], json!(true));
    assert!(text_of(&done["result"]).contains("\"set\": true"), "{done}");
    assert_eq!(stand.count("POST /api/v1/forms/"), 1, "the retry never writes");
    assert!(!mcp.log().contains("elicitationId"));
    Ok(())
}

#[tokio::test]
async fn r3_without_a_url_capable_client_refuses_before_any_write() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = secret_args("k2");
    let form_only = json!({"elicitation": {"form": {}}});
    let (status, answer) = mcp
        .modern(
            TOKEN,
            "tools/call",
            json!({"name": "form_records.create", "arguments": args}),
            &form_only,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"]["code"], -32021, "{answer}");
    assert_eq!(
        answer["error"]["data"]["requiredCapabilities"],
        json!({"elicitation": {"url": {}}})
    );
    assert_eq!(stand.count("POST "), 0, "no write may happen");

    let legacy = mcp
        .legacy(
            TOKEN,
            "tools/call",
            json!({"name": "form_records.create", "arguments": args}),
        )
        .await?;
    assert_eq!(legacy["result"]["isError"], json!(true), "{legacy}");
    assert!(text_of(&legacy["result"]).contains("secret_entry needs"), "{legacy}");
    assert_eq!(stand.count("POST "), 0);

    // Without an idempotency key a create would not be retry-safe.
    let mut keyless = secret_args("x");
    if let Some(fields) = keyless.as_object_mut() {
        fields.remove("idempotency_key");
    }
    let refused = mcp
        .call(TOKEN, &full_caps(), "form_records.create", &keyless, json!({}))
        .await?;
    assert_eq!(refused["result"]["isError"], json!(true), "{refused}");
    assert!(text_of(&refused["result"]).contains("idempotency_key"));

    // A key that is not a secret field of the form.
    let mut wrong = secret_args("y");
    wrong["secret_entry"] = json!(["company"]);
    wrong["values"] = json!({"other": "x"});
    let not_secret = mcp
        .call(TOKEN, &full_caps(), "form_records.create", &wrong, json!({}))
        .await?;
    assert_eq!(not_secret["result"]["isError"], json!(true), "{not_secret}");
    assert!(text_of(&not_secret["result"]).contains("not a secret field"));
    assert_eq!(stand.count("POST "), 0);

    let (off_stand, off) = setup(&Options {
        input_required: false,
        ..Options::default()
    })
    .await?;
    let switched = off
        .call(TOKEN, &full_caps(), "form_records.create", &args, json!({}))
        .await?;
    assert_eq!(switched["result"]["isError"], json!(true), "{switched}");
    assert_eq!(off_stand.count("POST "), 0);
    Ok(())
}

// ---- held writes ----

fn update_args() -> Value {
    json!({"work_item_id": ITEM, "title": "renamed"})
}

#[tokio::test]
async fn a_held_write_is_shown_as_a_url_request_and_the_retry_never_repeats_it() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    stand.state.lock().hold_writes = true;
    let first = mcp
        .call(TOKEN, &full_caps(), "work_items.update", &update_args(), json!({}))
        .await?;
    let result = &first["result"];
    assert_eq!(result["resultType"], "input_required", "{first}");
    let request = &result["inputRequests"]["sv_approval"]["params"];
    assert_eq!(request["mode"], "url");
    assert_eq!(
        request["url"],
        format!("{PUBLIC_URL}/workspace/{WS}/projects/{PROJECT}/settings/drafts?draft={DRAFT}")
    );
    assert_eq!(stand.count("PUT "), 1);
    let state = result["requestState"].as_str().ok_or("no state")?.to_string();

    // Still pending: asked again, no second write.
    let pending = mcp
        .call(
            TOKEN,
            &full_caps(),
            "work_items.update",
            &update_args(),
            with_state(&state, json!({})),
        )
        .await?;
    assert_eq!(pending["result"]["resultType"], "input_required", "{pending}");
    assert_eq!(stand.count("PUT "), 1);

    // Approved and replayed: the stored result comes back, still one write.
    let mut approved = support::stand::pending_draft();
    approved["status"] = json!("approved");
    approved["result"] = json!({"status": 200, "body": {"id": ITEM, "updated": true}});
    stand.set_draft(approved);
    let done = mcp
        .call(
            TOKEN,
            &full_caps(),
            "work_items.update",
            &update_args(),
            with_state(&state, json!({})),
        )
        .await?;
    assert_eq!(done["result"]["resultType"], "complete", "{done}");
    assert_ne!(done["result"]["isError"], json!(true), "{done}");
    assert!(text_of(&done["result"]).contains("updated"), "{done}");
    assert_eq!(stand.count("PUT "), 1);

    // Rejected.
    let mut rejected = support::stand::pending_draft();
    rejected["status"] = json!("rejected");
    rejected["review"] = json!({"comment": "not now"});
    stand.set_draft(rejected);
    let refused = mcp
        .call(
            TOKEN,
            &full_caps(),
            "work_items.update",
            &update_args(),
            with_state(&state, json!({})),
        )
        .await?;
    assert_eq!(refused["result"]["isError"], json!(true), "{refused}");
    assert!(text_of(&refused["result"]).contains("not now"));
    assert_eq!(stand.count("PUT "), 1);
    assert!(mcp.log().contains(DRAFT), "the draft id is logged");
    Ok(())
}

#[tokio::test]
async fn a_held_write_for_a_client_without_capabilities_is_plain_text() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    stand.state.lock().hold_writes = true;
    let legacy = mcp
        .legacy(
            TOKEN,
            "tools/call",
            json!({"name": "work_items.update", "arguments": update_args()}),
        )
        .await?;
    let text = text_of(&legacy["result"]);
    assert!(text.starts_with("NOT APPLIED YET: held for approval"), "{legacy}");
    assert!(text.contains(DRAFT) && text.contains(&format!("sylvode://drafts/{DRAFT}")));
    assert_ne!(legacy["result"]["isError"], json!(true));
    assert_eq!(stand.count("PUT "), 1);

    let modern = mcp
        .call(TOKEN, &json!({}), "work_items.update", &update_args(), json!({}))
        .await?;
    assert!(text_of(&modern["result"]).starts_with("NOT APPLIED YET"), "{modern}");
    assert_eq!(modern["result"]["structuredContent"]["approval"]["draft_id"], DRAFT);
    assert_eq!(modern["result"]["resultType"], "complete");
    let _ = BOT_A;
    Ok(())
}

// ---- schemas ----

#[tokio::test]
async fn the_modern_listing_carries_output_schemas_the_legacy_one_does_not() -> TestResult {
    let (_stand, mcp) = setup(&Options {
        tool_mode: "search",
        ..Options::default()
    })
    .await?;
    let (_, listing) = mcp.modern(TOKEN, "tools/list", json!({}), &json!({})).await?;
    let tools = listing["result"]["tools"].as_array().ok_or("no tools")?;
    let with_schema: Vec<&str> = tools
        .iter()
        .filter(|tool| tool.get("outputSchema").is_some())
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(with_schema.len(), 7, "{with_schema:?}");
    for name in [
        "sylvode_overview",
        "sylvode_search",
        "sylvode_task_get",
        "sylvode_task_ack",
        "sylvode_task_progress",
        "sylvode_task_complete",
        "sylvode_task_fail",
    ] {
        assert!(with_schema.contains(&name), "{name}");
    }
    let legacy = mcp.legacy(TOKEN, "tools/list", json!({})).await?;
    assert!(
        legacy["result"]["tools"]
            .as_array()
            .ok_or("no tools")?
            .iter()
            .all(|tool| tool.get("outputSchema").is_none()),
        "the legacy listing must not carry outputSchema"
    );

    // The typed value is the structured content, and it satisfies the schema.
    let (_, called) = mcp
        .modern(
            TOKEN,
            "tools/call",
            json!({"name": "sylvode_overview", "arguments": {}}),
            &json!({}),
        )
        .await?;
    let structured = &called["result"]["structuredContent"];
    assert_eq!(structured["server"], "sylvode-mcp-server", "{called}");
    let schema = mcp_server::tools::output_schemas::output_schema("sylvode_overview").ok_or("no schema")?;
    assert!(mcp_server::tools::schema_check::validate(&schema, structured).is_ok());

    // An error result has no structured content.
    let (_, failed) = mcp
        .modern(
            TOKEN,
            "tools/call",
            json!({"name": "sylvode_search", "arguments": {}}),
            &json!({}),
        )
        .await?;
    assert_eq!(failed["result"]["isError"], json!(true), "{failed}");
    assert!(failed["result"].get("structuredContent").is_none());
    Ok(())
}

#[tokio::test]
async fn every_tool_call_is_validated_against_its_schema() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    // `work_item_id` has a UUID pattern; the open schema of this tool used to let anything through.
    let bad = mcp
        .call(
            TOKEN,
            &json!({}),
            "work_items.update",
            &json!({"work_item_id": "not-a-uuid", "title": "x"}),
            json!({}),
        )
        .await?;
    assert_eq!(bad["result"]["isError"], json!(true), "{bad}");
    assert!(text_of(&bad["result"]).contains("Invalid arguments for 'work_items.update'"));
    assert_eq!(stand.count("PUT "), 0);
    Ok(())
}

// ---- Flow writes, and the retry of a secret entry for a client that can no longer be asked ----

fn flow_args() -> Value {
    json!({"object_id": ITEM, "inherit_from_parent": true, "idempotency_key": "k1"})
}

#[tokio::test]
async fn a_held_flow_write_is_never_reported_as_applied() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    stand.state.lock().hold_writes = true;
    // URL elicitation: the review page.
    let url = mcp
        .call(TOKEN, &full_caps(), "objects.inheritance_set", &flow_args(), json!({}))
        .await?;
    assert_eq!(url["result"]["resultType"], "input_required", "{url}");
    assert_eq!(url["result"]["inputRequests"]["sv_approval"]["params"]["mode"], "url");
    // The tasks extension alone: a task.
    let tasks = json!({"extensions": {"io.modelcontextprotocol/tasks": {}}});
    let task = mcp
        .call(TOKEN, &tasks, "objects.inheritance_set", &flow_args(), json!({}))
        .await?;
    assert_eq!(task["result"]["resultType"], "task", "{task}");
    // No capability: the plain text, not a success.
    let plain = mcp
        .call(TOKEN, &json!({}), "objects.inheritance_set", &flow_args(), json!({}))
        .await?;
    assert!(text_of(&plain["result"]).starts_with("NOT APPLIED YET"), "{plain}");
    let legacy = mcp
        .legacy(
            TOKEN,
            "tools/call",
            json!({"name": "objects.inheritance_set", "arguments": flow_args()}),
        )
        .await?;
    assert!(text_of(&legacy["result"]).starts_with("NOT APPLIED YET"), "{legacy}");
    assert_eq!(stand.count("PUT /api/v2/flow/"), 4);

    // Not held: the tool answers as before.
    stand.state.lock().hold_writes = false;
    let applied = mcp
        .call(TOKEN, &json!({}), "objects.inheritance_set", &flow_args(), json!({}))
        .await?;
    assert!(!text_of(&applied["result"]).starts_with("NOT APPLIED YET"), "{applied}");
    Ok(())
}

#[tokio::test]
async fn the_secret_retry_asks_no_more_when_the_client_cannot_open_a_page() -> TestResult {
    let (stand, mcp) = setup(&Options::default()).await?;
    let args = secret_args("k9");
    let first = mcp
        .call(TOKEN, &full_caps(), "form_records.create", &args, json!({}))
        .await?;
    let state = first["result"]["requestState"].as_str().ok_or("no state")?.to_string();
    let form_only = json!({"elicitation": {"form": {}}});
    let retry = mcp
        .call(
            TOKEN,
            &form_only,
            "form_records.create",
            &args,
            with_state(&state, json!({})),
        )
        .await?;
    assert_eq!(retry["result"]["isError"], json!(true), "{retry}");
    assert!(text_of(&retry["result"]).contains("not entered yet"), "{retry}");
    assert!(retry["result"].get("inputRequests").is_none());
    assert_eq!(stand.count("POST /api/v1/forms/"), 1);

    Ok(())
}
