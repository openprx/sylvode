//! Field-owned relation links and their caller-scoped presentation.
mod claim;
mod computed;
pub mod timers;
pub mod transitions;
pub use computed::{apply as compute_values, finish_schema_change, verify_site_outputs};
mod derived;
mod effects;
pub use effects::event as counter_event;
mod lookup;
mod members;
pub mod owner;
mod rollup;
pub mod unique;
#[cfg(test)]
pub use claim::Claims;
pub use claim::discover as plan_claims;
pub use derived::recalculate_values;
mod ancestors;
pub use ancestors::{Family, MAX_ANCESTORS, Source, WritePlan, plan_write, refresh_order};
pub use derived::{PendingRefresh, is_rollup, restore_values};
pub use lookup::lookup_definitions;
pub use lookup::reader_definitions;
pub use rollup::apply as rollup_values;
mod projection;
mod scope;
mod write;

pub use projection::{ReverseDeclarations, ReversePage, present, present_page, reverses};
pub use scope::{Reader, relation_read_scope, resolve_record, verify_filter};
pub use write::persist_system_update;
pub use write::{Changes, WriteMode, write};
pub use write::{persist_values, plan, retire};

use crate::error::ApiError;
use serde_json::Value;

pub fn fields(schema: &Value) -> impl Iterator<Item = &Value> {
    schema["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| is_relation(f))
}

pub fn is_relation(f: &Value) -> bool {
    f["type"] == "relation" && f.pointer("/relation/relation_type").and_then(Value::as_str) != Some("parent_child")
}

pub enum Refusal {
    ClaimEmpty,
    WorkLimit,
    DecimalInvalid,
    Cardinality,
    Configuration,
    NotFilterable,
    NotReadable,
    NotWritable,
    TitleTemplate,
    DecimalOverflow,
    DecimalDivideByZero,
}

impl Refusal {
    pub fn error(self) -> ApiError {
        let code = match self {
            Self::ClaimEmpty => "claim_empty",
            Self::WorkLimit => "relation_work_limit",
            Self::DecimalInvalid => "decimal_invalid",
            Self::Cardinality => "relation_cardinality",
            Self::Configuration => "relation_configuration",
            Self::NotFilterable => "relation_not_filterable",
            Self::NotReadable => "relation_not_readable",
            Self::NotWritable => "relation_not_writable",
            Self::TitleTemplate => "title_template_relation",
            Self::DecimalOverflow => "decimal_overflow",
            Self::DecimalDivideByZero => "decimal_divide_by_zero",
        };
        ApiError::Coded {
            status: i32::from(axum::http::StatusCode::UNPROCESSABLE_ENTITY.as_u16()),
            code,
            message: code.replace('_', " "),
            details: None,
        }
    }
}

fn key<'a>(obj: &'a Value, name: &str) -> Result<&'a str, ApiError> {
    obj.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Refusal::Configuration.error())
}

/// Only the four supported, schema-valid aggregate operations own their published result.
pub fn validated_rollup(field: &Value) -> bool {
    field.get("formula").is_some_and(is_rollup) && derived::check_field(field).is_ok()
}

