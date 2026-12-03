//! The write-approval gate of bot tokens (MCP/MRTR design 2A).
//!
//! `bot_auth` calls [`enforce`] for every bot-token request, directly after the scoped-bot check.
//! A workspace administrator can require approval for the writes of a bot in one project or
//! everywhere (`bot_write_approval`). A write of such a bot is not run: the gate stores the request
//! as a `bot_write` draft and answers `202`. Approving the draft replays the request in process as
//! the bot ([`crate::drafts`]), and [`verify_replay`] lets that one request past the gate.
//!
//! With no `bot_write_approval` row for a bot nothing changes: [`enforce`] reads the bot's rows and
//! passes the request on untouched.

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{FromRequestParts, MatchedPath, RawPathParams, Request},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

use super::scoped_bot::{self, Class, Target};
use crate::{
    catalogue::{self, Approval, Find},
    drafts::bot_write::{HeldRequest, MAX_HELD_BODY_BYTES, body_sha256, hold},
    error::ApiError,
    forms::{schema::parse_fields, types::is_side_stored},
    response::OperationResponseMeta,
};

/// The largest body read to find the project of a request that names it there.
const MAX_BODY_FOR_TARGET: usize = 2 * 1024 * 1024;
/// The most nodes of a body looked at for secret values; a bigger body is refused.
const MAX_BODY_NODES: usize = 200_000;
/// The longest query string and `Idempotency-Key` a held write keeps.
const MAX_QUERY_BYTES: usize = 8 * 1024;
const MAX_IDEMPOTENCY_KEY_BYTES: usize = 255;
/// Forms of one project looked at for secret fields.
const MAX_FORMS_SCANNED: i64 = 500;
/// Rows of one bot read: one default and one override per project, with room to spare.
const MAX_RULES: i64 = 5_000;

/// Marks the one request that carries an approved held write back through the router.
///
/// It is a request extension, so it cannot arrive over the network, and it is constructed in
/// exactly one place, `drafts/apply.rs` (a source-scan test holds that line).
#[derive(Clone, Debug)]
pub struct ApprovedBotWrite {
    draft: Uuid,
    bot: Uuid,
    workspace: Uuid,
}

impl ApprovedBotWrite {
    pub(crate) const fn new(draft_id: Uuid, bot_id: Uuid, workspace_id: Uuid) -> Self {
        Self {
            draft: draft_id,
            bot: bot_id,
            workspace: workspace_id,
        }
    }

    pub(crate) const fn draft_id(&self) -> Uuid {
        self.draft
    }

    pub(crate) const fn bot_id(&self) -> Uuid {
        self.bot
    }
}

/// What the gate decided.
pub(crate) enum Gate {
    /// The request runs.
    Pass(Request),
    /// The request was stored for approval; this is the answer to send, with the draft's id.
    Held(Response, Uuid),
}

#[derive(FromQueryResult)]
struct Stored {
    spec: Value,
}

#[derive(FromQueryResult)]
pub(crate) struct Rule {
    pub(crate) project_id: Option<Uuid>,
    pub(crate) required: bool,
}

pub(crate) async fn load_rules(db: &impl ConnectionTrait, bot_id: Uuid) -> Result<Vec<Rule>, ApiError> {
    Ok(Rule::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT project_id, required FROM bot_write_approval WHERE bot_id = $1 LIMIT $2",
        vec![bot_id.into(), MAX_RULES.into()],
    ))
    .all(db)
    .await?)
}

/// The effective rule: the row of the project, else the bot-wide row, else no approval.
pub(crate) fn required_in(rules: &[Rule], project: Option<Uuid>) -> bool {
    let Some(project) = project else {
        // A request that names no project (a global or workspace route, or a project that was not
        // found) fails closed: any row that requires approval applies, so a rule written for one
        // project cannot be bypassed through a route that names none.
        return rules.iter().any(|rule| rule.required);
    };
    rules
        .iter()
        .find(|rule| rule.project_id == Some(project))
        .or_else(|| rules.iter().find(|rule| rule.project_id.is_none()))
        .is_some_and(|rule| rule.required)
}

/// Whether a cross-project write touching a secondary project must be refused because the
/// secondary project requires write approval and the request is not an approved replay or exempt
/// route.
pub(crate) fn secondary_write_blocked(rules: &[Rule], project_id: Uuid, cleared: bool) -> bool {
    !cleared && required_in(rules, Some(project_id))
}

pub(crate) fn unsupported() -> ApiError {
    ApiError::Forbidden("approval_required_unsupported".to_owned())
}

fn too_large() -> ApiError {
    ApiError::Forbidden("approval_body_too_large".to_owned())
}

