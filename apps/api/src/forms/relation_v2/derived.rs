use super::{Refusal, key};
use crate::{
    error::ApiError,
    forms::types::DefError,
    routes::form::{FormResponse, calculate_with_declarations, find_form_with_conn},
};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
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

async fn refresh_one(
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

/// A newly active child contributes to its parents even if its own values stay equal.
pub async fn refresh_archive_change(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    record: &crate::routes::form::RecordResponse,
    restoring: bool,
    actor: Option<Uuid>,
) -> Result<String, ApiError> {
    let declarations = super::ReverseDeclarations::default();
    let changed_title = if restoring {
        refresh_one(tx, form, record.id, &record.values, actor, &declarations).await?
    } else {
        None
    };
    let parents = parent_ids(tx, &[record.id]).await?;
    refresh_with_declarations(tx, &parents, actor, &declarations).await?;
    Ok(changed_title.unwrap_or_else(|| record.title.clone()))
}

pub async fn refresh_parents(
    tx: &DatabaseTransaction,
    parents: &BTreeSet<Uuid>,
    actor: Option<Uuid>,
) -> Result<(), ApiError> {
    refresh_with_declarations(tx, parents, actor, &super::ReverseDeclarations::default()).await
}

pub(super) async fn refresh_with_declarations(
    tx: &DatabaseTransaction,
    parents: &BTreeSet<Uuid>,
    actor: Option<Uuid>,
    declarations: &super::ReverseDeclarations,
) -> Result<(), ApiError> {
    let mut pending = parents.clone();
    for _ in 0..crate::forms::reader_context::MAX_EXPLORED_FORMS {
        if pending.is_empty() {
            return Ok(());
        }
        let mut changed = Vec::new();
        for id in pending {
            let Some(row) = tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT form_id,values FROM form_records WHERE id=$1 AND archived_at IS NULL",
                    [id.into()],
                ))
                .await?
            else {
                continue;
            };
            let form = find_form_with_conn(tx, row.try_get("", "form_id")?).await?;
            let old: Value = row.try_get("", "values")?;
            if refresh_one(tx, &form, id, &old, actor, declarations).await?.is_some() {
                changed.push(id);
            }
        }
        pending = parent_ids(tx, &changed).await?;
        pending.extend(legacy_parents(tx, &changed).await?);
    }
    if pending.is_empty() {
        Ok(())
    } else {
        Err(Refusal::WorkLimit.error())
    }
}

/// Determine D keys while R and F are held, before any record is locked. Only authorized
/// proposed targets can enter the set. Existing parents are computed with system authority.
pub async fn write_rows(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    reader: &super::Reader<'_>,
    mut records: Vec<Uuid>,
    input: Option<&Value>,
) -> Result<Vec<Uuid>, ApiError> {
    let existing = super::effects::existing_rows(tx, &records).await?;
    records.extend(existing.lines);
    records.extend(&existing.targets);
    // Only counter rows changed by effects (and the parents refresh recalculates) reach legacy
    // `child_*` parents here. The written record keeps the legacy aggregate path it had before
    // (its own parent family), so an ordinary write never inherits this planner's ancestor limit.
    let mut legacy: Vec<Uuid> = existing.targets;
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
                if effects {
                    legacy.extend(rows.iter().map(|r| r.id));
                }
            }
        }
    }
    ancestor_rows(tx, records, legacy).await
}

/// Include every rollup ancestor and each legacy ancestor that refresh may write.
pub async fn ancestor_rows(
    db: &impl ConnectionTrait,
    mut records: Vec<Uuid>,
    mut legacy: Vec<Uuid>,
) -> Result<Vec<Uuid>, ApiError> {
    let mut planned = records.iter().copied().collect::<BTreeSet<_>>();
    let mut expanded_legacy = legacy.iter().copied().collect::<BTreeSet<_>>();
    for _ in 0..crate::forms::reader_context::MAX_EXPLORED_FORMS {
        // Refresh follows legacy parents only from rows it recalculates (rollup parents and
        // counter targets), never from the written record itself; plan exactly those.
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
