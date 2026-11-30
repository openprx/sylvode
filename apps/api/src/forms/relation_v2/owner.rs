//! A principal is assigned only once, after the caller's relation operations are authorized.
use super::{Reader, key};
use crate::{error::ApiError, forms::types::DefError, routes::form::FormResponse};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn definition(schema: &Value) -> Option<&Value> {
    schema["fields"].as_array()?.iter().find(|f| f["type"] == "owner")
}

pub(super) fn check_field(f: &Value, schema: &Value) -> Result<(), DefError> {
    if f["type"] != "owner" {
        return Ok(());
    }
    let bad = |path| DefError::invalid(path, "invalid owner definition");
    if schema["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["type"] == "owner")
        .count()
        != 1
        || ["default", "formula", "conditional"]
            .iter()
            .any(|k| f.get(*k).is_some())
    {
        return Err(bad("/type"));
    }
    if let Some(inherit) = f.get("inherit")
        && inherit
            .as_str()
            .is_none_or(|s| super::lookup::single(schema, s).is_err())
    {
        return Err(bad("/inherit"));
    }
    if let Some(can) = f.get("owner_can") {
        let map = can.as_object().ok_or_else(|| bad("/owner_can"))?;
        for (action, v) in map {
            let valid = match action.as_str() {
                "read" => v.is_boolean(),
                "update" | "delete" => {
                    v.is_boolean()
                        || v.as_str()
                            .is_some_and(|s| sv_rules::compile(s, sv_rules::Env::Computed).is_ok())
                }
                "transitions" => v
                    .as_array()
                    .is_some_and(|a| a.iter().all(|k| k.as_str().is_some_and(|s| !s.is_empty()))),
                _ => false,
            };
            if !valid {
                return Err(bad("/owner_can"));
            }
        }
    }
    Ok(())
}

pub fn principal(reader: &Reader<'_>) -> Option<Value> {
    match reader {
        Reader::SiteVisitor { visitor: Some(id), .. } => Some(json!({"kind":"site_visitor","id":id})),
        // A bot writes as its own user account, so owned scope and claims treat it as that user.
        Reader::ConsoleUser { user, .. }
        | Reader::Plugin { user, .. }
        | Reader::SiteOperator { user, .. }
        | Reader::Bot { id: user, .. } => Some(json!({"kind":"user","id":user})),
        _ => None,
    }
}

pub(super) fn unavailable() -> ApiError {
    ApiError::Coded {
        status: 422,
        code: "owner_unavailable",
        message: "owner is unavailable".into(),
        details: None,
    }
}

pub(super) async fn assign(
    tx: &DatabaseTransaction,
    reader: &Reader<'_>,
    form: &FormResponse,
    id: Uuid,
    prior: Option<&Value>,
    values: &mut Value,
) -> Result<(), ApiError> {
    let Some(field) = definition(&form.schema) else {
        return Ok(());
    };
    let name = key(field, "key")?;
    let owner = if let Some(via) = field.get("inherit") {
        let relation = super::lookup::single(&form.schema, via.as_str().ok_or_else(unavailable)?)?;
        let sql = "SELECT r.owner_principal FROM form_record_links l JOIN form_records r
            ON r.id::text=l.target_id AND r.project_id=l.project_id
            WHERE l.source_record_id=$1 AND l.field_id=$2 AND r.archived_at IS NULL";
        let row = tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                [id.into(), key(relation, "field_id")?.into()],
            ))
            .await?
            .ok_or_else(unavailable)?;
        row.try_get::<Option<Value>>("", "owner_principal")?
            .ok_or_else(unavailable)?
    } else if prior.is_some() {
        return Ok(());
    } else {
        principal(reader).ok_or_else(unavailable)?
    };
    if let Some(previous) = prior {
        return if previous.get(name) == Some(&owner) {
            Ok(())
        } else {
            Err(unavailable())
        };
    }
    values
        .as_object_mut()
        .ok_or(ApiError::Internal)?
        .insert(name.to_owned(), owner.clone());
    // A private row may be read by a claim/snapshot before the final values are persisted.
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT set_config('sv.assign_owner',$1,true)",
        [id.to_string().into()],
    ))
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE form_records SET values=jsonb_set(values,ARRAY[$2::text],$3) WHERE id=$1",
        [id.into(), name.into(), owner.into()],
    ))
    .await?;
    tx.execute_unprepared("SET LOCAL sv.assign_owner = ''").await?;
    Ok(())
}

