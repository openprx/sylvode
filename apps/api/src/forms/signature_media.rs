// Extension matching stays case-sensitive to preserve the established upload and media policy.
#![allow(clippy::case_sensitive_file_extension_comparisons)]

use std::collections::BTreeSet;

use base64::Engine;
use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{error::ApiError, services::object_storage::ObjectStorage};

use super::schema::parse_fields;

const MAX_SIGNATURE_BYTES: usize = 2 * 1024 * 1024;

pub struct SignatureAuditVerification {
    pub result: Value,
    pub verified: bool,
}

pub struct SignatureAuditVerificationSummary {
    pub result: Value,
    pub total_count: usize,
    pub verified_count: usize,
    pub failed_count: usize,
}

pub(super) fn ensure_stored_signature_url(value: &str, stored: Option<&Value>) -> Result<(), ApiError> {
    let trimmed = value.trim();
    let names_stored_file =
        trimmed.starts_with("/api/v1/uploads/signatures/") || trimmed.starts_with("/uploads/signatures/");
    if names_stored_file && stored.and_then(Value::as_str) != Some(value) {
        return Err(ApiError::bad_request_coded(
            "signature_value_invalid",
            "a signature is drawn; it cannot name a stored signature file",
        ));
    }
    Ok(())
}

pub(super) fn decode_signature_data_url(value: &str) -> Result<Option<Vec<u8>>, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("/api/v1/uploads/signatures/")
        || trimmed.starts_with("/uploads/signatures/")
    {
        return Ok(None);
    }
    let Some(encoded) = trimmed.strip_prefix("data:image/png;base64,") else {
        if trimmed.starts_with("data:image/") {
            return Err(ApiError::BadRequest(
                "signature data URL must be image/png base64".to_string(),
            ));
        }
        return Ok(None);
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| ApiError::BadRequest("signature data URL is not valid base64".to_string()))?;
    if bytes.is_empty() {
        return Err(ApiError::BadRequest("signature image cannot be empty".to_string()));
    }
    if bytes.len() > MAX_SIGNATURE_BYTES {
        return Err(ApiError::BadRequest(
            "signature image must be less than or equal to 2MB".to_string(),
        ));
    }
    Ok(Some(bytes))
}

/// `source` without `signature_media`: that key is server-owned (the audit trail of materialized
/// signatures), so whatever a client sent under it is dropped.
#[must_use]
pub fn without_client_signature_media(mut source: Value) -> Value {
    if let Some(object) = source.as_object_mut() {
        object.remove("signature_media");
    }
    source
}

/// `source` with the stored record's `signature_media` carried over.
///
/// A record write replaces `source` but never the server-owned audit trail. `stored` is the `signature_media` value of the
/// stored `source` (`None` when it has none); the client's copy is dropped first.
#[must_use]
pub fn with_stored_signature_media(source: Value, stored: Option<Value>) -> Value {
    let mut source = without_client_signature_media(source);
    if let (Some(object), Some(stored)) = (source.as_object_mut(), stored) {
        object.insert("signature_media".to_string(), stored);
    }
    source
}

pub fn append_signature_audit_source(source: Value, audit_entries: Vec<Value>) -> Result<Value, ApiError> {
    if audit_entries.is_empty() {
        return Ok(source);
    }
    let mut object = source
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::BadRequest("source must be a JSON object".to_string()))?;
    let mut signature_media = object
        .remove("signature_media")
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    signature_media.insert("version".to_string(), json!("v1"));
    let mut entries = signature_media
        .remove("entries")
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    entries.extend(audit_entries);
    signature_media.insert("entries".to_string(), Value::Array(entries));
    object.insert("signature_media".to_string(), Value::Object(signature_media));
    Ok(Value::Object(object))
}

