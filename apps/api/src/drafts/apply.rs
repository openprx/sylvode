//! The save of an approved draft: the ordinary save path of its kind, in the review's
//! transaction, with the approver as the author and the approver's rights.

use axum::{
    Router,
    body::Body,
    http::{Method, Request},
};
use platform::auth::JwtClaims;
use sea_orm::DatabaseTransaction;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    prepare::{Plan, Prepared},
    store::DraftRow,
};
use crate::{
    error::ApiError,
    forms::{
        native_create::{NativeFormCreateRequest, create_form_in_transaction},
        native_update::{NativeFormSchemaUpdate, update_form_schema_in_transaction},
        permissions::form_action_allowed,
        secrets::schema::SchemaCaller,
    },
    layouts::{access::Principal, access::require_write, apply::save_layout_draft},
    middleware::write_approval::ApprovedBotWrite,
};
use platform::app::AppState;

/// Runs the save and returns the draft's `result`.
#[allow(
    clippy::too_many_arguments,
    reason = "the review hands over everything the save needs"
)]
pub(super) async fn save(
    state: &AppState,
    claims: &JwtClaims,
    tx: &DatabaseTransaction,
    row: &DraftRow,
    plan: Plan,
    prepared: &Prepared,
    approver: Uuid,
    role: &str,
) -> Result<Value, ApiError> {
    let source = json!({ "type": "user", "actor_id": approver, "origin": "draft", "draft_id": row.id });
    match plan {
        Plan::UpdateForm { form_id } => {
            if !form_action_allowed(state, form_id, role, "form.design").await? {
                return Err(ApiError::forbidden("form permission denied: form.design"));
            }
            let form = update_form_schema_in_transaction(
                tx,
                NativeFormSchemaUpdate {
                    form_id,
                    schema: Some(prepared.spec.clone()),
                    changed_fields: vec!["schema"],
                    expected_schema_version: None,
                    actor_id: Some(approver),
                    secret_caller: SchemaCaller::person(approver),
                    source,
                    change_summary: "schema from an approved draft".to_owned(),
                },
            )
            .await?;
            Ok(json!({ "form_id": form.id, "schema_version": form.schema_version }))
        }
        Plan::CreateForm { key, name } => {
            let form = create_form_in_transaction(
                tx,
                NativeFormCreateRequest {
                    form_id: None,
                    workspace_id: row.workspace_id,
                    project_id: row.project()?,
                    key,
                    name,
                    description: String::new(),
                    icon: None,
                    color: None,
                    title_template: None,
                    schema: prepared.spec.clone(),
                    detail_layout: json!({}),
                    created_by: Some(approver),
                    source,
                    change_summary: "initial schema from an approved draft".to_owned(),
                },
            )
            .await?;
            Ok(json!({ "form_id": form.id, "schema_version": form.schema_version }))
        }
        Plan::PlaceLayout { scope, slot } => {
            require_write(state, &Principal::new(claims.clone(), None), &scope).await?;
            save_layout_draft(tx, &scope, &slot, &prepared.spec, approver).await
        }
        // The review admits only human workspace owners and admins, who write every site page.
        Plan::SitePage { target } => {
            crate::site::drafts::apply(tx, row.workspace_id, row.project()?, &target, &prepared.spec, approver).await
        }
        // The approver is a person who owns or administers the workspace (checked by the review,
        // and again here); the package goes through the ordinary store path: key lock, identical
        // upload, version and quota rules.
        Plan::PackageUpload { upload } => {
            if !matches!(role, "owner" | "admin") {
                return Err(ApiError::forbidden(
                    "only workspace owners and admins can manage packages",
                ));
            }
            let package = upload.store(tx, row.workspace_id, approver).await?;
            Ok(json!({
                "package_id": package.id,
                "digest": package.digest,
                "package_key": package.package_key,
                "version": package.version,
            }))
        }
    }
}

/// The largest response a replay keeps in the draft's `result`.
const MAX_RESULT_BODY_BYTES: usize = 256 * 1024;

/// What the replay of a held write answered.
pub(super) struct Replay {
    /// A 2xx answer whose envelope (if it has one) reports success.
    pub(super) succeeded: bool,
    /// `{"status", "body", "truncated"}`: the status the caller would have seen (the envelope's code
    /// for a coded refusal), the JSON body, cut at 256 KiB.
    pub(super) result: Value,
}

fn failed(status: u16, message: &str) -> Replay {
    Replay {
        succeeded: false,
        result: json!({ "status": status, "body": { "message": message }, "truncated": false }),
    }
}

/// Runs the stored request of an approved `bot_write` draft as its bot, in process, through the
/// application router (so every layer and the bot's own checks apply again). This is the only place
/// an [`ApprovedBotWrite`] marker is made; the marker replaces the token, and the bot gate verifies
/// it against the stored draft before it lets the request past the approval check.
pub(super) async fn replay_bot_write(router: Router, row: &DraftRow) -> Replay {
    use tower::ServiceExt as _;

    let text = |key: &str| row.spec.get(key).and_then(Value::as_str);
    let (Some(method), Some(path)) = (
        text("method").and_then(|m| Method::from_bytes(m.as_bytes()).ok()),
        text("path"),
    ) else {
        return failed(500, "the stored request is unreadable");
    };
    let uri = match text("query") {
        Some(query) => format!("{path}?{query}"),
        None => path.to_owned(),
    };
    let body = row.spec.get("body").filter(|body| !body.is_null());
    let bytes = body
        .map(serde_json::to_vec)
        .transpose()
        .unwrap_or_default()
        .unwrap_or_default();
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header("content-type", text("content_type").unwrap_or("application/json"));
    }
    if let Some(key) = text("idempotency_key") {
        builder = builder.header("idempotency-key", key);
    }
    let Ok(mut request) = builder.body(Body::from(bytes)) else {
        return failed(500, "the stored request could not be rebuilt");
    };
    request
        .extensions_mut()
        .insert(ApprovedBotWrite::new(row.id, row.author_id, row.workspace_id));
    let Ok(response) = router.oneshot(request).await;
    let status = response.status().as_u16();
    let (body, truncated) = match axum::body::to_bytes(response.into_body(), MAX_RESULT_BODY_BYTES).await {
        Ok(bytes) => (serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null), false),
        Err(_) => (Value::Null, true),
    };
    // Coded refusals travel as HTTP 200 with the real status in the envelope.
    let envelope = body.get("code").and_then(Value::as_i64);
    let reported = envelope
        .filter(|code| *code != 0)
        .and_then(|code| u16::try_from(code).ok())
        .unwrap_or(status);
    Replay {
        succeeded: (200..300).contains(&status) && envelope.is_none_or(|code| code == 0),
        result: json!({ "status": reported, "body": body, "truncated": truncated }),
    }
}