fn secret_unsupported() -> ApiError {
    ApiError::Forbidden("approval_secret_unsupported".to_owned())
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(header::UPGRADE)
}

fn is_multipart(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim().to_ascii_lowercase().starts_with("multipart/"))
}

/// Whether `body` names a value for one of `keys`, or for any sensitive-named key, anywhere. A
/// body too big to look through counts as naming one.
fn names_a_secret(body: &Value, keys: &[String]) -> bool {
    let mut stack = vec![body];
    let mut seen = 0_usize;
    while let Some(value) = stack.pop() {
        seen += 1;
        if seen > MAX_BODY_NODES {
            return true;
        }
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    if !inner.is_null()
                        && (keys.iter().any(|secret| secret == key) || crate::drafts::sensitive_key(key))
                    {
                        return true;
                    }
                    stack.push(inner);
                }
            }
            Value::Array(items) => stack.extend(items.iter()),
            _ => {}
        }
    }
    false
}

/// Percent-decodes a query component (`+` is a space). `None` when it is malformed or not UTF-8.
fn decode_component(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'%' => {
                let pair = raw.get(index + 1..index + 3)?;
                out.push(u8::from_str_radix(pair, 16).ok()?);
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Whether a query string has a non-empty value under a sensitive-named key or a secret field key.
/// Keys are percent-decoded first, and a key that cannot be decoded counts as sensitive.
fn query_names_a_secret(query: &str, keys: &[String]) -> bool {
    query.split('&').any(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if value.is_empty() {
            return false;
        }
        decode_component(key).is_none_or(|key| keys.contains(&key) || crate::drafts::sensitive_key(&key))
    })
}

/// The keys of the `secret` fields of the forms of a project.
async fn secret_field_keys(db: &impl ConnectionTrait, project_id: Uuid) -> Result<Vec<String>, ApiError> {
    #[derive(FromQueryResult)]
    struct Schema {
        schema: Value,
    }
    let forms = Schema::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT schema FROM project_forms WHERE project_id = $1 LIMIT $2",
        vec![project_id.into(), (MAX_FORMS_SCANNED + 1).into()],
    ))
    .all(db)
    .await?;
    // More forms than can be scanned: the body cannot be shown to be free of secrets.
    if i64::try_from(forms.len()).unwrap_or(i64::MAX) > MAX_FORMS_SCANNED {
        return Err(secret_unsupported());
    }
    let mut keys = Vec::new();
    for form in forms {
        // A schema that does not parse holds no record, so no value either.
        if let Ok(fields) = parse_fields(&form.schema) {
            keys.extend(
                fields
                    .into_iter()
                    .filter(|field| is_side_stored(&field.field_type))
                    .map(|field| field.key),
            );
        }
    }
    Ok(keys)
}

async fn read_body(body: Body, limit: usize) -> Result<Bytes, ApiError> {
    axum::body::to_bytes(body, limit).await.map_err(|_| too_large())
}

fn accepted(held: &crate::drafts::bot_write::Held) -> Response {
    let body = json!({
        "code": 0,
        "message": "approval_required",
        "data": { "approval": {
            "draft_id": held.draft_id,
            "status": "pending",
            "expires_at": held.expires_at.map(platform::timestamp::Timestamp::to_rfc3339),
            "review_path": held.review_path(),
        } },
    });
    let mut response = (StatusCode::ACCEPTED, Json(body)).into_response();
    response.extensions_mut().insert(OperationResponseMeta {
        business_code: 202,
        error_summary: None,
    });
    response
}

