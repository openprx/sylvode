//! Plan stock rows under the relation fence, then apply field effects after source persistence.
use super::{Refusal, key, transitions};
use crate::{
    error::ApiError,
    forms::{
        rules::external::{RuleCaller, Writer},
        validation::write_context,
    },
    routes::form::{FormResponse, find_form_with_conn, find_record_with_lock},
};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

async fn ids(db: &impl ConnectionTrait, sql: &str, rows: &[Uuid]) -> Result<Vec<Uuid>, ApiError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [rows.to_vec().into()],
        ))
        .await?;
    if rows.len() > 2000 {
        return Err(Refusal::WorkLimit.error());
    }
    rows.iter().map(|r| Ok(r.try_get("", "id")?)).collect()
}

// Only the claim edge transfers an order's state change to its lines.
async fn lines(db: &impl ConnectionTrait, parents: &[Uuid]) -> Result<Vec<Uuid>, ApiError> {
    ids(db,"SELECT DISTINCT s.id FROM form_record_links l JOIN form_records s ON s.id=l.source_record_id
        JOIN project_forms f ON f.id=s.form_id JOIN form_records p ON p.id::text=l.target_id AND p.project_id=s.project_id
        JOIN project_forms pf ON pf.id=p.form_id
        WHERE p.id=ANY($1) AND s.archived_at IS NULL AND f.archived_at IS NULL AND l.field_id IS NOT NULL
        AND EXISTS (SELECT FROM jsonb_array_elements(f.schema->'fields') d WHERE d->>'field_id'=l.field_id
            AND d#>>'{relation,form_key}'=pf.key AND d#>'{relation,claim}' IS NOT NULL)
        AND EXISTS (SELECT FROM jsonb_array_elements(f.schema->'fields') d WHERE d ? 'effects') LIMIT 2001",parents).await
}

/// Claim lines that carry effects and the counter rows this write can change (`targets`).
pub(super) struct ExistingRows {
    pub lines: Vec<Uuid>,
    pub targets: BTreeMap<(Uuid, Uuid), BTreeSet<String>>,
}

pub(super) async fn existing_rows(
    tx: &DatabaseTransaction,
    subjects: &[Uuid],
    states: &[String],
    linked: &[String],
    claiming: bool,
) -> Result<ExistingRows, ApiError> {
    let lines = if states.is_empty() {
        Vec::new()
    } else {
        lines(tx, subjects).await?
    };
    let mut sources = lines.clone();
    sources.extend_from_slice(subjects);
    let sql="SELECT DISTINCT t.id,t.form_id,lower(btrim(e->>'target_field')) AS field FROM form_record_links l
        JOIN form_records s ON s.id=l.source_record_id JOIN project_forms f ON f.id=s.form_id
        JOIN form_records t ON t.id::text=l.target_id AND t.project_id=s.project_id JOIN project_forms tf ON tf.id=t.form_id
        CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d CROSS JOIN LATERAL jsonb_array_elements(d->'effects') e
        WHERE s.id=ANY($1) AND l.field_id=d->>'field_id' AND d#>>'{relation,form_key}'=tf.key
        AND ((e->>'when' LIKE 'state:%' AND substring(e->>'when' from 7)=ANY($2))
          OR (e->>'when'='link' AND s.id=ANY($3) AND ($4 OR l.field_id=ANY($5))))
        UNION SELECT t.id,t.form_id,d->>'key' FROM form_counter_applications a
        JOIN form_records t ON t.id=a.target_id JOIN project_forms f ON f.id=t.form_id
        CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d
        WHERE a.subject_id=ANY($3) AND NOT a.reversed AND a.reverse_states && $2 AND d->>'field_id'=a.target_field_id LIMIT 2001";
    let rows = tx
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [
                sources.into(),
                states.to_vec().into(),
                subjects.to_vec().into(),
                claiming.into(),
                linked.to_vec().into(),
            ],
        ))
        .await?;
    if rows.len() > super::MAX_ANCESTORS {
        return Err(Refusal::WorkLimit.error());
    }
    let mut targets = BTreeMap::new();
    for row in rows {
        targets
            .entry((row.try_get("", "id")?, row.try_get("", "form_id")?))
            .or_insert_with(BTreeSet::new)
            .insert(row.try_get("", "field")?);
    }
    Ok(ExistingRows { lines, targets })
}

#[derive(Default, Debug)]
pub(super) struct Effects {
    deltas: BTreeMap<Uuid, BTreeMap<String, i128>>,
}

pub(super) struct Triggers<'a> {
    pub subject: Uuid,
    pub create: bool,
    pub links: &'a BTreeMap<String, BTreeSet<Uuid>>,
    pub states: &'a [String],
}

impl Effects {
    pub(super) fn is_empty(&self) -> bool {
        self.deltas.is_empty()
    }

