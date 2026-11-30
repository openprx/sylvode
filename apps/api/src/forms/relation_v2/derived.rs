use super::{Refusal, key};
use crate::{
    error::ApiError,
    forms::types::DefError,
    routes::form::{FormResponse, calculate_with_declarations, find_form_with_conn},
};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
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

/// Discover rollup parents from field-owned edges, including the old parent before a move.
pub async fn parent_ids(db: &impl ConnectionTrait, children: &[Uuid]) -> Result<BTreeSet<Uuid>, ApiError> {
    if children.is_empty() {
        return Ok(BTreeSet::new());
    }
    let sql = "SELECT DISTINCT p.id FROM form_record_links l JOIN form_records c ON c.id=l.source_record_id
        JOIN project_forms cf ON cf.id=c.form_id JOIN form_records p ON p.id=CASE WHEN l.field_id IS NOT NULL THEN l.target_id::uuid END AND p.project_id=c.project_id
        JOIN project_forms pf ON pf.id=p.form_id AND pf.archived_at IS NULL
        WHERE l.field_id IS NOT NULL AND l.source_record_id=ANY($1) AND p.archived_at IS NULL
        AND EXISTS (SELECT FROM jsonb_array_elements(cf.schema->'fields') rel, jsonb_array_elements(pf.schema->'fields') agg
            WHERE rel->>'field_id'=l.field_id AND rel#>>'{relation,form_key}'=pf.key
            AND rel#>>'{relation,reverse,key}'=agg#>>'{formula,reverse}' AND agg#>>'{formula,op}' LIKE 'rollup!_%' ESCAPE '!')";
    db.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        [children.to_vec().into()],
    ))
    .await?
    .iter()
    .map(|r| Ok(r.try_get("", "id")?))
    .collect()
}

/// Legacy child aggregates use the opposite link direction from field-owned rollups.
pub(super) async fn legacy_parents(db: &impl ConnectionTrait, children: &[Uuid]) -> Result<BTreeSet<Uuid>, ApiError> {
    if children.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT DISTINCT p.id FROM form_records c JOIN form_record_links l
         ON l.target_type='form_record' AND l.relation_type='parent_child' AND l.target_id=c.id::text
         JOIN form_records p ON p.id=l.source_record_id AND p.project_id=c.project_id AND p.archived_at IS NULL
         JOIN project_forms f ON f.id=p.form_id AND f.archived_at IS NULL
         WHERE c.id=ANY($1) AND EXISTS (SELECT FROM jsonb_array_elements(f.schema->'fields') d
           WHERE d#>>'{formula,op}' IN ('child_sum','child_count','child_min','child_max')
           AND lower(btrim(d#>>'{formula,relation_key}'))=l.relation_key) LIMIT 2001",
            [children.to_vec().into()],
        ))
        .await?;
    if rows.len() > 2000 {
        return Err(Refusal::WorkLimit.error());
    }
    rows.iter().map(|r| Ok(r.try_get("", "id")?)).collect()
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
    super::write::store_derived(tx, form, id, &values, actor)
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
    pub(crate) parents: BTreeSet<Uuid>,
    pub(crate) actor: Option<Uuid>,
    pub(crate) declarations: super::ReverseDeclarations,
}

impl PendingRefresh {
    pub(crate) async fn from_child(tx: &DatabaseTransaction, id: Uuid, actor: Option<Uuid>) -> Result<Self, ApiError> {
        Ok(Self {
            parents: parent_ids(tx, &[id]).await?,
            actor,
            ..Self::default()
        })
    }

    pub(crate) async fn finish(self, tx: &DatabaseTransaction) -> Result<(), ApiError> {
        for id in refresh_order(tx, &self.parents).await? {
            refresh_record(tx, id, self.actor, &self.declarations).await?;
        }
        Ok(())
    }
}

pub async fn refresh_record(
    tx: &DatabaseTransaction,
    id: Uuid,
    actor: Option<Uuid>,
    declarations: &super::ReverseDeclarations,
) -> Result<(), ApiError> {
    let Some(row) = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT form_id,values FROM form_records WHERE id=$1 AND archived_at IS NULL",
            [id.into()],
        ))
        .await?
    else {
        return Ok(());
    };
    let form = find_form_with_conn(tx, row.try_get("", "form_id")?).await?;
    refresh_one(tx, &form, id, &row.try_get("", "values")?, actor, declarations).await?;
    Ok(())
}

/// Under R, every path from a root to a dependent row is stable. Use the *last* layer
/// reaching each row: every child then precedes every parent, including overlapping roots.
pub async fn refresh_order(db: &impl ConnectionTrait, roots: &BTreeSet<Uuid>) -> Result<Vec<Uuid>, ApiError> {
    order_within(db, roots, None).await
}

/// Legacy family writers authorize and stage their direct parents separately. Include them in
/// the ordering, but keep their existing lock family for ordinary legacy-only edits.
pub async fn family_refresh_order(
    db: &impl ConnectionTrait,
    mut roots: BTreeSet<Uuid>,
    family: &[Uuid],
) -> Result<Vec<Uuid>, ApiError> {
    if roots.is_empty() && family.len() == 1 && parent_ids(db, family).await?.is_empty() {
        return Ok(family.to_vec());
    }
    let derived = roots.iter().copied().collect();
    roots.extend(family);
    let planned = ancestor_rows(db, roots.iter().copied().collect(), derived).await?;
    order_within(db, &roots, Some(&planned)).await
}

