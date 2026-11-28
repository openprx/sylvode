//! Persistence of `secret` field values (`form_record_secrets`): encrypted envelopes only.
//!
//! Every statement is parameterised. Writes take the caller's connection, so a set, replace or
//! clear joins the transaction that writes the record and its audit rows. Nothing here returns
//! key ids, nonces or ciphertext to a caller that renders responses: [`markers`] reports whether
//! a value is set and whether the ring can still open it, nothing else.

use std::collections::BTreeSet;

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DbBackend, DbErr, FromQueryResult, Statement};
use uuid::Uuid;

use super::crypto::{Binding, CryptoError, SecretKeyRing, SecretValue};

/// Who wrote a value (`form_record_secrets.updated_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorKind {
    User,
    Bot,
    Delegated,
}

impl ActorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Bot => "bot",
            Self::Delegated => "delegated",
        }
    }
}

/// The principal of a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actor {
    pub kind: ActorKind,
    pub id: Option<Uuid>,
}

/// Whether an upsert created the row or replaced an earlier value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Written {
    Created,
    Replaced,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("database error: {0}")]
    Db(#[from] DbErr),
}

/// A stored envelope.
#[derive(Clone, FromQueryResult)]
pub struct SecretRow {
    pub record_id: Uuid,
    pub field_id: String,
    pub workspace_id: Uuid,
    pub form_id: Uuid,
    pub key_id: String,
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
    pub updated_by: Option<Uuid>,
    pub updated_kind: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl std::fmt::Debug for SecretRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretRow")
            .field("record_id", &self.record_id)
            .field("field_id", &self.field_id)
            .finish_non_exhaustive()
    }
}

/// What a response says about one stored value (design 4.4): never the value or the envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub record_id: Uuid,
    pub field_id: String,
    pub updated_at: Timestamp,
    pub updated_by: Option<Uuid>,
    /// The row's key id is not in the ring, so the value cannot be opened.
    pub unavailable: bool,
}

#[derive(FromQueryResult)]
struct MarkerRow {
    record_id: Uuid,
    field_id: String,
    key_id: String,
    updated_by: Option<Uuid>,
    updated_at: Timestamp,
}

#[derive(FromQueryResult)]
struct KeyIdRow {
    key_id: String,
}

const UPSERT_SQL: &str = "INSERT INTO form_record_secrets \
     (record_id, field_id, workspace_id, form_id, key_id, nonce, ciphertext, updated_by, updated_kind) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
     ON CONFLICT (record_id, field_id) DO UPDATE SET \
       key_id = EXCLUDED.key_id, nonce = EXCLUDED.nonce, ciphertext = EXCLUDED.ciphertext, \
       updated_by = EXCLUDED.updated_by, updated_kind = EXCLUDED.updated_kind, updated_at = now() \
     RETURNING (xmax = 0) AS inserted";

/// Encrypts `value` under the ring's active key and stores it for `binding`, replacing any value.
pub async fn upsert<C: ConnectionTrait>(
    conn: &C,
    ring: &SecretKeyRing,
    binding: &Binding<'_>,
    actor: Actor,
    value: &SecretValue,
) -> Result<Written, StoreError> {
    let sealed = ring.seal(binding, value)?;
    let row = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            UPSERT_SQL,
            vec![
                binding.record_id.into(),
                binding.field_id.into(),
                binding.workspace_id.into(),
                binding.form_id.into(),
                sealed.key_id.into(),
                sealed.nonce.to_vec().into(),
                sealed.ciphertext.into(),
                actor.id.into(),
                actor.kind.as_str().into(),
            ],
        ))
        .await?;
    let inserted = match row {
        Some(row) => row.try_get::<bool>("", "inserted")?,
        None => return Err(StoreError::Db(DbErr::RecordNotInserted)),
    };
    Ok(if inserted { Written::Created } else { Written::Replaced })
}

/// Removes one value; whether a row existed.
pub async fn delete<C: ConnectionTrait>(conn: &C, record_id: Uuid, field_id: &str) -> Result<bool, DbErr> {
    let result = conn
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM form_record_secrets WHERE record_id = $1 AND field_id = $2",
            vec![record_id.into(), field_id.into()],
        ))
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Removes every value of one field of a form (the field left the schema); the row count.
pub async fn delete_field<C: ConnectionTrait>(conn: &C, form_id: Uuid, field_id: &str) -> Result<u64, DbErr> {
    let result = conn
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM form_record_secrets WHERE form_id = $1 AND field_id = $2",
            vec![form_id.into(), field_id.into()],
        ))
        .await?;
    Ok(result.rows_affected())
}

/// The markers of all stored values of `record_ids`, one batched query. `ring` decides
/// `unavailable`; `None` (no key ring configured) marks every row unavailable.
pub async fn markers<C: ConnectionTrait>(
    conn: &C,
    ring: Option<&SecretKeyRing>,
    record_ids: &[Uuid],
) -> Result<Vec<Marker>, DbErr> {
    if record_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = MarkerRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT record_id, field_id, key_id, updated_by, updated_at \
         FROM form_record_secrets WHERE record_id = ANY($1)",
        vec![record_ids.to_vec().into()],
    ))
    .all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Marker {
            unavailable: !ring.is_some_and(|ring| ring.contains(&row.key_id)),
            record_id: row.record_id,
            field_id: row.field_id,
            updated_at: row.updated_at,
            updated_by: row.updated_by,
        })
        .collect())
}

/// The row of one value, for a reveal.
pub async fn find<C: ConnectionTrait>(conn: &C, record_id: Uuid, field_id: &str) -> Result<Option<SecretRow>, DbErr> {
    SecretRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT record_id, field_id, workspace_id, form_id, key_id, nonce, ciphertext, updated_by, \
                updated_kind, created_at, updated_at \
         FROM form_record_secrets WHERE record_id = $1 AND field_id = $2",
        vec![record_id.into(), field_id.into()],
    ))
    .one(conn)
    .await
}

/// Decrypts a stored row. The binding is rebuilt from the row's own columns, so a row re-pointed
/// to another record, form or field in the database fails to open.
pub fn open(
    ring: &SecretKeyRing,
    row: &SecretRow,
    record_id: Uuid,
    field_id: &str,
) -> Result<SecretValue, CryptoError> {
    let binding = Binding {
        workspace_id: row.workspace_id,
        form_id: row.form_id,
        record_id,
        field_id,
    };
    ring.open(&binding, &row.key_id, &row.nonce, &row.ciphertext)
}

/// Every key id some stored value was written with.
pub async fn stored_key_ids<C: ConnectionTrait>(conn: &C) -> Result<BTreeSet<String>, DbErr> {
    let rows = KeyIdRow::find_by_statement(Statement::from_string(
        DbBackend::Postgres,
        "SELECT DISTINCT key_id FROM form_record_secrets",
    ))
    .all(conn)
    .await?;
    Ok(rows.into_iter().map(|row| row.key_id).collect())
}
