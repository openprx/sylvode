//! Held bot writes (`bot_write` drafts): a bot request the write-approval gate did not run, kept
//! for a workspace owner or administrator to approve in the console.
//!
//! The draft stores the request exactly as the bot sent it (method, path, query, JSON body, the
//! `Idempotency-Key`), never a credential or any other header. Approving it replays the request in
//! process as the bot ([`super::apply`]); withdrawing, rejecting or letting it expire never runs it.

use std::sync::{Arc, OnceLock};

use axum::Router;
use platform::{app::AppState, timestamp::Timestamp};
use sea_orm::TransactionTrait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    base,
    handlers::{CREATIONS_PER_MINUTE, PENDING_PER_AUTHOR, rate_limited},
    prepare::{self, KIND_BOT_WRITE},
    store::{self, NewDraft},
};
use crate::{
    error::ApiError,
    services::notifications::{self, NewNotification},
};

/// The largest request body a held write may carry.
pub const MAX_HELD_BODY_BYTES: usize = 256 * 1024;

/// The request the gate holds.
pub struct HeldRequest {
    pub bot_id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Option<Uuid>,
    /// The catalogue operation key of the route.
    pub operation: &'static str,
    /// The catalogue risk of the route.
    pub risk: &'static str,
    pub method: String,
    /// The router's matched path template.
    pub matched_path: String,
    pub path: String,
    pub query: Option<String>,
    pub content_type: Option<String>,
    pub idempotency_key: Option<String>,
    /// The JSON body; `None` for a request without one.
    pub body: Option<Value>,
}

/// A draft that holds a write.
#[derive(Debug)]
pub struct Held {
    pub draft_id: Uuid,
    pub expires_at: Option<Timestamp>,
    pub project_id: Option<Uuid>,
    pub workspace_id: Uuid,
}

impl Held {
    /// Where the console shows the draft for review.
    #[must_use]
    pub fn review_path(&self) -> String {
        self.project_id.map_or_else(
            || {
                format!(
                    "/workspace/{}/settings/drafts?draft={}",
                    self.workspace_id, self.draft_id
                )
            },
            |project| {
                format!(
                    "/workspace/{}/projects/{project}/settings/drafts?draft={}",
                    self.workspace_id, self.draft_id
                )
            },
        )
    }
}

/// The canonical bytes of a body: what is hashed, stored and replayed. Keys are sorted because the
/// workspace builds `serde_json` without `preserve_order`.
fn canonical(body: Option<&Value>) -> Vec<u8> {
    body.and_then(|body| serde_json::to_vec(body).ok()).unwrap_or_default()
}

/// The hex SHA-256 of the canonical body: `spec.body_sha256`, which a replay is checked against.
#[must_use]
pub fn body_sha256(body: Option<&Value>) -> String {
    hex::encode(Sha256::digest(canonical(body)))
}

/// What identifies one held write of one bot: method, matched path, concrete path, query and body.
fn request_digest(request: &HeldRequest) -> String {
    let mut hash = Sha256::new();
    for part in [
        request.method.as_bytes(),
        request.matched_path.as_bytes(),
        request.path.as_bytes(),
        request.query.as_deref().unwrap_or_default().as_bytes(),
        &canonical(request.body.as_ref()),
    ] {
        hash.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
        hash.update(part);
    }
    hex::encode(hash.finalize())
}

/// The `spec` of the draft (contract 2A.3).
fn spec_of(request: &HeldRequest) -> Value {
    json!({
        "method": request.method,
        "path": request.path,
        "query": request.query,
        "content_type": request.content_type,
        "idempotency_key": request.idempotency_key,
        "body": request.body,
        "body_sha256": body_sha256(request.body.as_ref()),
    })
}