async fn order_within(
    db: &impl ConnectionTrait,
    roots: &BTreeSet<Uuid>,
    planned: Option<&[Uuid]>,
) -> Result<Vec<Uuid>, ApiError> {
    let mut layer = roots.clone();
    let mut depths = BTreeMap::new();
    for depth in 0..crate::forms::reader_context::MAX_EXPLORED_FORMS {
        if layer.is_empty() {
            break;
        }
        depths.extend(layer.iter().map(|id| (*id, depth)));
        let children = layer.into_iter().collect::<Vec<_>>();
        layer = parent_ids(db, &children).await?;
        layer.extend(legacy_parents(db, &children).await?);
        if let Some(planned) = planned {
            layer.retain(|id| planned.binary_search(id).is_ok());
        }
    }
    if !layer.is_empty() {
        return Err(Refusal::WorkLimit.error());
    }
    let mut ordered = depths.into_iter().collect::<Vec<_>>();
    ordered.sort_unstable_by_key(|&(id, depth)| (depth, id));
    Ok(ordered.into_iter().map(|(id, _)| id).collect())
}

/// Determine D keys while R and F are held, before any record is locked. Only authorized
/// proposed targets can enter the set. Existing parents are computed with system authority.
pub async fn write_rows(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    reader: &super::Reader<'_>,
    records: Vec<Uuid>,
    input: Option<&Value>,
) -> Result<Vec<Uuid>, ApiError> {
    write_rows_with_legacy(tx, form, reader, records, vec![], input).await
}

/// Claims and unique merges also refresh the legacy parents of their directly changed rows.
pub async fn write_rows_with_legacy(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    reader: &super::Reader<'_>,
    mut records: Vec<Uuid>,
    mut legacy: Vec<Uuid>,
    input: Option<&Value>,
) -> Result<Vec<Uuid>, ApiError> {
    records.extend(&legacy);
    let existing = super::effects::existing_rows(tx, &records).await?;
    records.extend(existing.lines);
    records.extend(&existing.targets);
    // Direct console edits handle their legacy parents through the authorized family writer.
    // Claims, counter effects and refreshed rollup targets use the derived writer instead.
    legacy.extend(existing.targets);
    if let Some(input) = input {
        for rel in
            super::fields(&form.schema).filter(|f| f.get("effects").is_some() || f["relation"].get("reverse").is_some())
        {
            let Some(value) = input.get(key(rel, "key")?) else {
                continue;
            };
            let added = value.get("add").unwrap_or(value);
            let items = added
                .as_array()
                .map_or_else(|| std::slice::from_ref(added), Vec::as_slice);
            if items.len() > 200 {
                // The write planner reports visibility before validating this operation.
                continue;
            }
            let ids = items
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|s| s.parse::<Uuid>().ok())
                .collect::<BTreeSet<_>>();
            if ids.is_empty() {
                continue;
            }
            let Some(scope) = super::relation_read_scope(tx, reader, form, key(&rel["relation"], "form_key")?).await?
            else {
                continue;
            };
            let effects = rel.get("effects").is_some();
            if effects
                || scope
                    .form
                    .schema
                    .get("fields")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|f| {
                        is_rollup(&f["formula"])
                            && f.pointer("/formula/reverse") == rel.pointer("/relation/reverse/key")
                    })
            {
                let rows = scope
                    .records(tx, "r.id=ANY($9)", vec![ids.into_iter().collect::<Vec<_>>().into()], "")
                    .await?;
                records.extend(rows.iter().map(|r| r.id));
                legacy.extend(rows.iter().map(|r| r.id));
            }
        }
    }
    ancestor_rows(tx, records, legacy).await
}

/// Include every rollup ancestor and each legacy ancestor that refresh may write.
async fn ancestor_rows(
    db: &impl ConnectionTrait,
    mut records: Vec<Uuid>,
    mut legacy: Vec<Uuid>,
) -> Result<Vec<Uuid>, ApiError> {
    let mut planned = records.iter().copied().collect::<BTreeSet<_>>();
    let mut expanded_legacy = legacy.iter().copied().collect::<BTreeSet<_>>();
    for _ in 0..crate::forms::reader_context::MAX_EXPLORED_FORMS {
        let mut parents = parent_ids(db, &records).await?;
        parents.extend(legacy_parents(db, &legacy).await?);
        records = parents.difference(&planned).copied().collect();
        // A parent may already have a record lock planned as a directly written row.
        // Its legacy edges still need visiting the first time refresh can reach it.
        legacy = parents.difference(&expanded_legacy).copied().collect();
        if records.is_empty() && legacy.is_empty() {
            return Ok(planned.into_iter().collect());
        }
        planned.extend(&records);
        expanded_legacy.extend(&legacy);
    }
    Err(Refusal::WorkLimit.error())
}
