//! `POST /api/v1/form-records/{record_id}/secrets/{field_key}/reveal`: the one place a stored
//! secret leaves the server in clear (design 6.1).
//!
//! Console sessions only: the route sits behind the JWT layer, so bot tokens and OAuth-delegated
//! tokens never reach it, and the handler refuses a plugin call that arrives through the internal
//! dispatch. Every outcome after the field is known writes one `form_secret_audit` row (a limited
//! user's rows are capped at one a minute); the rate limits are counted from those rows (inside one transaction, serialised per user by an advisory
//! lock), so they hold across processes and restarts.
//!
//! The clear value lives in a [`SecretValue`] for the length of the request and is borrowed, not
//! copied, into the response body. Residual copies the process does not wipe: the serialised
//! response buffer (and the compression and socket buffers behind it).

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    audit::{self, AuditActor, AuditEvent, AuditRecord, DetailValue},
    crypto::Binding,
    markers::secret_fields,
    store::{self, ActorKind},
    transport,
};
use crate::{
    error::ApiError,
    forms::permissions::{
        ensure_record_scope_allows_created_by, normalize_permission_subject_id, permission_policy_field_allows,
        permission_policy_field_reveals, role_is_form_admin, stored_policy,
    },
    response::{ApiResponse, OperationResponseMeta},
    routes::form::{FormResponse, find_form, find_record, require_form_action},
};

/// Reveals one user may make in any 60 seconds.
const MINUTE_LIMIT: i64 = 20;
/// Reveals one user may make in any 24 hours.
const DAY_LIMIT: i64 = 200;
const MINUTE_SECONDS: i64 = 60;
const DAY_SECONDS: i64 = 86_400;

/// The body of the request: `{}`. A JSON body is required so a cross-site form post cannot
/// trigger a reveal.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevealRequest {}

/// `data` of the success response. `value` borrows the clear text.
#[derive(Serialize)]
struct RevealData<'a> {
    field: &'a str,
    value: &'a str,
    updated_at: Timestamp,
}

#[derive(FromQueryResult)]
struct RevealCounts {
    minute: i64,
    day: i64,
    minute_wait: Option<i64>,
    day_wait: Option<i64>,
}

const COUNT_SQL: &str = "SELECT \
       count(*) FILTER (WHERE occurred_at > now() - interval '60 seconds') AS minute, \
       count(*) AS day, \
       CAST(CEIL(EXTRACT(EPOCH FROM (min(occurred_at) FILTER (WHERE occurred_at > now() - interval '60 seconds') \
            + interval '60 seconds' - now()))) AS bigint) AS minute_wait, \
       CAST(CEIL(EXTRACT(EPOCH FROM (min(occurred_at) + interval '24 hours' - now()))) AS bigint) AS day_wait \
     FROM form_secret_audit \
     WHERE actor_id = $1 \
       AND event IN ('revealed', 'reveal_denied', 'reveal_unavailable') AND occurred_at > now() - interval '24 hours'";

/// What the caller is told when a reveal is refused before any value is read.
fn refusal(status: i32, code: &'static str, message: &'static str) -> ApiError {
    ApiError::Coded {
        status,
        code,
        message: message.to_owned(),
        details: None,
    }
}

/// Plugin calls and delegated applications never reveal, whatever route layer they came through.
pub fn ensure_console_caller() -> Result<(), ApiError> {
    if crate::extensions::current().is_some() || crate::oauth::delegated::current().is_some() {
        return Err(ApiError::forbidden(
            "secret values are only available to a signed-in console user",
        ));
    }
    Ok(())
}

/// Seconds a client should wait, from the exceeded windows' remaining time (1 to 86,400).
fn retry_after_seconds(counts: &RevealCounts) -> u64 {
    let mut wait = 1_i64;
    if counts.minute >= MINUTE_LIMIT {
        wait = wait.max(counts.minute_wait.unwrap_or(MINUTE_SECONDS));
    }
    if counts.day >= DAY_LIMIT {
        wait = wait.max(counts.day_wait.unwrap_or(DAY_SECONDS));
    }
    u64::try_from(wait.clamp(1, DAY_SECONDS)).unwrap_or(1)
}

