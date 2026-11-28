//! What a schema save does about `secret` fields (design 3.1).
//!
//! A new one is refused without a key ring, a type change is refused while values are stored, and
//! the values of a removed field are deleted in the same transaction, with one audit row.

use std::collections::{BTreeMap, BTreeSet};

use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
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
        permissions::{REVEAL_ACTION, reveal_grants},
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

/// Who saves a schema: the principal recorded on the `field_removed` audit rows, and whether it
/// is an automated caller (bot, plugin, delegated application), which never changes who may
/// reveal a secret.
#[derive(Clone, Copy, Debug)]
pub struct SchemaCaller {
    pub kind: ActorKind,
    pub id: Uuid,
    pub automated: bool,
}

impl SchemaCaller {
    /// A signed-in person (also the approver of a draft).
    #[must_use]
    pub const fn person(id: Uuid) -> Self {
        Self {
            kind: ActorKind::User,
            id,
            automated: false,
        }
    }

    /// The caller of a schema save request.
    #[must_use]
    pub fn for_request(actor_id: Uuid, is_bot: bool) -> Self {
        let actor = super::write::actor(actor_id, is_bot);
        Self {
            kind: actor.kind,
            id: actor_id,
            automated: crate::extensions::automated(is_bot),
        }
    }
}

fn reveal_grant_refused() -> ApiError {
    ApiError::Coded {
        status: 403,
        code: "reveal_grant_requires_user",
        message: "only a person can change which secret field a reveal grant belongs to".to_owned(),
        details: None,
    }
}

/// Where each granted key goes after the save, following the `field_id` of the secret field that
/// held it. `None` drops the grant (the field is gone, or no longer a secret). `violation` is set
/// when a grant would land on another field than the one it was given for: a key rename, or a
/// secret field taking a key that holds a grant of another (or a removed) field.
struct GrantPlan {
    targets: BTreeMap<String, Option<String>>,
    violation: bool,
}

fn plan_grants(granted: &BTreeSet<String>, old_fields: &[FormField], new_fields: &[FormField]) -> GrantPlan {
    let mut targets = BTreeMap::new();
    let mut violation = false;
    for key in granted {
        let owner = old_fields.iter().find(|field| field.key == *key && is_secret(field));
        let target = owner.and_then(|owner| {
            new_fields
                .iter()
                .find(|field| field.field_id == owner.field_id && is_secret(field))
        });
        if target.is_some_and(|field| field.key != *key) {
            violation = true;
        }
        let taken = new_fields.iter().any(|field| {
            field.key == *key && is_secret(field) && owner.is_none_or(|owner| owner.field_id != field.field_id)
        });
        if taken {
            violation = true;
        }
        targets.insert(key.clone(), target.map(|field| field.key.clone()));
    }
    GrantPlan { targets, violation }
}

fn remove_reveal(policy: &mut Value, key: &str) {
    let Some(fields) = policy.get_mut("fields").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(entry) = fields.get_mut(key).and_then(Value::as_object_mut) else {
        return;
    };
    entry.remove(REVEAL_ACTION);
    if entry.is_empty() {
        fields.remove(key);
    }
}

fn set_reveal(policy: &mut Value, key: &str) {
    let Some(fields) = policy.get_mut("fields").and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(entry) = fields
        .entry(key.to_owned())
        .or_insert_with(|| json!({}))
        .as_object_mut()
    {
        entry.insert(REVEAL_ACTION.to_owned(), Value::Bool(true));
    }
}

/// `reveal` grants are keyed by field key. A person's save moves each grant with its field (and
/// drops it when the field goes), so a grant never lands on another field; an automated save that
/// would move one, or place a secret field on a granted key, is refused.
async fn follow_reveal_grants(
    tx: &DatabaseTransaction,
    form_id: Uuid,
    old_fields: &[FormField],
    new_fields: &[FormField],
    automated: bool,
) -> Result<(), ApiError> {
    let rows = tx
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT subject_id, policy FROM form_permissions \
             WHERE form_id = $1 AND subject_type = 'role' FOR UPDATE",
            vec![form_id.into()],
        ))
        .await?;
    let mut policies = Vec::with_capacity(rows.len());
    for row in rows {
        policies.push((
            row.try_get::<String>("", "subject_id")?,
            row.try_get::<Value>("", "policy")?,
        ));
    }
    let granted: BTreeSet<String> = policies.iter().flat_map(|(_, policy)| reveal_grants(policy)).collect();
    if granted.is_empty() {
        return Ok(());
    }
    let plan = plan_grants(&granted, old_fields, new_fields);
    if automated {
        return if plan.violation {
            Err(reveal_grant_refused())
        } else {
            Ok(())
        };
    }
    for (subject_id, policy) in policies {
        let held = reveal_grants(&policy);
        let mut updated = policy.clone();
        for key in &held {
            remove_reveal(&mut updated, key);
        }
        for key in &held {
            if let Some(Some(target)) = plan.targets.get(key) {
                set_reveal(&mut updated, target);
            }
        }
        if updated != policy {
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE form_permissions SET policy = $3, updated_at = now() \
                 WHERE form_id = $1 AND subject_type = 'role' AND subject_id = $2",
                vec![form_id.into(), subject_id.into(), updated.into()],
            ))
            .await?;
        }
    }
    Ok(())
}

/// Runs the secret rules of replacing `form.schema` with `new_schema`.
///
/// Runs inside the save's transaction. `caller` is recorded on the audit rows and decides whether a `reveal` grant may
/// follow a renamed field.
pub async fn on_schema_change(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    new_schema: &Value,
    caller: SchemaCaller,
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
    follow_reveal_grants(tx, form.id, &old_fields, &new_fields, caller.automated).await?;
    for old in old_fields.iter().filter(|old| is_secret(old)) {
        if new_fields.iter().any(|field| field.field_id == old.field_id) {
            continue;
        }
        let removed = store::delete_field(tx, form.id, &old.field_id).await?;
        let who = AuditActor::Principal {
            kind: caller.kind,
            id: caller.id,
        };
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