    fn add(&mut self, target: Uuid, field: String, delta: i128) -> Result<(), ApiError> {
        let total = self.deltas.entry(target).or_default().entry(field).or_default();
        *total = total.checked_add(delta).ok_or(ApiError::Internal)?;
        Ok(())
    }

    pub(super) async fn reverse(
        &mut self,
        tx: &DatabaseTransaction,
        subject: Uuid,
        states: &[String],
    ) -> Result<(), ApiError> {
        if states.is_empty() {
            return Ok(());
        }
        let rows = tx.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE form_counter_applications SET reversed=true WHERE id IN
                (SELECT id FROM form_counter_applications WHERE subject_id=$1 AND NOT reversed AND reverse_states && $2 LIMIT 2001)
             AND NOT reversed RETURNING target_id,target_field_id,delta", [subject.into(),states.to_vec().into()])).await?;
        if rows.len() > 2000 {
            return Err(Refusal::WorkLimit.error());
        }
        for row in rows {
            let delta: i64 = row.try_get("", "delta")?;
            self.add(
                row.try_get("", "target_id")?,
                row.try_get("", "target_field_id")?,
                -i128::from(delta),
            )?;
        }
        Ok(())
    }

    pub(super) async fn collect(
        &mut self,
        tx: &DatabaseTransaction,
        form: &FormResponse,
        source: Uuid,
        values: &Value,
        triggers: Triggers<'_>,
        now: i64,
    ) -> Result<(), ApiError> {
        for f in super::fields(&form.schema).filter(|f| f.get("effects").is_some()) {
            let name = key(f, "key")?;
            let definitions = f["effects"].as_array().ok_or_else(|| Refusal::Configuration.error())?;
            for (index, e) in definitions.iter().enumerate() {
                let when = key(e, "when")?;
                let mut specific = None;
                let mut subject = triggers.subject;
                let fires = match when {
                    "create" => triggers.create,
                    "link" => {
                        let trigger =
                            super::lookup::trigger(&form.schema, &json!({"via":name,"snapshot_on":"link"}))?.to_owned();
                        if super::fields(&form.schema)
                            .any(|d| d["key"] == trigger && d["relation"].get("claim").is_some())
                            && let Some(parent) = triggers.links.get(&trigger).and_then(BTreeSet::first)
                        {
                            subject = *parent;
                        }
                        if trigger == name {
                            specific = triggers.links.get(name);
                        }
                        triggers.links.contains_key(&trigger)
                    }
                    _ => when
                        .strip_prefix("state:")
                        .is_some_and(|s| triggers.states.iter().any(|v| v == s)),
                };
                if !fires {
                    continue;
                }
                let program = compile_delta(e)?;
                let target_field = key(e, "target_field")?;
                let Some(reverse_states) = reverse_states(definitions, index, e, &program)? else {
                    continue;
                };
                let sql = "SELECT l.target_id::uuid AS id, (SELECT d->>'field_id' FROM jsonb_array_elements(f.schema->'fields') d
                    WHERE lower(btrim(d->>'key'))=lower(btrim($4)) AND d->>'type'='integer' AND d ? 'counter') AS counter_id FROM form_record_links l
                    LEFT JOIN form_records t ON t.id::text=l.target_id AND t.project_id=l.project_id AND t.archived_at IS NULL
                    LEFT JOIN project_forms f ON f.id=t.form_id AND f.key=$3 AND f.archived_at IS NULL
                    WHERE l.source_record_id=$1 AND l.field_id=$2";
                let targets = tx
                    .query_all(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        sql,
                        [
                            source.into(),
                            key(f, "field_id")?.into(),
                            key(&f["relation"], "form_key")?.into(),
                            target_field.into(),
                        ],
                    ))
                    .await?;
                let vars = sv_rules::Vars::new()
                    .with(
                        "record",
                        transitions::vars_record(&form.schema, values, &BTreeSet::new())?,
                    )
                    .with("now", json!(now));
                let delta = program
                    .eval_json(&vars)
                    .map_err(|_| Refusal::Configuration.error())?
                    .as_i64()
                    .ok_or_else(|| Refusal::Configuration.error())?;
                for row in targets {
                    let id = row.try_get("", "id")?;
                    if specific.is_some_and(|ids| !ids.contains(&id)) {
                        continue;
                    }
                    let counter = row
                        .try_get::<Option<String>>("", "counter_id")?
                        .ok_or_else(|| Refusal::Configuration.error())?;
                    tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
                        "INSERT INTO form_counter_applications(subject_id,source_id,relation_field_id,target_id,target_field_id,delta,reverse_states)
                            VALUES($1,$2,$3,$4,$5,$6,$7)",
                        [subject.into(),source.into(),key(f,"field_id")?.into(),id.into(),counter.as_str().into(),delta.into(),reverse_states.clone().into()])).await?;
                    self.add(id, counter, i128::from(delta))?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn collect_lines(
        &mut self,
        tx: &DatabaseTransaction,
        order: Uuid,
        states: &[String],
        now: i64,
    ) -> Result<(), ApiError> {
        if states.is_empty() {
            return Ok(());
        }
        for id in lines(tx, &[order]).await? {
            let row = find_record_with_lock(tx, id, "").await?;
            let form = find_form_with_conn(tx, row.form_id).await?;
            self.collect(
                tx,
                &form,
                id,
                &row.values,
                Triggers {
                    subject: order,
                    create: false,
                    links: &BTreeMap::new(),
                    states,
                },
                now,
            )
            .await?;
        }
        Ok(())
    }