pub fn check_field(field: &Value, schema: &Value) -> Result<(), super::types::DefError> {
    super::payments::validate(field, schema)?;
    transitions::check_field(field, schema)?;
    derived::check_field(field)?;
    computed::check_field(field)?;
    owner::check_field(field, schema)?;
    if field["type"] == "lookup" {
        let cfg = &field["lookup"];
        if cfg["via"]
            .as_str()
            .is_none_or(|name| lookup::single(schema, name).is_err())
            || lookup::trigger(schema, cfg).is_err()
        {
            return Err(super::types::DefError::invalid(
                "/lookup/via",
                "lookup requires a single relation and an unambiguous trigger",
            ));
        }
    }
    if !is_relation(field) {
        return Ok(());
    }
    let valid = |v: &Value| {
        v.as_str()
            .is_some_and(|s| super::schema::normalize_key(s).is_ok_and(|k| k == s))
    };
    let rel = &field["relation"];
    let bad = |path| super::types::DefError::invalid(path, "invalid relation configuration");
    if !valid(&rel["form_key"])
        || rel.get("relation_type").is_some()
        || rel.get("cardinality").is_some_and(|v| v != "one" && v != "many")
        || field.get("default").is_some()
        || field.get("formula").is_some()
        || ["normalize", "transform"].iter().any(|k| {
            field
                .get("rules")
                .and_then(|r| r.get(*k))
                .and_then(Value::as_array)
                .is_some_and(|s| !s.is_empty())
        })
    {
        return Err(bad("/relation"));
    }
    // Claim candidates are the caller's own rows by record owner (F7): a claim on a form without
    // an owner field could never match and would silently refuse every checkout as `claim_empty`.
    if rel.get("claim").is_some() && owner::definition(schema).is_none() {
        return Err(super::types::DefError::invalid(
            "/relation/claim",
            "a claim requires an owner field on its form",
        ));
    }
    if let Some(reverse) = rel.get("reverse") {
        if !valid(&reverse["key"])
            || !matches!(reverse["display"].as_str(), Some("list" | "table" | "timeline"))
            || reverse.get("claim").is_some()
        {
            return Err(bad("/relation/reverse"));
        }
        if let Some(sort) = reverse.get("sort") {
            sort_order(sort).ok_or_else(|| bad("/relation/reverse/sort"))?;
        }
    }
    Ok(())
}

fn sort_order(value: &Value) -> Option<(&str, bool)> {
    let (field, dir) = if let Some(s) = value.as_str() {
        s.split_once(':').unwrap_or((s, "asc"))
    } else {
        (value["field"].as_str()?, value["direction"].as_str().unwrap_or("asc"))
    };
    (super::schema::normalize_key(field).is_ok() && matches!(dir, "asc" | "desc")).then_some((field, dir == "desc"))
}

fn output_fields(schema: &Value) -> impl Iterator<Item = &Value> {
    schema["fields"].as_array().into_iter().flatten().filter(|f| {
        matches!(f["type"].as_str(), Some("lookup" | "computed" | "owner" | "payment")) || is_rollup(&f["formula"])
    })
}

