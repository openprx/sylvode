use super::{Refusal, key};
use crate::{
    error::ApiError,
    forms::types::DefError,
    routes::form::{FormResponse, calculate_with_declarations, find_form_with_conn},
};
use sea_orm::DatabaseTransaction;
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn is_rollup(formula: &Value) -> bool {
    formula["op"].as_str().is_some_and(|op| op.starts_with("rollup_"))
}

pub(super) fn check_field(field: &Value) -> Result<(), DefError> {
    let valid = |v: &Value| {
        v.as_str()
            .is_some_and(|s| crate::forms::schema::normalize_key(s).is_ok_and(|k| k == s))
    };
    let bad = |path| DefError::invalid(path, "invalid relation field configuration");
    let rel = &field["relation"];
    if let Some(c) = rel.get("claim") {
        let bounds = c["min"]
            .as_u64()
            .zip(c["max"].as_u64())
            .is_some_and(|(min, max)| min <= max && (1..=200).contains(&max));
        if !super::is_relation(field)
            || rel["reverse"].is_null()
            || rel["cardinality"] == "many"
            || !valid(&c["form_key"])
            || c["scope"] != "own"
            || !bounds
            || predicate(&c["match"]).is_err()
        {
            return Err(bad("/relation/claim"));
        }
    }
    if field["type"] == "lookup" {
        let l = &field["lookup"];
        if !valid(&l["via"])
            || !valid(&l["field"])
            || !matches!(l["mode"].as_str(), Some("live" | "snapshot"))
            || (l["mode"] == "snapshot" && !matches!(l["snapshot_on"].as_str(), Some("create" | "link")))
            || l.get("link_via").is_some_and(|v| !valid(v))
            || field.get("default").is_some()
            || field.get("formula").is_some()
        {
            return Err(bad("/lookup"));
        }
    }
    let f = &field["formula"];
    if is_rollup(f)
        && (field["type"] != "formula"
            || !matches!(
                f["op"].as_str(),
                Some("rollup_sum" | "rollup_count" | "rollup_min" | "rollup_max")
            )
            || !valid(&f["reverse"])
            || (f["op"] != "rollup_count" && !valid(&f["field"]))
            || f.get("where").is_some_and(|w| predicate(w).is_err()))
    {
        return Err(bad("/formula"));
    }
    Ok(())
}

pub(super) fn predicate(value: &Value) -> Result<sv_rules::Program, ApiError> {
    sv_rules::compile(value.as_str().unwrap_or_default(), sv_rules::Env::FieldRule)
        .map_err(|_| Refusal::Configuration.error())
}
pub(super) fn matches(
    program: &sv_rules::Program,
    schema: &Value,
    values: &Value,
    readable: Option<&BTreeSet<String>>,
) -> Result<bool, ApiError> {
    let mut record = serde_json::Map::new();
    for f in schema["fields"].as_array().into_iter().flatten() {
        let k = key(f, "key")?;
        if readable.is_some_and(|keys| !keys.contains(k)) {
            continue;
        }
        let v = values.get(k).unwrap_or(&Value::Null);
        record.insert(
            k.to_owned(),
            v.get("decimal").or_else(|| v.get("value")).unwrap_or(v).clone(),
        );
    }
    program
        .eval_bool(&sv_rules::Vars::new().with("record", Value::Object(record)).with(
            "now",
            serde_json::json!(crate::forms::rules::WriteContext::now_seconds()),
        ))
        .map_err(|_| Refusal::Configuration.error())
}

pub async fn recalculate_values(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    id: Uuid,
    old: &Value,
    declarations: &super::ReverseDeclarations,
) -> Result<Value, ApiError> {
    use crate::forms::{
        rules::external::{RuleCaller, Writer},
        validation::{validate_recalculated, write_context},
    };
    let calculated = calculate_with_declarations(tx, form, Some(id), None, old.clone(), declarations).await?;
    let ctx = write_context(
        form,
        Some(id),
        RuleCaller::system(),
        Writer::Recalculate,
        BTreeSet::new(),
    );
    // A parent runs its own prepared rule set, not the one of the record whose edit reached it.
    let validated = crate::extensions::rules::PreparedRules::scope_form(
        form.id,
        validate_recalculated(tx, form, &ctx, calculated, old),
    )
    .await?;
    Ok(validated.values)
}

pub(super) async fn refresh_one(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    id: Uuid,
    old: &Value,
    actor: Option<Uuid>,
    declarations: &super::ReverseDeclarations,
) -> Result<Option<String>, ApiError> {
    let values = recalculate_values(tx, form, id, old, declarations).await?;
    if &values == old {
        super::unique::enforce(tx, form, id, &values).await?;
        return Ok(None);
    }
    super::write::store_derived(tx, form, id, &values, actor, None)
        .await
        .map(Some)
}

/// Restore the row's own values before refreshing its family in dependency order.
pub async fn restore_values(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record: &crate::routes::form::RecordResponse,
    actor: Option<Uuid>,
) -> Result<String, ApiError> {
    Ok(refresh_one(
        tx,
        form,
        record.id,
        &record.values,
        actor,
        &super::ReverseDeclarations::default(),
    )
    .await?
    .unwrap_or_else(|| record.title.clone()))
}

#[derive(Default)]
pub struct PendingRefresh {
    pub(crate) order: Vec<Uuid>,
    pub(crate) actor: Option<Uuid>,
    declarations: super::ReverseDeclarations,
    effects: super::effects::Effects,
}

impl PendingRefresh {
    pub(crate) fn from_plan(plan: super::WritePlan, actor: Option<Uuid>) -> Result<Self, ApiError> {
        Self::new(
            plan,
            super::effects::Effects::default(),
            super::ReverseDeclarations::default(),
            actor,
        )
    }

    pub(super) fn new(
        plan: super::WritePlan,
        effects: super::effects::Effects,
        declarations: super::ReverseDeclarations,
        actor: Option<Uuid>,
    ) -> Result<Self, ApiError> {
        if effects.targets().any(|id| plan.records.binary_search(&id).is_err()) {
            return Err(ApiError::VersionConflict("record_version_conflict"));
        }
        Ok(Self {
            order: plan.refreshes(effects.targets()),
            actor,
            declarations,
            effects,
        })
    }

    pub(crate) async fn counter_values(
        &mut self,
        tx: &DatabaseTransaction,
        form: &FormResponse,
        row: &crate::routes::form::RecordResponse,
    ) -> Result<Option<Value>, ApiError> {
        self.effects.values(tx, form, row).await
    }

    pub(crate) async fn refresh(
        &mut self,
        tx: &DatabaseTransaction,
        state: &platform::app::AppState,
        id: Uuid,
    ) -> Result<(), ApiError> {
        let row = crate::routes::form::find_record_with_lock(tx, id, "").await?;
        let form = find_form_with_conn(tx, row.form_id).await?;
        crate::extensions::rules::PreparedRules::check_related_schema(&form)?;
        if let Some(values) = self.counter_values(tx, &form, &row).await? {
            super::write::persist_system_update(tx, state, &form, id, &values, self.actor, None).await?;
            super::effects::event(tx, &form, &row, &values, self.actor).await?;
        } else if row.archived_at.is_none() {
            refresh_one(tx, &form, id, &row.values, self.actor, &self.declarations).await?;
        }
        Ok(())
    }

    pub(crate) async fn finish(
        mut self,
        tx: &DatabaseTransaction,
        state: &platform::app::AppState,
    ) -> Result<(), ApiError> {
        for id in std::mem::take(&mut self.order) {
            self.refresh(tx, state, id).await?;
        }
        Ok(())
    }
}