    pub(super) fn targets(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.deltas.keys().copied()
    }

    pub(super) async fn values(
        &mut self,
        tx: &DatabaseTransaction,
        form: &FormResponse,
        row: &crate::routes::form::RecordResponse,
    ) -> Result<Option<Value>, ApiError> {
        let id = row.id;
        let Some(deltas) = self.deltas.remove(&id) else {
            return Ok(None);
        };
        let mut patch = serde_json::Map::new();
        for (field_id, delta) in deltas {
            let def = transitions::fields(&form.schema)
                .find(|f| f["field_id"] == field_id && f["type"] == "integer" && f.get("counter").is_some())
                .ok_or_else(|| Refusal::Configuration.error())?;
            let name = key(def, "key")?;
            let old = row
                .values
                .get(name)
                .and_then(|v| v.get("value"))
                .and_then(Value::as_i64)
                .ok_or_else(|| transitions::bound(id, name))?;
            let n = i64::try_from(
                i128::from(old)
                    .checked_add(delta)
                    .ok_or_else(|| transitions::bound(id, name))?,
            )
            .map_err(|_| transitions::bound(id, name))?;
            transitions::check_bound(def, n, id)?;
            patch.insert(name.to_owned(), json!(n));
        }
        let ctx = write_context(form, Some(id), RuleCaller::system(), Writer::Update, BTreeSet::new());
        let patch = Value::Object(patch);
        let (checked, changes) = crate::extensions::rules::PreparedRules::scope_form(
            form.id,
            Box::pin(super::write(
                tx,
                &super::Reader::System,
                form,
                &ctx,
                super::WriteMode::CounterEffect(&row.values),
                &patch,
                patch.clone(),
                &BTreeSet::new(),
            )),
        )
        .await?;
        changes.check_scalar_effect()?;
        Ok(Some(checked.values))
    }
}

pub async fn event(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    row: &crate::routes::form::RecordResponse,
    values: &Value,
    actor: Option<Uuid>,
) -> Result<(), ApiError> {
    crate::routes::form::insert_form_event_with_changes(
        tx,
        form,
        Some(row.id),
        "form.record.updated",
        actor,
        if super::timers::timer_write() {
            json!({"kind":"counter_effect","plugin_validators":super::timers::VALIDATORS_SKIPPED})
        } else {
            json!({"kind":"counter_effect"})
        },
        json!({"record_id":row.id,"values":values}),
        None,
        Some(crate::routes::form::changed_field_keys(&row.values, values)),
    )
    .await?;
    Ok(())
}

/// Field keys compare under the form-key normalization everywhere (trimmed, ASCII lowercase).
pub(super) fn canonical(name: Option<&Value>) -> Option<String> {
    name.and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase())
}

fn compile_delta(effect: &Value) -> Result<sv_rules::Program, ApiError> {
    sv_rules::compile(key(effect, "delta")?, sv_rules::Env::Computed).map_err(|_| Refusal::Configuration.error())
}

// A state declaration opposite to a create/link delta is a reversal. When both
// declarations use state triggers, the first declares the application. Capturing
// all its reverse states here lets cancellation work after a claim line moves.
fn reverse_states(
    definitions: &[Value],
    index: usize,
    effect: &Value,
    program: &sv_rules::Program,
) -> Result<Option<Vec<String>>, ApiError> {
    let when = key(effect, "when")?;
    let mut states = Vec::new();
    for (other_index, other) in definitions.iter().enumerate() {
        let trigger = key(other, "when")?;
        if trigger == when
            || canonical(other.get("target_field")) != canonical(effect.get("target_field"))
            || !program.opposite_delta(&compile_delta(other)?)
        {
            continue;
        }
        if when.starts_with("state:") && (!trigger.starts_with("state:") || other_index < index) {
            return Ok(None);
        }
        if let Some(state) = trigger.strip_prefix("state:") {
            states.push(state.to_owned());
        }
    }
    Ok(Some(states))
}
