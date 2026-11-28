//! Step 9 of the write path: encrypts and stores the lifted secret writes in the transaction that
//! writes the record, with one audit row per effective change (design 4.2).

use sea_orm::DatabaseTransaction;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    audit::{self, AuditActor, AuditEvent, AuditRecord},
    crypto::Binding,
    lift::{SecretOp, SecretWrites, keys_not_configured},
    store::{self, Actor, ActorKind, StoreError, Written},
    transport,
};
use crate::error::ApiError;

/// Where a write lands.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub form_id: Uuid,
    pub record_id: Uuid,
}

/// One effective change of a secret field: what the event payload and the activity feed show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretChange {
    pub key: String,
    /// `set`, `replaced` or `cleared`.
    pub op: &'static str,
}

/// The principal of a write: a person, a bot, or an application acting for a person.
#[must_use]
pub fn actor(actor_id: Uuid, is_bot: bool) -> Actor {
    let kind = if is_bot {
        ActorKind::Bot
    } else if crate::oauth::delegated::current().is_some() {
        ActorKind::Delegated
    } else {
        ActorKind::User
    };
    Actor {
        kind,
        id: Some(actor_id),
    }
}

/// The `secret_changes` member of a record event payload; absent when nothing changed.
pub fn add_to_payload(payload: &mut Value, changes: &[SecretChange]) {
    if changes.is_empty() {
        return;
    }
    if let Some(object) = payload.as_object_mut() {
        object.insert(
            "secret_changes".to_owned(),
            Value::Array(
                changes
                    .iter()
                    .map(|change| json!({ "key": change.key, "op": change.op }))
                    .collect(),
            ),
        );
    }
}

fn internal(error: StoreError) -> ApiError {
    match error {
        StoreError::Db(error) => ApiError::Database(error),
        StoreError::Crypto(error) => {
            // The error text names no key or clear-text bytes.
            tracing::error!(%error, "a secret value could not be sealed");
            ApiError::Internal
        }
    }
}

/// Stores the writes of one record. A clear of a value that is not set changes nothing.
pub async fn apply(
    tx: &DatabaseTransaction,
    target: Target,
    actor: Actor,
    writes: SecretWrites,
) -> Result<Vec<SecretChange>, ApiError> {
    let mut changes = Vec::new();
    for write in writes {
        let event = match write.op {
            SecretOp::Set(value) => {
                let ring = crate::config::runtime()
                    .forms_secrets
                    .ring()
                    .ok_or_else(keys_not_configured)?;
                let binding = Binding {
                    workspace_id: target.workspace_id,
                    form_id: target.form_id,
                    record_id: target.record_id,
                    field_id: &write.field_id,
                };
                match store::upsert(tx, ring, &binding, actor, &value)
                    .await
                    .map_err(internal)?
                {
                    Written::Created => AuditEvent::Set,
                    Written::Replaced => AuditEvent::Replaced,
                }
            }
            SecretOp::Clear => {
                if !store::delete(tx, target.record_id, &write.field_id).await? {
                    continue;
                }
                AuditEvent::Cleared
            }
        };
        let who = actor
            .id
            .map_or(AuditActor::System, |id| AuditActor::Principal { kind: actor.kind, id });
        let mut record = AuditRecord::new(
            event,
            who,
            (target.workspace_id, target.project_id, target.form_id),
            &write.field_id,
            &write.key,
        )
        .with_record(target.record_id);
        if let Some(origin) = transport::current() {
            record = record
                .with_client_ip(origin.client_ip)
                .with_request_id(origin.request_id);
            if let Some(agent) = &origin.user_agent {
                record = record.with_user_agent(agent);
            }
        }
        audit::write(tx, &record).await?;
        changes.push(SecretChange {
            key: write.key,
            op: event.as_str(),
        });
    }
    Ok(changes)
}
