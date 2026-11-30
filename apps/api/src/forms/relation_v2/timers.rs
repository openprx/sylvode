//! Discover due states without locks. Recheck residence time and guards inside the ordered write.
use super::{Reader, WriteMode};
use crate::{
    error::ApiError,
    extensions::rules::PreparedRules,
    forms::{
        rules::external::{RuleCaller, Writer},
        validation::write_context,
    },
    locks,
    routes::form::{find_form_with_conn, find_record_with_lock, insert_form_event_with_changes},
};
use platform::{app::AppState, timestamp::Timestamp};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::json;
use uuid::Uuid;

tokio::task_local! {
    static TIMER_WRITE: ();
}

/// Whether the current transaction is the worker's system timer transition. Installed legacy
/// plugin `field_validator` hooks do not run for it (owner decision 2026-11-30), so an
/// installation can never block a timed transition or strand stock it would release. Schema
/// field rules, uniqueness, effects and receipts, computed values and parent refresh still run.
pub(super) fn timer_write() -> bool {
    TIMER_WRITE.try_with(|()| ()).is_ok()
}

/// The audit marker of a write that skipped installed plugin validators.
pub(super) const VALIDATORS_SKIPPED: &str = "skipped_for_system_timer";

struct Due {
    id: Uuid,
    form: Uuid,
    key: String,
}

async fn due(
    db: &impl ConnectionTrait,
    now: Timestamp,
    after: Option<&(Uuid, String)>,
    only: Option<&Due>,
) -> Result<Vec<Due>, ApiError> {
    let sql = "SELECT r.id,r.form_id,t->>'key' AS key FROM project_forms f
        CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d
        CROSS JOIN LATERAL jsonb_array_elements(d->'transitions') t JOIN form_records r ON true
        WHERE r.form_id=f.id AND f.archived_at IS NULL AND r.archived_at IS NULL AND t ? 'after'
        AND ($2::uuid IS NULL OR (r.id,t->>'key')>($2,$3)) AND ($4::uuid IS NULL OR (r.id=$4 AND t->>'key'=$5))
        AND t->'from' ? (r.values->>(d->>'key')) AND t->'actors' ? 'system'
        AND COALESCE((SELECT MAX(e.created_at) FROM form_events e WHERE e.record_id=r.id
            AND e.event_type='form.record.transitioned' AND e.payload->>'field'=d->>'key'),r.created_at)
            + (left(t->>'after',-1)::integer * CASE right(t->>'after',1) WHEN 's' THEN interval '1 second'
                WHEN 'm' THEN interval '1 minute' WHEN 'h' THEN interval '1 hour' WHEN 'd' THEN interval '1 day' END) <= $1
        ORDER BY r.id,key LIMIT 100";
    db.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [
            now.into(),
            after.map(|p| p.0).into(),
            after.map(|p| p.1.clone()).into(),
            only.map(|d| d.id).into(),
            only.map(|d| d.key.as_str()).into(),
        ],
    ))
    .await?
    .iter()
    .map(|r| {
        Ok(Due {
            id: r.try_get("", "id")?,
            form: r.try_get("", "form_id")?,
            key: r.try_get("", "key")?,
        })
    })
    .collect()
}

/// Visit at most 100 due transitions. Continue after refusals so a permanently guarded row
/// cannot starve a later page. Each candidate owns its transaction.
pub async fn tick(state: &AppState, now: Timestamp, cursor: &mut Option<(Uuid, String)>) -> Result<usize, ApiError> {
    let batch = due(&state.db, now, cursor.as_ref(), None).await?;
    *cursor = if batch.len() == 100 {
        batch.last().map(|d| (d.id, d.key.clone()))
    } else {
        None
    };
    let mut changed = 0_usize;
    for item in batch {
        match Box::pin(apply(state, &item, now)).await {
            Ok(true) => changed = changed.checked_add(1).ok_or(ApiError::Internal)?,
            Ok(false)
            | Err(ApiError::Coded {
                code: "transition_not_allowed",
                ..
            }) => {}
            Err(error) => tracing::warn!(record=%item.id,transition=%item.key,%error,"timed transition refused"),
        }
    }
    Ok(changed)
}

async fn apply(state: &AppState, item: &Due, now: Timestamp) -> Result<bool, ApiError> {
    let form = find_form_with_conn(&state.db, item.form).await?;
    let rules = PreparedRules::prepare(state, form.workspace_id, form.project_id, &form.schema).await?;
    let slots = crate::plugins::hooks::HookSlots::reserve(state, form.workspace_id, form.project_id).await?;
    rules
        .scope(slots.scope(TIMER_WRITE.scope(
            (),
            Box::pin(async {
                let guard = locks::begin(&state.db, form.workspace_id, locks::WsMode::Guard).await?;
                let tx = guard.tx();
                if !locks::try_timer_form(tx, form.project_id, form.id).await? {
                    return Ok(false);
                }
                if find_form_with_conn(tx, form.id).await?.schema_version != form.schema_version {
                    return Ok(false);
                }
                PreparedRules::revalidate(tx).await?;
                let patch = super::transitions::patch(&form.schema, &item.key)?;
                let plan = super::plan_write(
                    tx,
                    &form,
                    &Reader::System,
                    super::Source::Edit(item.id, &patch),
                    super::Family::Prepared(&[]),
                    Some(&patch),
                )
                .await?;
                if !locks::try_record_rows(tx, &plan.records).await? || due(tx, now, None, Some(item)).await?.is_empty()
                {
                    return Ok(false);
                }
                let row = find_record_with_lock(tx, item.id, "").await?;
                let mut ctx = write_context(
                    &form,
                    Some(item.id),
                    RuleCaller::system(),
                    Writer::Update,
                    std::collections::BTreeSet::new(),
                );
                ctx.now = now.unix_timestamp();
                let (out, changes) = Box::pin(super::write(
                    tx,
                    &Reader::System,
                    &form,
                    &ctx,
                    WriteMode::Transition(&row.values, &item.key),
                    &patch,
                    patch.clone(),
                    &std::collections::BTreeSet::new(),
                ))
                .await?;
                super::write::persist_system_update(
                    tx,
                    state,
                    &form,
                    item.id,
                    &out.values,
                    None,
                    changes.transition_keys.as_ref(),
                )
                .await?;
                changes
                    .apply(tx, plan, &form, item.id, None)
                    .await?
                    .finish(tx, state)
                    .await?;
                let payload = json!({"record_id":item.id,"values":out.values});
                insert_form_event_with_changes(
                    tx,
                    &form,
                    Some(item.id),
                    "form.record.updated",
                    None,
                    json!({"kind":"system","plugin_validators":VALIDATORS_SKIPPED}),
                    payload.clone(),
                    None,
                    Some(crate::routes::form::changed_field_keys(&row.values, &out.values)),
                )
                .await?;
                guard.commit().await?;
                crate::plugins::hooks::run_event_handler_hooks(
                    state,
                    form.workspace_id,
                    form.project_id,
                    form.id,
                    &form.key,
                    Some(item.id),
                    "form.record.updated",
                    payload,
                )
                .await;
                Ok(true)
            }),
        )))
        .await
}