/// Decides what happens to the request of bot `bot_id`, whose scope check has passed.
///
/// # Errors
/// A `403` refusal (`approval_required_unsupported`, `approval_secret_unsupported`,
/// `approval_body_too_large`), a `429` over the draft caps, or a database failure; every error
/// leaves the request unrun.
pub(crate) async fn enforce(
    state: &AppState,
    bot_id: Uuid,
    workspace_id: Uuid,
    req: Request,
) -> Result<Gate, ApiError> {
    let method = req.method().as_str().to_owned();
    let matched = req
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_owned());
    if catalogue::is_read_only(&method, matched.as_deref()) {
        return Ok(Gate::Pass(req));
    }
    let entry = matched.as_deref().and_then(|path| catalogue::by_route(&method, path));
    if entry.is_some_and(|entry| matches!(entry.approval(), Approval::Exempt(_))) {
        return Ok(Gate::Pass(req));
    }
    let rules = load_rules(&state.db, bot_id).await?;
    if !rules.iter().any(|rule| rule.required) {
        return Ok(Gate::Pass(req));
    }
    // The catalogue guard refuses a route with no entry before it gets here; one that did could
    // not be classified, so it cannot be held: fail closed.
    let Some(entry) = entry else {
        return Err(unsupported());
    };

    let (mut parts, body) = req.into_parts();
    let find = match entry.scope.bot_class() {
        Some(Class::Project(find)) => Some(find),
        _ => None,
    };
    let mut buffered: Option<Bytes> = None;
    let mut stream = Some(body);
    if matches!(find, Some(Find::Body | Find::Conversion)) {
        let bytes = read_body(stream.take().unwrap_or_else(Body::empty), MAX_BODY_FOR_TARGET).await?;
        buffered = Some(bytes);
    }
    let project = match find {
        Some(find) => {
            let json = buffered
                .as_ref()
                .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
            let params: Vec<(String, String)> = RawPathParams::from_request_parts(&mut parts, &())
                .await
                .map(|raw| {
                    raw.iter()
                        .map(|(key, value)| (key.to_owned(), value.to_owned()))
                        .collect()
                })
                .unwrap_or_default();
            match scoped_bot::resolve(
                &state.db,
                find,
                &params,
                parts.uri.query(),
                json.as_ref(),
                bot_id,
                workspace_id,
            )
            .await?
            {
                Target::Project {
                    workspace_id: target_workspace,
                    project_id,
                } if target_workspace == workspace_id => Some(project_id),
                _ => None,
            }
        }
        None => None,
    };
    let rebuild = |parts, buffered: Option<Bytes>, stream: Option<Body>| {
        let body = match (buffered, stream) {
            (Some(bytes), _) => Body::from(bytes),
            (None, Some(stream)) => stream,
            (None, None) => Body::empty(),
        };
        Request::from_parts(parts, body)
    };
    if !required_in(&rules, project) {
        return Ok(Gate::Pass(rebuild(parts, buffered, stream)));
    }

    // The write has to be held; whatever cannot be stored and replayed is refused.
    if matches!(entry.approval(), Approval::Unsupported(_))
        || is_websocket_upgrade(&parts.headers)
        || is_multipart(&parts.headers)
    {
        return Err(unsupported());
    }
    let bytes = match buffered {
        Some(bytes) => bytes,
        None => read_body(stream.take().unwrap_or_else(Body::empty), MAX_HELD_BODY_BYTES).await?,
    };
    if bytes.len() > MAX_HELD_BODY_BYTES {
        return Err(too_large());
    }
    let body = if bytes.is_empty() {
        None
    } else {
        Some(serde_json::from_slice::<Value>(&bytes).map_err(|_| unsupported())?)
    };
    // No blind approvals: a hold whose body or query carries a value under a sensitive-named key
    // (a credential-looking key, or a `secret` field of a form of the project) is refused.
    let keys = match project {
        Some(project) => secret_field_keys(&state.db, project).await?,
        None => Vec::new(),
    };
    if body.as_ref().is_some_and(|body| names_a_secret(body, &keys))
        || parts
            .uri
            .query()
            .is_some_and(|query| query_names_a_secret(query, &keys))
    {
        return Err(secret_unsupported());
    }
    let idempotency_key = match parts.headers.get("idempotency-key") {
        None => None,
        Some(value) => Some(
            value
                .to_str()
                .ok()
                .filter(|value| value.len() <= MAX_IDEMPOTENCY_KEY_BYTES)
                .ok_or_else(unsupported)?
                .to_owned(),
        ),
    };
    let query = parts.uri.query().map(str::to_owned);
    if query.as_deref().is_some_and(|query| query.len() > MAX_QUERY_BYTES) {
        return Err(unsupported());
    }
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.chars().take(128).collect::<String>());
    let held = hold(
        state,
        HeldRequest {
            bot_id,
            workspace_id,
            project_id: project,
            operation: entry.op,
            risk: entry.risk.as_str(),
            method,
            matched_path: entry.path.to_owned(),
            path: parts.uri.path().to_owned(),
            query,
            content_type,
            idempotency_key,
            body,
        },
    )
    .await?;
    Ok(Gate::Held(accepted(&held), held.draft_id))
}