pub fn check_output_input(schema: &Value, input: &Value) -> Result<(), ApiError> {
    use super::rules::{FieldError, FieldErrors, Stage};
    let mut errors = FieldErrors::default();
    for f in output_fields(schema) {
        let name = key(f, "key")?;
        if input.get(name).is_some() {
            errors.push(FieldError::new(name, key(f, "field_id")?, Stage::ReadOnly, "read_only"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.into_api_error())
    }
}
fn strip_outputs(schema: &Value, values: &mut Value) {
    if let Some(map) = values.as_object_mut() {
        for f in output_fields(schema) {
            if let Some(k) = f["key"].as_str() {
                map.remove(k);
            }
        }
    }
}
pub fn virtual_fields(schema: &Value) -> impl Iterator<Item = &Value> {
    fields(schema).chain(
        lookup::definitions(schema).filter(|f| f.pointer("/lookup/mode").and_then(Value::as_str) == Some("live")),
    )
}

/// Projection and formula plugins receive only scalar values.
pub fn strip(schema: &Value, values: &mut Value) {
    if let Some(m) = values.as_object_mut() {
        for f in virtual_fields(schema) {
            if let Some(key) = f["key"].as_str() {
                m.remove(key);
            }
        }
    }
}

/// Check the proposed form in place of its previous schema while holding the project relation fence.
pub async fn check_reverse_keys(
    tx: &sea_orm::DatabaseTransaction,
    project: uuid::Uuid,
    form: uuid::Uuid,
    key: &str,
    schema: &Value,
) -> Result<(), ApiError> {
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    // Owned scope (console policy or site visitor read) compares the owner field: removing it
    // would hide every record from those readers, so the save is refused instead.
    if owner::definition(schema).is_none()
        && tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM form_permissions WHERE form_id=$1 AND policy->>'record_scope' IN ('own','owned','created_by_me')
                 UNION ALL SELECT 1 FROM site_bindings WHERE form_id=$1 AND projection#>>'{visitor,read,scope}'='own'
                 LIMIT 1",
                [form.into()],
            ))
            .await?
            .is_some()
    {
        return Err(ApiError::bad_request_coded(
            "owner_field_required",
            "owned record scope requires an owner field on the form",
        ));
    }
    let project_fields = "WITH forms AS (
        SELECT key, schema, false AS proposed FROM project_forms
        WHERE project_id=$1 AND archived_at IS NULL AND id<>$2
        UNION ALL SELECT $3::text,$4::jsonb,true
    ), fields AS (
        SELECT key AS form_key, proposed, d FROM forms CROSS JOIN LATERAL jsonb_array_elements(schema->'fields') d
    )";
    let sql = format!(
        "{project_fields}, names AS (
        SELECT form_key, d->>'key' AS name, proposed, false AS is_reverse FROM fields
        UNION ALL
        SELECT d#>>'{{relation,form_key}}', d#>>'{{relation,reverse,key}}', proposed, true FROM fields
        WHERE d->>'type'='relation' AND d#>>'{{relation,relation_type}}' IS DISTINCT FROM 'parent_child'
          AND d#>>'{{relation,reverse,key}}' IS NOT NULL
    ) SELECT form_key,name,proposed,is_reverse FROM names
      WHERE form_key IN (SELECT form_key FROM names WHERE is_reverse) AND name IS NOT NULL"
    );
    let rows = tx
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [project.into(), form.into(), key.into(), schema.clone().into()],
        ))
        .await?;
    // Stored schemas retain the original spelling. Site projection uses the parser's key.
    let mut names = std::collections::BTreeMap::new();
    for row in rows {
        let target: String = row.try_get("", "form_key")?;
        let raw: String = row.try_get("", "name")?;
        let name = super::schema::normalize_key(&raw).map_err(ApiError::BadRequest)?;
        let proposed: bool = row.try_get("", "proposed")?;
        let reverse: bool = row.try_get("", "is_reverse")?;
        let (seen, had_proposed, had_reverse) = names.entry((target, name)).or_insert((false, false, false));
        if *seen && (proposed || *had_proposed) && (reverse || *had_reverse) {
            return Err(Refusal::Configuration.error());
        }
        *seen = true;
        *had_proposed |= proposed;
        *had_reverse |= reverse;
    }
    // Check existing targets when either endpoint changes. Form packages may declare the
    // source first, so an absent target is checked when its form is created.
    let effects = format!(
        "{project_fields} SELECT 1 FROM fields rel JOIN forms target ON target.key=rel.d#>>'{{relation,form_key}}'
        CROSS JOIN LATERAL jsonb_array_elements(rel.d->'effects') e
        WHERE (rel.proposed OR target.proposed) AND NOT EXISTS (SELECT FROM fields counter
            WHERE counter.form_key=target.key AND counter.d->>'key'=e->>'target_field'
              AND counter.d->>'type'='integer' AND counter.d ? 'counter') LIMIT 1"
    );
    if tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            effects,
            [project.into(), form.into(), key.into(), schema.clone().into()],
        ))
        .await?
        .is_some()
    {
        return Err(Refusal::Configuration.error());
    }
    // Validate both ends on a schema edit. A form may be declared before its reverse.
    let operands = format!("{project_fields}
        SELECT operand.d AS operand FROM fields agg JOIN fields rel
          ON rel.d#>>'{{relation,form_key}}'=agg.form_key AND rel.d#>>'{{relation,reverse,key}}'=agg.d#>>'{{formula,reverse}}'
          AND rel.d->>'type'='relation' AND rel.d#>>'{{relation,relation_type}}' IS DISTINCT FROM 'parent_child'
        LEFT JOIN fields operand ON operand.form_key=rel.form_key AND operand.d->>'key'=agg.d#>>'{{formula,field}}'
        WHERE (agg.proposed OR rel.proposed) AND agg.d#>>'{{formula,op}}' IN ('rollup_sum','rollup_min','rollup_max')");
    for row in tx
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            operands,
            [project.into(), form.into(), key.into(), schema.clone().into()],
        ))
        .await?
    {
        let operand: Option<Value> = row.try_get("", "operand")?;
        if !operand.as_ref().is_some_and(|def| {
            rollup::numeric_operand(def)
                || (def.get("type").and_then(Value::as_str) == Some("lookup")
                    && def.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot"))
        }) {
            return Err(Refusal::Configuration.error());
        }
    }
    Ok(())
}