pub async fn require_action(
    tx: &impl ConnectionTrait,
    reader: &Reader<'_>,
    form: &FormResponse,
    record: &crate::routes::form::RecordResponse,
    action: &str,
) -> Result<(), ApiError> {
    let denied = || ApiError::not_found("record not found");
    let f = definition(&form.schema).ok_or_else(denied)?;
    let who = principal(reader).ok_or_else(denied)?;
    if record.values.get(key(f, "key")?) != Some(&who) {
        return Err(denied());
    }
    let capability = f.get("owner_can").and_then(|can| can.get(action)).ok_or_else(denied)?;
    if capability == true {
        return Ok(());
    }
    let program =
        sv_rules::compile(capability.as_str().ok_or_else(denied)?, sv_rules::Env::Computed).map_err(|_| denied())?;
    let mut stored = record.values.clone();
    super::present(
        tx,
        &Reader::System,
        form,
        record.id,
        &mut stored,
        &std::collections::BTreeSet::new(),
        &[],
    )
    .await?;
    if super::derived::matches(&program, &form.schema, &stored, None)? {
        Ok(())
    } else {
        Err(denied())
    }
}

pub fn user(schema: &Value, values: &Value) -> Option<Uuid> {
    let f = definition(schema)?;
    let owner = values.get(f["key"].as_str()?)?;
    (owner["kind"] == "user")
        .then(|| owner["id"].as_str()?.parse().ok())
        .flatten()
}

/// Apply every ownership change before evaluating rules or aggregates. The caller holds the
/// sorted form and record locks for the entire ordered plan, including unowned ancestors.
pub async fn promote_visitors(
    tx: &DatabaseTransaction,
    owned: &BTreeSet<Uuid>,
    ordered: &[Uuid],
    from: Uuid,
    to: Uuid,
) -> Result<(), ApiError> {
    let previous_owner = json!({"kind":"site_visitor","id":from});
    let account = json!({"kind":"site_visitor","id":to});
    for &id in owned {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT set_config('sv.assign_owner',$1,true),set_config('sv.signup_from',$2,true)",
            [id.to_string().into(), from.to_string().into()],
        ))
        .await?;
        let changed = tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE form_records r SET values=jsonb_set(r.values,ARRAY[field->>'key'],$3)
             FROM project_forms f, jsonb_array_elements(f.schema->'fields') field
             WHERE r.id=$1 AND f.id=r.form_id AND field->>'type'='owner' AND r.values->(field->>'key')=$2",
                [id.into(), previous_owner.clone().into(), account.clone().into()],
            ))
            .await?;
        if changed.rows_affected() != 1 {
            return Err(unavailable());
        }
    }
    tx.execute_unprepared("SET LOCAL sv.assign_owner = ''").await?;
    tx.execute_unprepared("SET LOCAL sv.signup_from = ''").await?;

    let declarations = super::ReverseDeclarations::default();
    for &id in ordered {
        let row = crate::routes::form::find_record_with_lock(tx, id, "").await?;
        let form = crate::routes::form::find_form_with_conn(tx, row.form_id).await?;
        if !owned.contains(&id) {
            super::derived::refresh_one(tx, &form, id, &row.values, None, &declarations).await?;
            continue;
        }
        let values = super::recalculate_values(tx, &form, id, &row.values, &declarations).await?;
        super::write::store_derived(tx, &form, id, &values, None, None).await?;
        let mut previous = row.values;
        let name = key(definition(&form.schema).ok_or_else(unavailable)?, "key")?;
        *previous.get_mut(name).ok_or_else(unavailable)? = previous_owner.clone();
        crate::routes::form::insert_form_event_with_changes(
            tx,
            &form,
            Some(id),
            "form.record.updated",
            None,
            json!({"kind":"site","action":"visitor_sign_in"}),
            json!({"record_id":id}),
            None,
            Some(crate::routes::form::changed_field_keys(&previous, &values)),
        )
        .await?;
    }
    Ok(())
}
