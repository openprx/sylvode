//! What a schema save does about `secret` fields (design 3.1).
//!
//! A new one is refused without a key ring, a type change is refused while values are stored, and
//! the values of a removed field are deleted in the same transaction, with one audit row.

use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::Value;
use uuid::Uuid;

use super::{
    audit::{self, AuditActor, AuditEvent, AuditRecord, DetailValue},
    lift::keys_not_configured,
    store::{self, ActorKind},
    transport,
};
use crate::{
    error::ApiError,
    forms::{
        schema::{FormField, parse_fields},
        types::is_side_stored,
    },
    routes::form::FormResponse,
};

fn is_secret(field: &FormField) -> bool {
    is_side_stored(&field.field_type)
}

/// A form created with a `secret` field needs a key ring.
pub fn ensure_creatable(schema: &Value) -> Result<(), ApiError> {
    let fields = parse_fields(schema).map_err(ApiError::BadRequest)?;
    if fields.iter().any(is_secret) && crate::config::runtime().forms_secrets.ring().is_none() {
        return Err(keys_not_configured());
    }
    Ok(())
}

async fn exists<C: ConnectionTrait>(conn: &C, sql: &str, form_id: Uuid, name: &str) -> Result<bool, ApiError> {
    let row = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            vec![form_id.into(), name.into()],
        ))
        .await?;
    Ok(match row {
        Some(row) => row.try_get::<bool>("", "present")?,
        None => false,
    })
}

fn type_change_refused(key: &str) -> ApiError {
    ApiError::conflict_coded(
        "field_type_change_refused",
        "the type of this field cannot change while records hold a value for it",
        Some(serde_json::json!({ "field": key })),
    )
}

/// Runs the secret rules of replacing `form.schema` with `new_schema`, inside the save's
/// transaction. `actor_id` is the person saving (`None`: no person, recorded as the system).
pub async fn on_schema_change(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    new_schema: &Value,
    actor_id: Option<Uuid>,
) -> Result<(), ApiError> {
    let old_fields = parse_fields(&form.schema).unwrap_or_default();
    let new_fields = parse_fields(new_schema).map_err(ApiError::BadRequest)?;
    let ring_missing = crate::config::runtime().forms_secrets.ring().is_none();
    for field in &new_fields {
        let old = old_fields.iter().find(|old| old.field_id == field.field_id);
        match (old.is_some_and(is_secret), is_secret(field)) {
            (false, true) => {
                if ring_missing {
                    return Err(keys_not_configured());
                }
                if let Some(old) = old
                    && exists(
                        tx,
                        "SELECT EXISTS(SELECT 1 FROM form_records WHERE form_id = $1 AND jsonb_exists(form_records.values, $2)) \
                         AS present",
                        form.id,
                        &old.key,
                    )
                    .await?
                {
                    return Err(type_change_refused(&field.key));
                }
            }
            (true, false) => {
                if exists(
                    tx,
                    "SELECT EXISTS(SELECT 1 FROM form_record_secrets WHERE form_id = $1 AND field_id = $2) \
                     AS present",
                    form.id,
                    &field.field_id,
                )
                .await?
                {
                    return Err(type_change_refused(&field.key));
                }
            }
            (true, true) | (false, false) => {}
        }
    }
    for old in old_fields.iter().filter(|old| is_secret(old)) {
        if new_fields.iter().any(|field| field.field_id == old.field_id) {
            continue;
        }
        let removed = store::delete_field(tx, form.id, &old.field_id).await?;
        let who = actor_id.map_or(AuditActor::System, |id| AuditActor::Principal {
            kind: ActorKind::User,
            id,
        });
        let mut record = AuditRecord::new(
            AuditEvent::FieldRemoved,
            who,
            (form.workspace_id, form.project_id, form.id),
            &old.field_id,
            &old.key,
        )
        .with_detail(
            "deleted_count",
            DetailValue::Count(i64::try_from(removed).unwrap_or(i64::MAX)),
        );
        if let Some(origin) = transport::current() {
            record = record
                .with_client_ip(origin.client_ip)
                .with_request_id(origin.request_id);
            if let Some(agent) = &origin.user_agent {
                record = record.with_user_agent(agent);
            }
        }
        audit::write(tx, &record).await?;
    }
    Ok(())
}