fn audit_row(
    event: AuditEvent,
    user_id: Uuid,
    scope: (Uuid, Uuid, Uuid),
    record_id: Uuid,
    field: (&str, &str),
) -> AuditRecord {
    let row = AuditRecord::new(
        event,
        AuditActor::Principal {
            kind: ActorKind::User,
            id: user_id,
        },
        scope,
        field.0,
        field.1,
    )
    .with_record(record_id);
    match transport::current() {
        Some(origin) => row.with_origin(&origin),
        None => row,
    }
}

fn too_many(retry_after: u64) -> Response {
    let body = ApiResponse::<Value> {
        code: 429,
        message: "too many secret reveals; retry later".to_owned(),
        data: Some(Value::Null),
        error_code: Some("secret_reveal_rate_limited"),
        details: Some(json!({ "retry_after_seconds": retry_after })),
    };
    let mut response = (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
    if let Ok(value) = HeaderValue::from_str(&retry_after.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response.extensions_mut().insert(OperationResponseMeta {
        business_code: 429,
        error_summary: Some("rate limited"),
    });
    response
}

fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

/// Takes the per-user lock without waiting, so the count and the audit insert are one atomic
/// step and parallel requests of one user never pin a pool connection while they wait. `false`
/// means another reveal of this user is running.
async fn try_lock_user(tx: &DatabaseTransaction, user_id: Uuid) -> Result<bool, ApiError> {
    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0)) AS locked",
            vec![format!("sv.forms.secret.reveal:{user_id}").into()],
        ))
        .await?;
    Ok(match row {
        Some(row) => row.try_get::<bool>("", "locked")?,
        None => false,
    })
}