/// Lets the replay of an approved held write past the gate, and only that request: the draft named
/// by the marker must be `approved`, belong to the bot, and match the request's method, path, query
/// and body. Everything else about the request is checked by the ordinary pipeline, which the
/// replay runs through again.
///
/// # Errors
/// `403` when the draft is not an approved held write of this bot or the request is not the stored
/// one.
pub(crate) async fn verify_replay(
    state: &AppState,
    approved: &ApprovedBotWrite,
    req: Request,
) -> Result<Request, ApiError> {
    let refuse = || ApiError::Forbidden("the approved write does not match its draft".to_owned());
    let stored = Stored::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT spec FROM artefact_drafts \
         WHERE id = $1 AND kind = 'bot_write' AND status = 'approved' AND author_kind = 'bot' \
           AND author_id = $2 AND workspace_id = $3",
        vec![approved.draft.into(), approved.bot.into(), approved.workspace.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(refuse)?;
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_HELD_BODY_BYTES)
        .await
        .map_err(|_| refuse())?;
    let parsed = if bytes.is_empty() {
        None
    } else {
        Some(serde_json::from_slice::<Value>(&bytes).map_err(|_| refuse())?)
    };
    let spec = &stored.spec;
    let text = |key: &str| spec.get(key).and_then(Value::as_str);
    let matches = text("method") == Some(parts.method.as_str())
        && text("path") == Some(parts.uri.path())
        && text("query") == parts.uri.query()
        && text("body_sha256") == Some(body_sha256(parsed.as_ref()).as_str());
    if !matches {
        return Err(refuse());
    }
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::{Rule, names_a_secret, query_names_a_secret, required_in, secondary_write_blocked};
    use serde_json::json;
    use std::path::Path;
    use uuid::Uuid;

    fn rule(project_id: Option<Uuid>, required: bool) -> Rule {
        Rule { project_id, required }
    }

    #[test]
    fn the_project_row_beats_the_default_and_no_row_means_no_approval() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert!(!required_in(&[], Some(a)));
        assert!(!required_in(&[], None));
        let rules = [rule(None, true), rule(Some(a), false)];
        assert!(!required_in(&rules, Some(a)));
        assert!(required_in(&rules, Some(b)));
        assert!(required_in(&rules, None));
        let rules = [rule(Some(a), true)];
        assert!(required_in(&rules, Some(a)));
        assert!(!required_in(&rules, Some(b)));
        // A request that names no project fails closed when any row requires approval.
        assert!(required_in(&rules, None));
        assert!(!required_in(&[rule(Some(a), false), rule(None, false)], None));
    }

    #[test]
    fn secondary_project_writes_cannot_bypass_write_approval() {
        let (unprotected, protected) = (Uuid::new_v4(), Uuid::new_v4());
        let rules = [rule(Some(protected), true)];
        // Cross-project write from an unprotected primary project into an approval-protected
        // secondary project is blocked unless the request is an approved replay / exempt route.
        assert!(secondary_write_blocked(&rules, protected, false));
        assert!(!secondary_write_blocked(&rules, protected, true));
        assert!(!secondary_write_blocked(&rules, unprotected, false));

        // Bot-wide approval with a project-level opt-out still blocks other secondary projects.
        let default_on = [rule(None, true), rule(Some(unprotected), false)];
        assert!(secondary_write_blocked(&default_on, protected, false));
        assert!(!secondary_write_blocked(&default_on, unprotected, false));
        assert!(!secondary_write_blocked(&default_on, protected, true));
    }

    #[test]
    fn a_query_key_is_decoded_before_it_is_matched() {
        let keys = vec!["vault".to_owned()];
        assert!(query_names_a_secret("%74oken=x", &keys));
        assert!(query_names_a_secret("v%61ult=x", &keys));
        assert!(query_names_a_secret("%ff=x", &keys));
        assert!(!query_names_a_secret("token=", &keys));
        assert!(!query_names_a_secret("page=2&q=%74itle", &keys));
    }

    #[test]
    fn a_named_secret_is_found_at_any_depth_and_null_is_not_a_value() {
        let keys = vec!["token".to_owned()];
        assert!(names_a_secret(&json!({"values": {"token": "x"}}), &keys));
        assert!(names_a_secret(&json!({"rows": [{"a": 1}, {"token": ""}]}), &keys));
        assert!(!names_a_secret(&json!({"values": {"token": null}}), &keys));
        assert!(!names_a_secret(&json!({"values": {"name": "x"}}), &keys));
    }

    /// Collects every non-test source file below `dir`.
    fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("source directory is readable").flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    /// The marker that lets a request past the approval gate without a token is made in exactly one
    /// place, the replay of an approved draft.
    #[test]
    fn the_approval_marker_is_made_only_in_the_draft_replay() {
        let needle = concat!("ApprovedBotWrite", "::new(");
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut makers: Vec<String> = files
            .iter()
            .filter(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains(needle)))
            .map(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        makers.sort();
        assert_eq!(makers, ["apply.rs"]);
    }
}