/// Keeps only the signature audit entries of fields the reader may read.
///
/// An entry names its field, object key, digest and timestamps; for a read-denied signature field
/// that is the field's history. An entry without a `field_key` cannot be attributed and is dropped
/// as soon as any field is denied.
pub fn signature_audit_source_for_reader(source: &Value, denied_read_fields: &BTreeSet<String>) -> Value {
    if denied_read_fields.is_empty() {
        return source.clone();
    }
    let entries = source
        .get("signature_media")
        .and_then(|value| value.get("entries"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| {
                    entry
                        .get("field_key")
                        .and_then(Value::as_str)
                        .is_some_and(|field_key| !denied_read_fields.contains(field_key))
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({ "signature_media": { "version": "v1", "entries": entries } })
}

/// `source` as a reader may see it: every key kept, except that `signature_media.entries` holds
/// only the entries of readable signature fields (see [`signature_audit_source_for_reader`]).
pub fn record_source_for_reader(mut source: Value, denied_read_fields: &BTreeSet<String>) -> Value {
    if denied_read_fields.is_empty() {
        return source;
    }
    let filtered = signature_audit_source_for_reader(&source, denied_read_fields);
    if let Some(object) = source.as_object_mut()
        && let Some(media) = object.get_mut("signature_media").and_then(Value::as_object_mut)
    {
        let entries = filtered
            .get("signature_media")
            .and_then(|media| media.get("entries"))
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        media.insert("entries".to_string(), entries);
    }
    source
}

#[derive(serde::Serialize)]
pub(crate) struct ReplacedSignature {
    #[serde(skip)]
    field_id: String,
    #[serde(skip)]
    field_key: String,
    #[serde(skip)]
    successor: String,
    object_key: String,
    url: String,
    deleted_at: Option<Timestamp>,
    retention_days: Option<i32>,
}

/// Summarises the signature lifecycle of the signature fields the reader may read.
pub(crate) fn signature_lifecycle_summary(
    schema: &Value,
    values: &Value,
    source: &Value,
    denied_read_fields: &BTreeSet<String>,
    replacements: &[ReplacedSignature],
) -> Result<Value, ApiError> {
    let fields = parse_fields(schema)
        .map_err(ApiError::BadRequest)?
        .into_iter()
        .filter(|field| field.field_type == "signature" && !denied_read_fields.contains(&field.key))
        .collect::<Vec<_>>();
    let reader_source = signature_audit_source_for_reader(source, denied_read_fields);
    let mut entries = reader_source
        .get("signature_media")
        .and_then(|value| value.get("entries"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let by_successor: std::collections::HashMap<_, _> =
        replacements.iter().map(|old| (old.successor.as_str(), old)).collect();
    for old in replacements.iter().filter(|old| old.deleted_at.is_some()) {
        entries.push(
            json!({"action":"replacement_retention_delete", "field_key":old.field_key,
            "field_id":old.field_id, "object_key":old.object_key, "url":old.url,
            "retention_days":old.retention_days, "deleted_at":old.deleted_at}),
        );
    }

    let mut field_summaries = Vec::new();
    let mut event_summaries = Vec::new();
    let mut materialize_count = 0usize;
    let mut retention_delete_count = 0usize;
    let mut replacement_retention_delete_count = 0usize;
    let mut verifiable_count = 0usize;

    for (index, entry) in entries.iter().enumerate() {
        let action = entry.get("action").and_then(Value::as_str).unwrap_or("unknown");
        match action {
            "materialize" => materialize_count += 1,
            "retention_delete" => retention_delete_count += 1,
            "replacement_retention_delete" => replacement_retention_delete_count += 1,
            _ => {}
        }
        if is_verifiable_signature_audit_entry(entry) {
            verifiable_count += 1;
        }
        let previous = entry
            .get("object_key")
            .and_then(Value::as_str)
            .filter(|_| action == "materialize")
            .and_then(|key| by_successor.get(key));
        event_summaries.push(json!({
            "index": index,
            "action": action,
            "field_key": entry.get("field_key").and_then(Value::as_str),
            "object_key": entry.get("object_key").and_then(Value::as_str),
            "previous_object_key": previous.map(|old| &old.object_key),
            "retention_days": entry.get("retention_days").and_then(Value::as_i64)
                .or_else(|| previous.and_then(|old| old.retention_days).map(i64::from)),
            "happened_at": signature_lifecycle_event_timestamp(entry),
            "actor_type": entry.get("actor_type").and_then(Value::as_str),
            "actor_id": entry.get("actor_id").and_then(Value::as_str),
            "operation": entry.get("operation").and_then(Value::as_str),
            "schema_version": entry.get("schema_version").and_then(Value::as_i64),
            "reason_present": entry.get("reason").and_then(Value::as_str).is_some_and(|value| !value.trim().is_empty()),
            "consent_statement_present": entry.get("consent_statement").and_then(Value::as_str).is_some_and(|value| !value.trim().is_empty()),
            "verifiable": is_verifiable_signature_audit_entry(entry),
        }));
    }

    for field in fields {
        let current_url = values
            .get(&field.key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let current_object_key = current_url.as_deref().and_then(signature_object_key_from_url);
        let field_entries = entries
            .iter()
            .filter(|entry| entry.get("field_key").and_then(Value::as_str) == Some(field.key.as_str()))
            .collect::<Vec<_>>();
        let field_materialize_count = field_entries
            .iter()
            .filter(|entry| entry.get("action").and_then(Value::as_str) == Some("materialize"))
            .count();
        let field_retention_delete_count = field_entries
            .iter()
            .filter(|entry| entry.get("action").and_then(Value::as_str) == Some("retention_delete"))
            .count();
        let field_replacement_delete_count = field_entries
            .iter()
            .filter(|entry| entry.get("action").and_then(Value::as_str) == Some("replacement_retention_delete"))
            .count();
        let current_audit_entry_count = field_entries
            .iter()
            .filter(|entry| {
                entry.get("action").and_then(Value::as_str) == Some("materialize")
                    && entry.get("object_key").and_then(Value::as_str) == current_object_key.as_deref()
            })
            .count();
        let previous_objects: Vec<_> = replacements
            .iter()
            .filter(|old| (&old.field_id, &old.field_key) == (&field.field_id, &field.key))
            .collect();
        let replacement_count = previous_objects.len();
        let deleted_objects = field_entries
            .iter()
            .filter_map(|entry| match entry.get("action").and_then(Value::as_str) {
                Some("retention_delete" | "replacement_retention_delete") => Some(json!({
                    "action": entry.get("action").and_then(Value::as_str),
                    "object_key": entry.get("object_key").and_then(Value::as_str),
                    "url": entry.get("url").and_then(Value::as_str),
                    "deleted_at": entry.get("deleted_at").and_then(Value::as_str),
                    "retention_days": entry.get("retention_days").and_then(Value::as_i64),
                })),
                _ => None,
            })
            .collect::<Vec<_>>();
        let latest_event_at = field_entries
            .iter()
            .filter_map(|entry| {
                signature_lifecycle_event_timestamp(entry).and_then(|value| parse_signature_audit_timestamp(&value))
            })
            .max()
            .map(platform::timestamp::Timestamp::to_rfc3339);
        let status = if current_object_key.is_some() && current_audit_entry_count > 0 {
            "active_with_audit"
        } else if current_object_key.is_some() {
            "active_without_audit"
        } else if field_retention_delete_count > 0 {
            "retention_deleted"
        } else if field_materialize_count > 0 {
            "inactive_with_audit"
        } else {
            "empty"
        };

        field_summaries.push(json!({
            "field_key": field.key,
            "retention_days": field.signature.and_then(|signature| signature.retention_days),
            "current_url": current_url,
            "current_object_key": current_object_key,
            "status": status,
            "materialize_count": field_materialize_count,
            "current_audit_entry_count": current_audit_entry_count,
            "replacement_count": replacement_count,
            "retention_delete_count": field_retention_delete_count,
            "replacement_retention_delete_count": field_replacement_delete_count,
            "previous_objects": previous_objects,
            "deleted_objects": deleted_objects,
            "latest_event_at": latest_event_at,
        }));
    }

    Ok(json!({
        "version": "v1",
        "signature_field_count": field_summaries.len(),
        "event_count": entries.len(),
        "materialize_count": materialize_count,
        "retention_delete_count": retention_delete_count,
        "replacement_retention_delete_count": replacement_retention_delete_count,
        "verifiable_event_count": verifiable_count,
        "fields": field_summaries,
        "events": event_summaries,
    }))
}

pub fn signature_workflow_verification_summary(audit: &SignatureAuditVerificationSummary, lifecycle: &Value) -> Value {
    let fields = lifecycle
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let events = lifecycle
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let signature_field_count = lifecycle
        .get("signature_field_count")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| u64::try_from(fields.len()).unwrap_or(u64::MAX));
    let materialize_count = lifecycle
        .get("materialize_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let verifiable_event_count = lifecycle
        .get("verifiable_event_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let retention_delete_count = lifecycle
        .get("retention_delete_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let replacement_retention_delete_count = lifecycle
        .get("replacement_retention_delete_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();

    let mut active_signature_field_count = 0u64;
    let mut active_with_audit_count = 0u64;
    let mut active_without_audit_count = 0u64;
    let mut current_audit_entry_count = 0u64;
    for field in &fields {
        let status = field.get("status").and_then(Value::as_str).unwrap_or_default();
        let field_current_audit_count = field
            .get("current_audit_entry_count")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        current_audit_entry_count = current_audit_entry_count.saturating_add(field_current_audit_count);
        if matches!(status, "active_with_audit" | "active_without_audit") {
            active_signature_field_count = active_signature_field_count.saturating_add(1);
        }
        if status == "active_with_audit" {
            active_with_audit_count = active_with_audit_count.saturating_add(1);
        }
        if status == "active_without_audit" {
            active_without_audit_count = active_without_audit_count.saturating_add(1);
        }
    }

    let reasoned_event_count = events
        .iter()
        .filter(|event| event.get("reason_present").and_then(Value::as_bool) == Some(true))
        .count();
    let consented_event_count = events
        .iter()
        .filter(|event| event.get("consent_statement_present").and_then(Value::as_bool) == Some(true))
        .count();
    let actor_attributed_event_count = events
        .iter()
        .filter(|event| event.get("actor_id").and_then(Value::as_str).is_some())
        .count();
    let operation_attributed_event_count = events
        .iter()
        .filter(|event| event.get("operation").and_then(Value::as_str).is_some())
        .count();

    let verified_audit_count = u64::try_from(audit.verified_count).unwrap_or(u64::MAX);
    let failed_audit_count = u64::try_from(audit.failed_count).unwrap_or(u64::MAX);
    let total_audit_count = u64::try_from(audit.total_count).unwrap_or(u64::MAX);
    let status = if signature_field_count == 0 || (active_signature_field_count == 0 && materialize_count == 0) {
        "unsigned"
    } else if failed_audit_count > 0 {
        "failed"
    } else if active_without_audit_count > 0
        || active_with_audit_count < active_signature_field_count
        || current_audit_entry_count == 0
        || verified_audit_count < current_audit_entry_count
    {
        "incomplete"
    } else {
        "verified"
    };

    json!({
        "version": "v1",
        "status": status,
        "verified": status == "verified",
        "signature_field_count": signature_field_count,
        "active_signature_field_count": active_signature_field_count,
        "active_with_audit_count": active_with_audit_count,
        "active_without_audit_count": active_without_audit_count,
        "current_audit_entry_count": current_audit_entry_count,
        "total_audit_count": total_audit_count,
        "verified_audit_count": verified_audit_count,
        "failed_audit_count": failed_audit_count,
        "materialize_count": materialize_count,
        "verifiable_event_count": verifiable_event_count,
        "reasoned_event_count": reasoned_event_count,
        "consented_event_count": consented_event_count,
        "actor_attributed_event_count": actor_attributed_event_count,
        "operation_attributed_event_count": operation_attributed_event_count,
        "retention_delete_count": retention_delete_count,
        "replacement_retention_delete_count": replacement_retention_delete_count,
    })
}

fn signature_lifecycle_event_timestamp(entry: &Value) -> Option<String> {
    entry
        .get("materialized_at")
        .or_else(|| entry.get("deleted_at"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub fn annotate_signature_audit_entries(
    audit_entries: Vec<Value>,
    actor_type: &str,
    actor_id: Uuid,
    operation: &str,
    form_id: Uuid,
    record_id: Uuid,
    schema_version: i32,
) -> Vec<Value> {
    audit_entries
        .into_iter()
        .map(|entry| {
            let mut object = entry.as_object().cloned().unwrap_or_default();
            object.insert("actor_type".to_string(), json!(actor_type));
            object.insert("actor_id".to_string(), json!(actor_id));
            object.insert("operation".to_string(), json!(operation));
            object.insert("form_id".to_string(), json!(form_id));
            object.insert("record_id".to_string(), json!(record_id));
            object.insert("schema_version".to_string(), json!(schema_version));
            Value::Object(object)
        })
        .collect()
}

async fn verify_object(
    storage: &ObjectStorage,
    object_key: &str,
    expected_sha256: &str,
    expected_byte_size: u64,
) -> Result<SignatureAuditVerification, ApiError> {
    let bytes = storage.get_bounded(object_key, MAX_SIGNATURE_BYTES as u64).await?;
    let actual_sha256 = signature_sha256_hex(&bytes);
    let actual_byte_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let verified = actual_sha256 == expected_sha256 && actual_byte_size == expected_byte_size;
    Ok(SignatureAuditVerification {
        verified,
        result: json!({
            "object_key": object_key,
            "expected_sha256": expected_sha256,
            "actual_sha256": actual_sha256,
            "expected_byte_size": expected_byte_size,
            "actual_byte_size": actual_byte_size,
            "verified": verified,
            "verified_at": Timestamp::now()
        }),
    })
}

pub(crate) async fn verify_signature_audit_source(
    db: &DatabaseConnection,
    record: Uuid,
    denied: &BTreeSet<String>,
    readable_source: &Value,
) -> Result<(SignatureAuditVerificationSummary, Vec<ReplacedSignature>), ApiError> {
    let entries = readable_source
        .pointer("/signature_media/entries")
        .and_then(Value::as_array);
    let successors: std::collections::HashMap<_, _> = entries
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("action").and_then(Value::as_str) == Some("materialize"))
        .filter_map(|entry| {
            Some((
                entry.get("previous_object_key")?.as_str()?,
                entry.get("object_key")?.as_str()?,
            ))
        })
        .collect();
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT field_id,field_key,object_key,url,sha256,byte_size,store_id,retention_days,deleted_at
             FROM form_signature_objects WHERE record_id=$1 AND attached_at IS NOT NULL ORDER BY attached_at,id",
            [record.into()],
        ))
        .await?;
    let mut replacements = Vec::new();
    let storage = ObjectStorage::from_runtime_config()?;
    let store = storage.store_id();
    let mut results = Vec::new();
    let mut verified_count = 0;
    let mut failed_count = 0;
    let mut deleted_count = 0;
    for row in rows {
        let field: String = row.try_get("", "field_key")?;
        if denied.contains(&field) {
            continue;
        }
        let key: String = row.try_get("", "object_key")?;
        let deleted_at: Option<Timestamp> = row.try_get("", "deleted_at")?;
        if let Some(&successor) = successors.get(key.as_str()) {
            replacements.push(ReplacedSignature {
                field_key: field,
                field_id: row.try_get("", "field_id")?,
                successor: successor.to_owned(),
                object_key: key.clone(),
                url: row.try_get("", "url")?,
                deleted_at,
                retention_days: row.try_get("", "retention_days")?,
            });
        }
        if deleted_at.is_some() {
            deleted_count += 1;
            results.push(json!({"object_key":key,"status":"deleted"}));
            continue;
        }
        let expected: String = row.try_get("", "sha256")?;
        let size = u64::try_from(row.try_get::<i64>("", "byte_size")?).map_err(|_| ApiError::Internal)?;
        let verification = if store == row.try_get::<String>("", "store_id")? {
            verify_object(&storage, &key, &expected, size).await
        } else {
            Err(ApiError::Internal)
        };
        if let Ok(v) = verification {
            if v.verified {
                verified_count += 1;
            } else {
                failed_count += 1;
            }
            results.push(v.result);
        } else {
            failed_count += 1;
            results.push(json!({"object_key":key,"verified":false,"status":"unavailable"}));
        }
    }
    let total_count = results.len();
    Ok((
        SignatureAuditVerificationSummary {
            total_count,
            verified_count,
            failed_count,
            result: json!({"total_count":total_count,"verified_count":verified_count,"failed_count":failed_count,"deleted_count":deleted_count,"results":results}),
        },
        replacements,
    ))
}
fn is_verifiable_signature_audit_entry(entry: &Value) -> bool {
    entry.get("object_key").and_then(Value::as_str).is_some()
        && entry.get("sha256").and_then(Value::as_str).is_some()
        && entry.get("byte_size").and_then(Value::as_u64).is_some()
}

pub(super) fn signature_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn signature_object_key_from_url(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let path = trimmed
        .strip_prefix("/api/v1/uploads/signatures/")
        .or_else(|| trimmed.strip_prefix("/uploads/signatures/"))?;
    let file_name = path.split_once('?').map_or(path, |(file_name, _query)| file_name);
    if !is_safe_signature_file_name(file_name) {
        return None;
    }
    Some(format!("signatures/{file_name}"))
}
fn parse_signature_audit_timestamp(value: &str) -> Option<Timestamp> {
    Timestamp::parse_rfc3339(value).ok()
}
fn is_safe_signature_file_name(file_name: &str) -> bool {
    !file_name.is_empty()
        && file_name.ends_with(".png")
        && !file_name.contains('/')
        && !file_name.contains('\\')
        && !file_name.contains("..")
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::{
        SignatureAuditVerificationSummary, annotate_signature_audit_entries, append_signature_audit_source,
        decode_signature_data_url, record_source_for_reader, signature_lifecycle_summary,
        signature_object_key_from_url, signature_workflow_verification_summary, verify_object,
    };
    use crate::{error::ApiError, services::object_storage::ObjectStorage};
    use serde_json::json;
    use std::{fs, path::PathBuf};
    use uuid::Uuid;
    #[test]
    fn record_source_drops_signature_entries_of_denied_fields_and_keeps_other_keys() {
        let source = json!({
            "type": "web",
            "signature_media": {"version": "v1", "entries": [
                {"field_key": "secret_sig", "object_key": "signatures/signature-secret_sig-1.png"},
                {"field_key": "open_sig", "object_key": "signatures/signature-open_sig-2.png"},
                {"object_key": "signatures/unattributed.png"}
            ]}
        });
        let denied = std::iter::once("secret_sig".to_string()).collect();

        let filtered = record_source_for_reader(source, &denied);

        assert_eq!(filtered["type"], "web");
        let entries = filtered["signature_media"]["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["field_key"], "open_sig");
        assert!(!filtered.to_string().contains("secret_sig"));
    }

    #[test]
    fn decodes_png_signature_data_url() {
        let bytes = decode_signature_data_url("data:image/png;base64,c2lnbmF0dXJl")
            .expect("data URL should decode")
            .expect("data URL should materialize");

        assert_eq!(bytes, b"signature");
    }

    #[test]
    fn leaves_existing_signature_urls_unchanged() {
        assert!(
            decode_signature_data_url("/api/v1/uploads/signatures/signature-1.png")
                .expect("signature url should be accepted")
                .is_none()
        );
    }

    #[test]
    fn rejects_non_png_signature_data_urls() {
        assert!(matches!(
            decode_signature_data_url("data:image/jpeg;base64,c2ln"),
            Err(ApiError::BadRequest(message)) if message.contains("image/png")
        ));
    }

    #[test]
    fn signature_object_key_is_extracted_from_server_urls() {
        assert_eq!(
            signature_object_key_from_url("/api/v1/uploads/signatures/signature-guest-123.png"),
            Some("signatures/signature-guest-123.png".to_string())
        );
        assert_eq!(
            signature_object_key_from_url("/uploads/signatures/signature-guest-123.png?download=1"),
            Some("signatures/signature-guest-123.png".to_string())
        );
        assert_eq!(signature_object_key_from_url("/uploads/signatures/../secret.png"), None);
        assert_eq!(
            signature_object_key_from_url("/uploads/signatures/signature-guest-123.jpg"),
            None
        );
    }

    #[tokio::test]
    async fn verifies_signature_audit_entry_digest_and_size() {
        let root = test_upload_root();
        let storage = ObjectStorage::local(&root);
        storage
            .put("signatures/signature-guest-verified.png", b"verified-signature")
            .await
            .expect("signature should be stored");

        let verification = verify_object(
            &storage,
            "signatures/signature-guest-verified.png",
            "acc6629c9e93fdd11bbc49090ea945594ea8ac3dde6438a58481fc3a762ef243",
            18,
        )
        .await
        .expect("audit entry should verify");

        assert!(verification.verified);
        assert_eq!(verification.result["verified"], true);
        assert_eq!(
            verification.result["actual_sha256"],
            "acc6629c9e93fdd11bbc49090ea945594ea8ac3dde6438a58481fc3a762ef243"
        );
        assert_eq!(verification.result["actual_byte_size"], 18);
        assert!(verification.result["verified_at"].as_str().is_some());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn detects_signature_audit_entry_digest_mismatch() {
        let root = test_upload_root();
        let storage = ObjectStorage::local(&root);
        storage
            .put("signatures/signature-guest-mismatch.png", b"actual-signature")
            .await
            .expect("signature should be stored");

        let verification = verify_object(
            &storage,
            "signatures/signature-guest-mismatch.png",
            "0000000000000000000000000000000000000000000000000000000000000000",
            16,
        )
        .await
        .expect("audit entry mismatch should return verification result");

        assert!(!verification.verified);
        assert_eq!(verification.result["verified"], false);
        assert_ne!(
            verification.result["actual_sha256"],
            verification.result["expected_sha256"]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn appends_signature_audit_entries_to_source() {
        let source = append_signature_audit_source(
            json!({"type": "user"}),
            vec![json!({"field_key": "guest_signature", "object_key": "signatures/sig.png"})],
        )
        .expect("source should accept audit entries");

        assert_eq!(source["type"], "user");
        assert_eq!(source["signature_media"]["version"], "v1");
        assert_eq!(
            source["signature_media"]["entries"][0]["object_key"],
            "signatures/sig.png"
        );
    }

    #[test]
    fn annotates_signature_audit_entries_with_actor_context() {
        let actor_id = Uuid::new_v4();
        let form_id = Uuid::new_v4();
        let record_id = Uuid::new_v4();
        let entries = annotate_signature_audit_entries(
            vec![json!({"field_key": "guest_signature", "object_key": "signatures/sig.png"})],
            "user",
            actor_id,
            "record.create",
            form_id,
            record_id,
            3,
        );

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["field_key"], "guest_signature");
        assert_eq!(entries[0]["actor_type"], "user");
        assert_eq!(entries[0]["actor_id"], actor_id.to_string());
        assert_eq!(entries[0]["operation"], "record.create");
        assert_eq!(entries[0]["form_id"], form_id.to_string());
        assert_eq!(entries[0]["record_id"], record_id.to_string());
        assert_eq!(entries[0]["schema_version"], 3);
    }

    #[test]
    fn summarizes_signature_lifecycle_status_and_events() {
        let schema = json!({
            "fields": [
                {"field_id": "fld_signature", "key": "guest_signature", "type": "signature", "signature": {"retention_days": 7}},
                {"field_id": "fld_retired", "key": "retired_signature", "type": "signature", "signature": {"retention_days": 1}},
                {"field_id": "fld_note", "key": "note", "type": "text"}
            ]
        });
        let values = json!({
            "guest_signature": "/api/v1/uploads/signatures/signature-guest-new.png",
            "retired_signature": null,
            "note": "keep"
        });
        let source = json!({
            "signature_media": {
                "version": "v1",
                "entries": [
                    {
                        "action": "materialize",
                        "field_key": "guest_signature",
                        "object_key": "signatures/signature-guest-new.png",
                        "sha256": "acc6629c9e93fdd11bbc49090ea945594ea8ac3dde6438a58481fc3a762ef243",
                        "byte_size": 18,
                        "materialized_at": "2026-06-02T00:00:00Z",
                        "actor_type": "user",
                        "actor_id": Uuid::new_v4(),
                        "operation": "record.update",
                        "schema_version": 5,
                        "reason": "Accepted delivery",
                        "consent_statement": "I confirm this signature is intentional."
                    },
                    {
                        "action": "retention_delete",
                        "field_key": "retired_signature",
                        "object_key": "signatures/signature-retired.png",
                        "retention_days": 1,
                        "deleted_at": "2026-06-03T00:00:00Z"
                    }
                ]
            }
        });

        let old = super::ReplacedSignature {
            field_key: "guest_signature".into(),
            field_id: "fld_signature".into(),
            successor: "signatures/signature-guest-new.png".into(),
            object_key: "signatures/signature-guest-old.png".into(),
            url: "/api/v1/uploads/signatures/signature-guest-old.png".into(),
            deleted_at: Some(super::Timestamp::parse_rfc3339("2026-06-09T00:00:00Z").expect("timestamp")),
            retention_days: Some(7),
        };
        let summary =
            signature_lifecycle_summary(&schema, &values, &source, &std::collections::BTreeSet::new(), &[old])
                .expect("signature lifecycle should summarize");

        assert_eq!(summary["version"], "v1");
        assert_eq!(summary["signature_field_count"], 2);
        assert_eq!(summary["event_count"], 3);
        assert_eq!(summary["materialize_count"], 1);
        assert_eq!(summary["retention_delete_count"], 1);
        assert_eq!(summary["replacement_retention_delete_count"], 1);
        assert_eq!(summary["verifiable_event_count"], 1);

        let fields = summary["fields"].as_array().expect("fields should be an array");
        let guest = fields
            .iter()
            .find(|field| field["field_key"] == "guest_signature")
            .expect("guest signature summary should exist");
        assert_eq!(guest["status"], "active_with_audit");
        assert_eq!(guest["current_object_key"], "signatures/signature-guest-new.png");
        assert_eq!(guest["retention_days"], 7);
        assert_eq!(guest["current_audit_entry_count"], 1);
        assert_eq!(guest["replacement_count"], 1);
        assert_eq!(guest["replacement_retention_delete_count"], 1);
        assert_eq!(
            guest["previous_objects"][0]["object_key"],
            "signatures/signature-guest-old.png"
        );
        assert_eq!(guest["previous_objects"][0]["deleted_at"], "2026-06-09T00:00:00Z");

        let retired = fields
            .iter()
            .find(|field| field["field_key"] == "retired_signature")
            .expect("retired signature summary should exist");
        assert_eq!(retired["status"], "retention_deleted");
        assert_eq!(retired["retention_delete_count"], 1);
        assert_eq!(
            retired["deleted_objects"][0]["object_key"],
            "signatures/signature-retired.png"
        );

        let events = summary["events"].as_array().expect("events should be an array");
        assert_eq!(events[0]["action"], "materialize");
        assert_eq!(events[0]["reason_present"], true);
        assert_eq!(events[0]["consent_statement_present"], true);
        assert_eq!(events[0]["verifiable"], true);
        let deletion = events
            .iter()
            .find(|event| event["action"] == "replacement_retention_delete")
            .expect("replacement deletion event");
        assert_eq!(deletion["happened_at"], "2026-06-09T00:00:00Z");
    }

    #[test]
    fn summarizes_signature_workflow_verification_decision() {
        let verified_audit = SignatureAuditVerificationSummary {
            result: json!({}),
            total_count: 1,
            verified_count: 1,
            failed_count: 0,
        };
        let verified_lifecycle = json!({
            "version": "v1",
            "signature_field_count": 1,
            "materialize_count": 1,
            "verifiable_event_count": 1,
            "retention_delete_count": 0,
            "replacement_retention_delete_count": 0,
            "fields": [
                {
                    "field_key": "guest_signature",
                    "status": "active_with_audit",
                    "current_audit_entry_count": 1
                }
            ],
            "events": [
                {
                    "action": "materialize",
                    "reason_present": true,
                    "consent_statement_present": true,
                    "actor_id": Uuid::new_v4().to_string(),
                    "operation": "record.update"
                }
            ]
        });

        let workflow = signature_workflow_verification_summary(&verified_audit, &verified_lifecycle);
        assert_eq!(workflow["version"], "v1");
        assert_eq!(workflow["status"], "verified");
        assert_eq!(workflow["verified"], true);
        assert_eq!(workflow["active_signature_field_count"], 1);
        assert_eq!(workflow["current_audit_entry_count"], 1);
        assert_eq!(workflow["verified_audit_count"], 1);
        assert_eq!(workflow["reasoned_event_count"], 1);
        assert_eq!(workflow["consented_event_count"], 1);
        assert_eq!(workflow["actor_attributed_event_count"], 1);
        assert_eq!(workflow["operation_attributed_event_count"], 1);

        let failed_audit = SignatureAuditVerificationSummary {
            result: json!({}),
            total_count: 1,
            verified_count: 0,
            failed_count: 1,
        };
        let failed_workflow = signature_workflow_verification_summary(&failed_audit, &verified_lifecycle);
        assert_eq!(failed_workflow["status"], "failed");
        assert_eq!(failed_workflow["verified"], false);

        let incomplete_lifecycle = json!({
            "version": "v1",
            "signature_field_count": 1,
            "materialize_count": 0,
            "verifiable_event_count": 0,
            "fields": [
                {
                    "field_key": "guest_signature",
                    "status": "active_without_audit",
                    "current_audit_entry_count": 0
                }
            ],
            "events": []
        });
        let incomplete_audit = SignatureAuditVerificationSummary {
            result: json!({}),
            total_count: 0,
            verified_count: 0,
            failed_count: 0,
        };
        let incomplete_workflow = signature_workflow_verification_summary(&incomplete_audit, &incomplete_lifecycle);
        assert_eq!(incomplete_workflow["status"], "incomplete");
        assert_eq!(incomplete_workflow["active_without_audit_count"], 1);

        let unsigned_lifecycle = json!({
            "version": "v1",
            "signature_field_count": 1,
            "materialize_count": 0,
            "verifiable_event_count": 0,
            "fields": [
                {
                    "field_key": "guest_signature",
                    "status": "empty",
                    "current_audit_entry_count": 0
                }
            ],
            "events": []
        });
        let unsigned_workflow = signature_workflow_verification_summary(&incomplete_audit, &unsigned_lifecycle);
        assert_eq!(unsigned_workflow["status"], "unsigned");
        assert_eq!(unsigned_workflow["verified"], false);
    }

    fn test_upload_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("sylvode-signature-media-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).expect("test upload root should be created");
        root
    }
}
