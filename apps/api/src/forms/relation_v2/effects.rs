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

pub(super) async fn existing_rows(tx: &DatabaseTransaction, rows: &[Uuid]) -> Result<Vec<Uuid>, ApiError> {
    let mut sources = lines(tx, rows).await?;
    let mut locks = sources.clone();
    sources.extend_from_slice(rows);
    locks.extend(ids(tx,"SELECT DISTINCT t.id FROM form_record_links l JOIN form_records s ON s.id=l.source_record_id
        JOIN project_forms f ON f.id=s.form_id JOIN form_records t ON t.id::text=l.target_id AND t.project_id=s.project_id
        JOIN project_forms tf ON tf.id=t.form_id
        WHERE s.id=ANY($1) AND l.field_id IS NOT NULL AND EXISTS (SELECT FROM jsonb_array_elements(f.schema->'fields') d
          WHERE d->>'field_id'=l.field_id AND d ? 'effects' AND d#>>'{relation,form_key}'=tf.key) LIMIT 2001",&sources).await?);
    Ok(locks)
}

#[derive(Default, Debug)]
pub(super) struct Effects {
    deltas: BTreeMap<Uuid, BTreeMap<String, i128>>,
}

pub(super) struct Triggers<'a> {
    pub create: bool,
    pub links: &'a BTreeMap<String, BTreeSet<Uuid>>,
    pub states: &'a [String],
}

impl Effects {
    pub(super) fn is_empty(&self) -> bool {
        self.deltas.is_empty()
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
            for e in f["effects"].as_array().ok_or_else(|| Refusal::Configuration.error())? {
                let when = key(e, "when")?;
                let mut specific = None;
                let fires = match when {
                    "create" => triggers.create,
                    "link" => {
                        let trigger =
                            super::lookup::trigger(&form.schema, &json!({"via":name,"snapshot_on":"link"}))?.to_owned();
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
                let sql = "SELECT l.target_id::uuid AS id,(f.id IS NOT NULL) AS active FROM form_record_links l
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
                        ],
                    ))
                    .await?;
                let vars = sv_rules::Vars::new()
                    .with(
                        "record",
                        transitions::vars_record(&form.schema, values, &BTreeSet::new())?,
                    )
                    .with("now", json!(now));
                let delta = sv_rules::compile(key(e, "delta")?, sv_rules::Env::Computed)
                    .map_err(|_| Refusal::Configuration.error())?
                    .eval_json(&vars)
                    .map_err(|_| Refusal::Configuration.error())?
                    .as_i64()
                    .ok_or_else(|| Refusal::Configuration.error())?;
                for row in targets {
                    let id = row.try_get("", "id")?;
                    if specific.is_some_and(|ids| !ids.contains(&id)) {
                        continue;
                    }
                    if !row.try_get::<bool>("", "active")? {
                        return Err(Refusal::Configuration.error());
                    }
                    *self
                        .deltas
                        .entry(id)
                        .or_default()
                        .entry(key(e, "target_field")?.to_owned())
                        .or_default() += i128::from(delta);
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

    pub(super) async fn apply(
        self,
        tx: &DatabaseTransaction,
        actor: Option<Uuid>,
        decls: &super::ReverseDeclarations,
    ) -> Result<(), ApiError> {
        let mut parents = BTreeSet::new();
        for (id, deltas) in self.deltas {
            let row = find_record_with_lock(tx, id, "").await?;
            let form = find_form_with_conn(tx, row.form_id).await?;
            let mut patch = serde_json::Map::new();
            for (name, delta) in deltas {
                let def = transitions::fields(&form.schema)
                    .find(|f| f["key"] == name && f["type"] == "integer" && f.get("counter").is_some())
                    .ok_or_else(|| Refusal::Configuration.error())?;
                let old = row
                    .values
                    .get(&name)
                    .and_then(|v| v.get("value"))
                    .and_then(Value::as_i64)
                    .ok_or_else(|| transitions::bound(id, &name))?;
                let n = i64::try_from(i128::from(old) + delta).map_err(|_| transitions::bound(id, &name))?;
                transitions::check_bound(def, n, id)?;
                patch.insert(name, json!(n));
            }
            let ctx = write_context(&form, Some(id), RuleCaller::system(), Writer::Update, BTreeSet::new());
            let patch = Value::Object(patch);
            let (checked, changes) = crate::extensions::rules::PreparedRules::scope_form(
                form.id,
                Box::pin(super::write(
                    tx,
                    &super::Reader::System,
                    &form,
                    &ctx,
                    super::WriteMode::CounterEffect(&row.values),
                    &patch,
                    patch.clone(),
                    &BTreeSet::new(),
                )),
            )
            .await?;
            parents.extend(changes.counter_parents()?);
            super::write::store_derived(tx, &form, id, &checked.values, actor).await?;
            crate::routes::form::insert_form_event_with_changes(
                tx,
                &form,
                Some(id),
                "form.record.updated",
                actor,
                json!({"kind":"counter_effect"}),
                json!({"record_id":id,"values":checked.values}),
                None,
                Some(crate::routes::form::changed_field_keys(&row.values, &checked.values)),
            )
            .await?;
        }
        super::derived::refresh_with_declarations(tx, &parents, actor, decls).await
    }
}