/// Keeps the request as a pending `bot_write` draft and returns it.
///
/// The same request of the same bot while an earlier one is pending returns that draft, so a
/// retrying agent never piles up approvals. Notifies the workspace's owners and administrators when
/// a draft is new.
///
/// # Errors
/// `429` over the draft caps, or a database failure.
pub async fn hold(state: &AppState, request: HeldRequest) -> Result<Held, ApiError> {
    let digest = request_digest(&request);
    let spec = spec_of(&request);
    let target = json!({
        "operation": request.operation,
        "risk": request.risk,
        "project_id": request.project_id,
    });
    let mut prepared = prepare::bot_write(spec);
    prepared.base = base::load_before(
        &state.db,
        request.workspace_id,
        request.project_id,
        KIND_BOT_WRITE,
        &target,
        &prepared.spec,
    )
    .await?
    .binding()?;
    let review_digest = prepared.digest()?;
    let ttl_hours = i32::try_from(crate::config::runtime().api.bot_write_approval_ttl_hours).unwrap_or(72);

    let tx = state.db.begin().await?;
    store::lock_author(&tx, request.bot_id).await?;
    store::expire_pending(&tx, request.workspace_id).await?;
    if let Some(existing) = store::pending_bot_write(&tx, request.bot_id, &digest).await? {
        let row = store::load(&tx, existing, false)
            .await?
            .ok_or_else(ApiError::internal)?;
        tx.commit().await?;
        return Ok(held_of(&row));
    }
    if store::count_last_minute(&tx, "bot", request.bot_id).await? >= CREATIONS_PER_MINUTE {
        return Err(rate_limited("too many drafts in the last minute"));
    }
    let pending_before = store::count_pending_bot_writes(&tx, request.bot_id).await?;
    if pending_before >= PENDING_PER_AUTHOR {
        return Err(rate_limited("too many writes are waiting for approval"));
    }
    let row = store::insert(
        &tx,
        &NewDraft {
            workspace_id: request.workspace_id,
            project_id: request.project_id,
            kind: KIND_BOT_WRITE,
            target: &target,
            spec: &prepared.spec,
            author_kind: "bot",
            author_id: request.bot_id,
            note: None,
            validation: &prepared.validation,
            capability_diff: &prepared.capability_diff,
            review_digest: &review_digest,
            source: None,
            expires_in_hours: Some(ttl_hours),
            request_digest: Some(&digest),
        },
    )
    .await?;
    tx.commit().await?;
    let held = held_of(&row);
    // One notification while the bot has holds waiting: a new one only after the pending set
    // emptied, so a busy bot cannot flood the reviewers' inbox.
    if pending_before == 0 {
        notify_reviewers(state, &held, request.operation, row.author_name.as_deref()).await;
    }
    Ok(held)
}

const fn held_of(row: &store::DraftRow) -> Held {
    Held {
        draft_id: row.id,
        expires_at: row.expires_at,
        project_id: row.project_id,
        workspace_id: row.workspace_id,
    }
}

/// One notification per owner and administrator who is a person. Best effort: a failure is logged
/// and never fails the hold, which is already stored.
async fn notify_reviewers(state: &AppState, held: &Held, operation: &str, bot_name: Option<&str>) {
    use sea_orm::{DbBackend, FromQueryResult, Statement};
    #[derive(FromQueryResult)]
    struct Reviewer {
        user_id: Uuid,
    }
    let reviewers = Reviewer::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT m.user_id FROM workspace_members m JOIN users u ON u.id = m.user_id \
         WHERE m.workspace_id = $1 AND m.role IN ('owner', 'admin') AND u.entity_type = 'human' AND u.is_active \
         ORDER BY m.user_id LIMIT 100",
        vec![held.workspace_id.into()],
    ))
    .all(&state.db)
    .await;
    let reviewers = match reviewers {
        Ok(reviewers) => reviewers,
        Err(error) => {
            tracing::warn!(error = %error, "approval request not notified: reviewers could not be read");
            return;
        }
    };
    let link = held.review_path();
    let content = format!("approval_requested:{}|{operation}", bot_name.unwrap_or_default());
    for reviewer in reviewers {
        let created = notifications::create(
            &state.db,
            NewNotification {
                user_id: reviewer.user_id,
                workspace_id: Some(held.workspace_id),
                kind: notifications::APPROVAL_REQUESTED,
                title_key: "notification.approvalRequestedTitle",
                content: content.clone(),
                link: Some(link.clone()),
                related_issue_id: None,
                related_comment_id: None,
                related_project_id: held.project_id,
                payload: json!({ "draft_id": held.draft_id }),
            },
        )
        .await;
        if let Err(error) = created {
            tracing::warn!(error = ?error.kind(), "approval request not notified to one reviewer");
        }
    }
}

/// The router a replay is dispatched through: the application router itself, reached through a
/// request extension so no `AppState` literal changes. Installed by [`with_replay`].
#[derive(Clone)]
pub struct ReplayRouter(Arc<OnceLock<Router>>);

impl ReplayRouter {
    pub(super) fn router(&self) -> Option<Router> {
        self.0.get().cloned()
    }
}

/// Gives every request of `router` the handle approval uses to replay a held write through the
/// same router, middleware included. The handle holds the router for the life of the process.
pub fn with_replay(router: Router) -> Router {
    let slot = Arc::new(OnceLock::new());
    let router = router.layer(axum::Extension(ReplayRouter(Arc::clone(&slot))));
    // The slot is empty here and set once; a second set cannot happen.
    drop(slot.set(router.clone()));
    router
}
