use super::{Callback, Intent, Outcome, Provider, fields, provider, refused, text, transition};
use crate::{
    error::ApiError,
    extensions::rules::PreparedRules,
    forms::{
        permissions,
        relation_v2::{self, Reader},
        rules::external::{RuleCaller, Writer},
        signature_objects,
        validation::write_context,
    },
    locks,
    response::ApiResponse,
    routes::form::{self, FormResponse, RecordResponse},
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum Command {
    Start,
    Settle(Outcome),
}

pub async fn start(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((id, field)): Path<(Uuid, String)>,
) -> Result<Json<ApiResponse<Value>>, ApiError> {
    console(&state, &claims, id, &field, Command::Start)
        .await
        .map(ApiResponse::success)
}
pub async fn settle(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((id, field)): Path<(Uuid, String)>,
    Json(body): Json<Callback>,
) -> Result<Json<ApiResponse<Value>>, ApiError> {
    console(&state, &claims, id, &field, Command::Settle(body.outcome))
        .await
        .map(ApiResponse::success)
}
async fn console(state: &AppState, claims: &JwtClaims, id: Uuid, field: &str, cmd: Command) -> Result<Value, ApiError> {
    let row = form::find_record(state, id).await?;
    let form = form::find_form(state, row.form_id).await?;
    let (user, role, _) = form::require_form_action(state, claims, None, &form, "record.update").await?;
    run(
        state,
        &form,
        id,
        field,
        Reader::ConsoleUser { user, role: &role },
        None,
        cmd,
    )
    .await
}

pub async fn run(
    state: &AppState,
    form: &FormResponse,
    id: Uuid,
    field: &str,
    reader: Reader<'_>,
    binding: Option<&crate::site::BindingWrite<'_>>,
    cmd: Command,
) -> Result<Value, ApiError> {
    let slots = crate::plugins::hooks::HookSlots::reserve(state, form.workspace_id, form.project_id).await?;
    let rules = PreparedRules::prepare(state, form.workspace_id, form.project_id, &form.schema).await?;
    rules
        .scope(slots.scope(Box::pin(async {
            let user = reader.user();
            let guard = locks::begin(&state.db, form.workspace_id, locks::WsMode::Guard).await?;
            let tx = guard.tx();
            locks::guard_writer_actor(tx, user).await?;
            if let Some(site) = binding {
                site.lock(tx).await?;
            }
            if let (Some(user), Some(role)) = (user, reader.role()) {
                signature_objects::authorize_form_action(tx, form, user, role, false, "record.update").await?;
                if permissions::denied_read_field_keys_with_conn(tx, form.id, role)
                    .await?
                    .contains(field)
                {
                    return Err(unavailable());
                }
                permissions::ensure_field_write_policy_allows_with_conn(tx, form.id, role, &json!({(field):null}))
                    .await?;
            }
            locks::lock_relation_forms(tx, &[form.id]).await?;
            let live = form::find_form_with_conn(tx, form.id).await?;
            if live.archived_at.is_some() || live.schema_version != form.schema_version {
                return Err(unavailable());
            }
            PreparedRules::revalidate(tx).await?;
            let mut planned_patch = json!({(field):null});
            if let Command::Settle(outcome) = cmd
                && let Some(def) = fields(&form.schema).find(|f| f["key"] == field)
                && let Some(key) = def["payment"]
                    .get(match outcome {
                        Outcome::Success => "on_success",
                        Outcome::Failure => "on_failure",
                    })
                    .and_then(Value::as_str)
                && let Some(patch) = relation_v2::transitions::patch(&form.schema, key)?.as_object()
            {
                planned_patch
                    .as_object_mut()
                    .ok_or(ApiError::Internal)?
                    .extend(patch.clone());
            }
            let plan = relation_v2::plan_write(
                tx,
                form,
                &Reader::System,
                relation_v2::Source::Edit(id, &planned_patch),
                relation_v2::Family::Prepared(&[]),
                Some(&planned_patch),
            )
            .await?;
            locks::lock_record_rows(tx, &plan.records).await?;
            let row = form::find_record_with_lock(tx, id, "").await?;
            let owner = relation_v2::owner::definition(&form.schema)
                .and_then(|f| f["key"].as_str())
                .and_then(|k| row.values.get(k));
            if row.form_id != form.id
                || row.archived_at.is_some()
                || owner.is_none()
                || owner != relation_v2::owner::principal(&reader).as_ref()
            {
                return Err(unavailable());
            }
            if let (Some(user), Some(role)) = (user, reader.role()) {
                permissions::ensure_record_scope_allows_owner_with_conn(
                    tx,
                    form.id,
                    role,
                    user,
                    relation_v2::owner::user(&form.schema, &row.values),
                )
                .await?;
            }
            if let Some(site) = binding {
                let readable = site
                    .project_write_values(tx, id, row.values.clone(), site.caller.visitor_id, None)
                    .await?;
                if readable.get(field).is_none() {
                    return Err(unavailable());
                }
            }
            let def = fields(&form.schema)
                .find(|f| f["key"] == field && f["type"] == "payment")
                .ok_or_else(unavailable)?;
            super::validate(def, &form.schema).map_err(|_| refused("payment_configuration"))?;
            let provider = provider()?;
            let field_id = text(def, "field_id")?;
            let intent = Intent::load(tx, id, field_id).await?;
            let cfg = &def["payment"];
            let ctx = write_context(
                form,
                Some(id),
                RuleCaller::system(),
                Writer::Update,
                std::collections::BTreeSet::new(),
            );
            let (mode, patch) = match (cmd, intent.as_ref()) {
                (_, Some(intent)) if intent.status != "pending" => {
                    return Ok(intent.value());
                }
                (Command::Start, Some(intent)) => return Ok(intent.value()),
                (Command::Start, None) => {
                    create(tx, form, &row, def, &provider).await?;
                    (relation_v2::WriteMode::Update(&row.values), json!({}))
                }
                (Command::Settle(_), None) => return Err(refused("payment_not_pending")),
                (Command::Settle(outcome), Some(intent)) => {
                    if intent.expires_at <= Timestamp::now() {
                        return Err(refused("payment_not_pending"));
                    }
                    let outcome = provider.verify_callback(&intent.provider_ref, outcome)?;
                    let key = text(
                        cfg,
                        match outcome {
                            Outcome::Success => "on_success",
                            Outcome::Failure => "on_failure",
                        },
                    )?;
                    (
                        relation_v2::WriteMode::PaymentOutcome(
                            &row.values,
                            key,
                            super::Settlement {
                                field,
                                amount: &intent.amount,
                            },
                        ),
                        relation_v2::transitions::patch(&form.schema, key)?,
                    )
                }
            };
            let (out, changes) = Box::pin(relation_v2::write(
                tx,
                &Reader::System,
                form,
                &ctx,
                mode,
                &patch,
                patch.clone(),
                &std::collections::BTreeSet::new(),
            ))
            .await?;
            let values = out.values;
            relation_v2::persist_system_update(tx, state, form, id, &values, user, changes.transition_keys.as_ref())
                .await?;
            changes.apply(tx, plan, form, id, user).await?.finish(tx, state).await?;
            let payload = json!({"record_id":id,"values":values});
            form::insert_form_event_with_changes(
                tx,
                form,
                Some(id),
                "form.record.updated",
                user,
                json!({"kind":"payment"}),
                payload.clone(),
                None,
                Some(form::changed_field_keys(&row.values, &values)),
            )
            .await?;
            guard.commit().await?;
            crate::plugins::hooks::run_event_handler_hooks(
                state,
                form.workspace_id,
                form.project_id,
                form.id,
                &form.key,
                Some(id),
                "form.record.updated",
                payload,
            )
            .await;
            values.get(field).cloned().ok_or(ApiError::Internal)
        })))
        .await
}
fn unavailable() -> ApiError {
    ApiError::not_found("record not found")
}

async fn create(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    row: &RecordResponse,
    def: &Value,
    provider: &impl Provider,
) -> Result<(), ApiError> {
    let cfg = &def["payment"];
    let (machine, t) =
        transition(&form.schema, text(cfg, "on_success")?).ok_or_else(|| refused("payment_configuration"))?;
    let state = text(machine, "key")?;
    if !t["from"]
        .as_array()
        .is_some_and(|a| row.values.get(state).is_some_and(|current| a.contains(current)))
    {
        return Err(relation_v2::transitions::denied());
    }
    let field = text(def, "field_id")?;
    let amount = row
        .values
        .get(text(cfg, "amount")?)
        .ok_or_else(|| refused("payment_amount_invalid"))?;
    let id = Uuid::new_v4();
    let reference = provider.create_intent(id, amount)?;
    let seconds =
        relation_v2::transitions::seconds(text(cfg, "expires")?).ok_or_else(|| refused("payment_configuration"))?;
    // The same state-residence clock as the B3 worker. Starting late never extends a reservation.
    let inserted=tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
        "WITH deadline AS (SELECT COALESCE(MAX(created_at),$6::timestamptz) + $7::bigint * interval '1 second' AS at
          FROM form_events WHERE record_id=$2 AND event_type='form.record.transitioned' AND payload->>'field'=$8)
         INSERT INTO form_payment_intents(id,record_id,field_id,amount,provider_ref,status,expires_at)
         SELECT $1,$2,$3,$4,$5,'pending',at FROM deadline WHERE at>clock_timestamp()",
        [id.into(),row.id.into(),field.into(),amount.clone().into(),reference.into(),row.created_at.into(),seconds.into(),state.into()])).await?;
    if inserted.rows_affected() != 1 {
        return Err(refused("payment_not_pending"));
    }
    Ok(())
}