pub async fn reveal_secret(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((record_id, field_key)): Path<(Uuid, String)>,
    Json(_body): Json<RevealRequest>,
) -> Result<Response, ApiError> {
    ensure_console_caller()?;
    // Step 1: session, workspace membership, `form.view`, record scope.
    let record = find_record(&state, record_id).await?;
    let form = find_form(&state, record.form_id).await?;
    let (user_id, role, is_bot) = require_form_action(&state, &claims, None, &form, "form.view").await?;
    if is_bot {
        return Err(ApiError::forbidden(
            "secret values are only available to a console user",
        ));
    }
    ensure_record_scope_allows_created_by(
        &state,
        form.id,
        &role,
        user_id,
        crate::forms::relation_v2::owner::user(&form.schema, &record.values),
    )
    .await?;
    // Step 2: transport.
    transport::ensure_secure_for_reveal()?;
    let tx = state.db.begin().await?;
    if !try_lock_user(&tx, user_id).await? {
        // Another reveal of this user is running: no row, no waiting.
        return Ok(too_many(1));
    }
    // Step 3: resolve the field and policy from one stable schema. Schema and permission saves
    // lock the form before the policy rows; all reads under the user lock use this transaction.
    // SHARE excludes those writers while allowing record creates and other reveal readers.
    let form = FormResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, project_id, key, name, description, icon, color, \
                title_template, schema, detail_layout, schema_version, created_by, archived_at, created_at, updated_at \
         FROM project_forms WHERE id = $1 FOR SHARE",
        vec![form.id.into()],
    ))
    .one(&tx)
    .await?
    .ok_or_else(|| ApiError::not_found("form not found"))?;
    let Some(field) = secret_fields(&form.schema)
        .into_iter()
        .find(|field| field.key == field_key)
    else {
        return Err(ApiError::not_found("secret field not found"));
    };
    let scope = (form.workspace_id, form.project_id, form.id);
    let names = (field.field_id.as_str(), field.key.as_str());
    let subject_id = normalize_permission_subject_id(&role)?;
    let policy = stored_policy(&tx, form.id, &subject_id).await?.unwrap_or(Value::Null);
    let denied_reason = if !role_is_form_admin(&role) && !permission_policy_field_allows(&policy, &field.key, "read") {
        Some("read_denied")
    } else if !permission_policy_field_reveals(&policy, &field.key) {
        Some("not_granted")
    } else {
        None
    };
    // Step 4: lock and rate limits, counted from the audit trail. Every attempt that wrote a row counts
    // (a reveal, a denial, an unavailable value), so refusals cannot flood the append-only
    // table; a limited user gets one `reveal_rate_limited` row a minute and no more.
    let counts = RevealCounts::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        COUNT_SQL,
        vec![user_id.into()],
    ))
    .one(&tx)
    .await?;
    if let Some(counts) = counts.filter(|counts| counts.minute >= MINUTE_LIMIT || counts.day >= DAY_LIMIT) {
        let recent = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT EXISTS(SELECT 1 FROM form_secret_audit WHERE actor_id = $1 \
                 AND event = 'reveal_rate_limited' AND occurred_at > now() - interval '60 seconds') AS present",
                vec![user_id.into()],
            ))
            .await?
            .map(|row| row.try_get::<bool>("", "present"))
            .transpose()?
            .unwrap_or(false);
        if !recent {
            let row = audit_row(AuditEvent::RevealRateLimited, user_id, scope, record.id, names).with_detail(
                "window",
                DetailValue::Code(if counts.minute >= MINUTE_LIMIT { "minute" } else { "day" }),
            );
            audit::write(&tx, &row).await?;
        }
        tx.commit().await?;
        return Ok(too_many(retry_after_seconds(&counts)));
    }
    if let Some(reason) = denied_reason {
        let row = audit_row(AuditEvent::RevealDenied, user_id, scope, record.id, names)
            .with_detail("reason", DetailValue::Code(reason));
        audit::write(&tx, &row).await?;
        tx.commit().await?;
        return Err(refusal(
            403,
            "secret_reveal_denied",
            "revealing this secret is not permitted",
        ));
    }
    // Step 5: the stored value.
    let Some(stored) = store::find(&tx, record.id, &field.field_id).await? else {
        let row = audit_row(AuditEvent::RevealDenied, user_id, scope, record.id, names)
            .with_detail("reason", DetailValue::Code("not_set"));
        audit::write(&tx, &row).await?;
        tx.commit().await?;
        return Err(refusal(404, "secret_not_set", "no value is stored for this secret"));
    };
    // Step 6: the key and the envelope, bound to the authoritative record, form and field.
    let binding = Binding {
        workspace_id: record.workspace_id,
        form_id: record.form_id,
        record_id: record.id,
        field_id: &field.field_id,
    };
    let opened = crate::config::runtime()
        .forms_secrets
        .ring()
        .ok_or(super::crypto::CryptoError::UnknownKey)
        .and_then(|ring| ring.open(&binding, &stored.key_id, &stored.nonce, &stored.ciphertext));
    let value = match opened {
        Ok(value) => value,
        Err(error) => {
            // The error text names no key or clear-text bytes.
            tracing::error!(
                %error,
                record_id = %record.id,
                field_id = %field.field_id,
                key_id = %stored.key_id,
                "a stored secret could not be opened"
            );
            let row = audit_row(AuditEvent::RevealUnavailable, user_id, scope, record.id, names);
            audit::write(&tx, &row).await?;
            tx.commit().await?;
            return Err(refusal(503, "secret_unavailable", "the stored secret cannot be opened"));
        }
    };
    // Step 7: audit in the transaction of the read, then answer.
    audit::write(&tx, &audit_row(AuditEvent::Revealed, user_id, scope, record.id, names)).await?;
    tx.commit().await?;
    let data = RevealData {
        field: &field.key,
        value: value.expose(),
        updated_at: stored.updated_at,
    };
    Ok(no_store(ApiResponse::success(data).into_response()))
}
