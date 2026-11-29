//! System aggregates are source-record fields. Filtered aggregates evaluate at most 500 rows.
use super::{Refusal, derived, key};
use crate::{
    error::ApiError,
    forms::{schema::parse_field_at, types::field_type},
    routes::form::FormResponse,
};
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::Value;
use uuid::Uuid;

const MEMBERS: &str = "FROM form_record_links l JOIN form_records r ON r.id=l.source_record_id
    JOIN project_forms f ON f.id=r.form_id AND f.workspace_id=r.workspace_id AND f.project_id=r.project_id
    WHERE l.project_id=$1 AND l.target_id=$2 AND l.field_id=$3 AND f.key=$4 AND r.archived_at IS NULL AND f.archived_at IS NULL";

pub(super) fn numeric_operand(def: &Value) -> bool {
    def.get("type")
        .and_then(Value::as_str)
        .and_then(field_type)
        .is_some_and(|t| t.numeric() || t.name() == "formula")
}

pub async fn apply(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    record: Option<Uuid>,
    values: &mut Value,
    reverse: &super::ReverseDeclarations,
) -> Result<(), ApiError> {
    let formulas = form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|f| super::is_rollup(&f["formula"]))
        .collect::<Vec<_>>();
    if formulas.is_empty() {
        return Ok(());
    }
    let declarations = reverse.for_form(db, form).await?;
    for f in formulas {
        let formula = &f["formula"];
        let (source, rel) = declarations
            .iter()
            .find(|(_, r)| r.pointer("/relation/reverse/key") == formula.get("reverse"))
            .ok_or_else(|| Refusal::Configuration.error())?;
        let scope = super::relation_read_scope(db, &super::Reader::System, form, source)
            .await?
            .ok_or_else(|| Refusal::Configuration.error())?;
        if key(formula, "op")? != "rollup_count" {
            let operand = key(formula, "field")?;
            let def = scope
                .form
                .schema
                .get("fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|f| f.get("key").and_then(Value::as_str) == Some(operand))
                .ok_or_else(|| Refusal::Configuration.error())?;
            let defs;
            let def = if def.pointer("/lookup/mode").and_then(Value::as_str) == Some("snapshot") {
                defs = super::lookup_definitions(db, &scope.form).await?;
                defs.get(operand).ok_or_else(|| Refusal::Configuration.error())?
            } else {
                def
            };
            if !numeric_operand(def) {
                return Err(Refusal::Configuration.error());
            }
        }
        let result = if let Some(id) = record {
            aggregate(db, form, id, &scope, rel, formula).await?
        } else {
            Decimal::ZERO
        };
        let field = parse_field_at(f).map_err(|_| Refusal::Configuration.error())?;
        let output = field_type(&field.field_type)
            .ok_or(ApiError::Internal)?
            .formula_output(&field, formula.as_object().ok_or(ApiError::Internal)?, result)
            .map_err(|_| Refusal::DecimalInvalid.error())?;
        values
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(key(f, "key")?.to_owned(), output);
    }
    Ok(())
}

async fn aggregate(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    id: Uuid,
    scope: &super::scope::ReadScope,
    relation: &Value,
    formula: &Value,
) -> Result<Decimal, ApiError> {
    let source = &scope.form;
    let mut args = vec![
        form.project_id.into(),
        id.to_string().into(),
        key(relation, "field_id")?.into(),
        source.key.as_str().into(),
    ];
    let op = key(formula, "op")?;
    if let Some(condition) = formula.get("where") {
        let program = derived::predicate(condition)?;
        let sql = format!("SELECT r.id,r.values {MEMBERS} ORDER BY l.source_record_id LIMIT 501");
        let rows = db
            .query_all(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
            .await?;
        if rows.len() > 500 {
            return Err(Refusal::WorkLimit.error());
        }
        let mut acc: Option<Decimal> = None;
        for row in rows {
            let values: Value = row.try_get("", "values")?;
            let mut visible = values.clone();
            if !matches!(program.source().trim(), "true" | "false") {
                super::present(
                    db,
                    &super::Reader::System,
                    source,
                    row.try_get("", "id")?,
                    &mut visible,
                    &scope.denied,
                    &[],
                )
                .await?;
            }
            if !derived::matches(&program, &source.schema, &visible, None)? {
                continue;
            }
            let previous = acc.unwrap_or_default();
            if op == "rollup_count" {
                acc = Some(
                    previous
                        .checked_add(Decimal::ONE)
                        .ok_or_else(|| Refusal::DecimalOverflow.error())?,
                );
                continue;
            }
            let v = values.get(key(formula, "field")?).unwrap_or(&Value::Null);
            if v.is_null() {
                continue;
            }
            let raw = v.get("decimal").or_else(|| v.get("value")).unwrap_or(v);
            let n = if let Some(s) = raw.as_str() {
                Decimal::from_str_exact(s).map_err(|_| Refusal::DecimalOverflow.error())?
            } else {
                Decimal::from(raw.as_i64().ok_or_else(|| Refusal::DecimalInvalid.error())?)
            };
            acc = Some(match op {
                "rollup_sum" => previous
                    .checked_add(n)
                    .ok_or_else(|| Refusal::DecimalOverflow.error())?,
                "rollup_min" => acc.map_or(n, |v| v.min(n)),
                "rollup_max" => acc.map_or(n, |v| v.max(n)),
                _ => return Err(Refusal::Configuration.error()),
            });
        }
        return Ok(acc.unwrap_or_default());
    }
    let sql = if op == "rollup_count" {
        format!("SELECT count(*)::text AS result,false AS invalid {MEMBERS}")
    } else {
        let function = match op {
            "rollup_sum" => "sum",
            "rollup_min" => "min",
            "rollup_max" => "max",
            _ => return Err(Refusal::Configuration.error()),
        };
        args.push(key(formula, "field")?.into());
        format!("WITH operands AS (SELECT r.values->$5::text AS v {MEMBERS}),
            numbers AS (SELECT coalesce(v->>'decimal',v->>'value',v#>>'{{}}') AS raw FROM operands WHERE v IS NOT NULL AND v<>'null'::jsonb),
            checked AS (SELECT CASE WHEN pg_input_is_valid(raw,'numeric') THEN raw::numeric END AS num FROM numbers)
            SELECT coalesce({function}(num),0)::text AS result,coalesce(bool_or(num IS NULL),false) AS invalid FROM checked")
    };
    let row = db
        .query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
        .await?
        .ok_or(ApiError::Internal)?;
    if row.try_get("", "invalid")? {
        return Err(Refusal::DecimalInvalid.error());
    }
    Decimal::from_str_exact(&row.try_get::<String>("", "result")?).map_err(|_| Refusal::DecimalOverflow.error())
}
