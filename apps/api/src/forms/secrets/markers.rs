//! What a read says about a secret field (design 4.4).
//!
//! A marker tells whether a value is set, when and by whom it was last written, and whether this
//! server can still open it. Never the value, the ciphertext, the nonce or the key id.

use std::collections::{BTreeMap, HashMap};

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DbErr};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::store;
use crate::forms::{schema::parse_fields, types::is_side_stored};

/// One secret field of a form: the response key and the stable field id the rows are stored by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretFieldRef {
    pub key: String,
    pub field_id: String,
}

/// The `secrets` member of a record response, by field key.
pub type RecordSecrets = BTreeMap<String, SecretMarker>;

/// The marker of one secret field of one record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SecretMarker {
    pub set: bool,
    pub updated_at: Option<Timestamp>,
    pub updated_by: Option<Uuid>,
    pub unavailable: bool,
}

/// The side-stored fields of a schema; an unparsable schema has none.
#[must_use]
pub fn secret_fields(schema: &Value) -> Vec<SecretFieldRef> {
    parse_fields(schema)
        .unwrap_or_default()
        .into_iter()
        .filter(|field| is_side_stored(&field.field_type))
        .map(|field| SecretFieldRef {
            key: field.key,
            field_id: field.field_id,
        })
        .collect()
}

/// The markers of `fields` for each of `record_ids`, one batched query. Every record gets an entry
/// for every field (`set: false` when no value is stored).
pub async fn load<C: ConnectionTrait>(
    conn: &C,
    fields: &[SecretFieldRef],
    record_ids: &[Uuid],
) -> Result<HashMap<Uuid, RecordSecrets>, DbErr> {
    let mut by_record: HashMap<Uuid, RecordSecrets> = record_ids
        .iter()
        .map(|id| {
            (
                *id,
                fields
                    .iter()
                    .map(|field| (field.key.clone(), SecretMarker::default()))
                    .collect(),
            )
        })
        .collect();
    if fields.is_empty() {
        return Ok(by_record);
    }
    let runtime = &crate::config::runtime().forms_secrets;
    for marker in store::markers(conn, runtime.ring(), record_ids).await? {
        let Some(field) = fields.iter().find(|field| field.field_id == marker.field_id) else {
            continue;
        };
        if let Some(entry) = by_record
            .get_mut(&marker.record_id)
            .and_then(|secrets| secrets.get_mut(&field.key))
        {
            *entry = SecretMarker {
                set: true,
                updated_at: Some(marker.updated_at),
                updated_by: marker.updated_by,
                unavailable: marker.unavailable,
            };
        }
    }
    Ok(by_record)
}

/// Whether `keys` of a submitted object name a secret field of the form `form_id`.
pub async fn names_secret_field<C: ConnectionTrait>(
    conn: &C,
    form_id: Uuid,
    keys: impl IntoIterator<Item = &str>,
) -> Result<bool, DbErr> {
    let keys: Vec<&str> = keys.into_iter().collect();
    if keys.is_empty() {
        return Ok(false);
    }
    let row = conn
        .query_one(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            "SELECT schema FROM project_forms WHERE id = $1",
            vec![form_id.into()],
        ))
        .await?;
    let Some(schema) = row.map(|row| row.try_get::<Value>("", "schema")).transpose()? else {
        return Ok(false);
    };
    Ok(secret_fields(&schema)
        .iter()
        .any(|field| keys.contains(&field.key.as_str())))
}
