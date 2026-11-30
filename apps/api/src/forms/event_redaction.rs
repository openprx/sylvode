//! Field level read permissions for form business events.
//!
//! Event payloads are written by many producers and embed record field values in more shapes than
//! a key name allow list can track: raw maps (`values`), rendered strings (`title`, interpolated
//! from every field of the record), bare values promoted to the top level (`order.table_changed`)
//! and audit trails (`source.signature_media`). Guessing which key holds a value has already
//! failed once, so the rule here is inverted: a reader that is denied at least one field only sees
//! the payload keys its event type explicitly declares. Everything else - including keys a future
//! producer adds - is withheld, and `every_emitted_form_event_type_declares_a_payload_policy`
//! fails the build when a producer emits an event type that has no declaration at all.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::read_policy::{RecordReadPolicy, reduce_relation_value};

/// Marker inserted into a payload, source or metadata object whenever field level read permissions
/// removed something, so a client can tell "the producer never wrote this" from "you may not see it".
pub const EVENT_REDACTED_MARKER: &str = "field_permission_redacted";

/// Event `source` keys that never carry record field values. Everything else (client supplied
/// source objects, `signature_media` audit entries) is withheld from restricted readers.
const SAFE_EVENT_SOURCE_KEYS: [&str; 3] = ["type", "actor_id", "origin_event"];

/// Event `metadata` keys written by `insert_form_event`. Metadata is generated server side, but it
/// is filtered with the same allow list so a future producer cannot widen it silently.
const SAFE_EVENT_METADATA_KEYS: [&str; 4] = ["form_id", "form_key", "record_id", "derived_from"];

/// Payload key of a record event that lists `{key, op}` for each secret field the write set,
/// replaced or cleared: keys and operations only, never a value.
pub const SECRET_CHANGES_KEY: &str = "secret_changes";

/// What a single event type may expose to a reader with field level read denials.
pub struct EventPayloadPolicy {
    /// Payload keys that carry no record field value, raw or rendered.
    pub public_keys: &'static [&'static str],
    /// Payload keys holding a `{field_key: value}` map, kept minus the denied fields.
    pub value_maps: &'static [&'static str],
}

const fn public_payload(public_keys: &'static [&'static str]) -> EventPayloadPolicy {
    EventPayloadPolicy {
        public_keys,
        value_maps: &[],
    }
}

const fn record_payload(
    public_keys: &'static [&'static str],
    value_maps: &'static [&'static str],
) -> EventPayloadPolicy {
    EventPayloadPolicy {
        public_keys,
        value_maps,
    }
}

/// Declared exposure for every event type emitted by `routes::form`.
///
/// Adding a producer without adding an entry here is a test failure, and at runtime an undeclared
/// event type withholds its whole payload from restricted readers instead of leaking it.
pub const FORM_EVENT_PAYLOAD_POLICIES: &[(&str, EventPayloadPolicy)] = &[
    ("form.created", public_payload(&["form_id", "key", "name"])),
    (
        "form.duplicated",
        public_payload(&[
            "form_id",
            "key",
            "name",
            "source_form_id",
            "source_form_key",
            "copied_view_count",
        ]),
    ),
    (
        "form.created_from_template",
        public_payload(&["form_id", "key", "name", "scenario_template_key"]),
    ),
    ("form.updated", public_payload(&["form_id", "key", "changed_fields"])),
    ("form.archived", public_payload(&["form_id", "key", "name"])),
    ("form.restored", public_payload(&["form_id", "key", "name"])),
    (
        "form.view.created",
        public_payload(&["form_id", "view_id", "key", "view_type"]),
    ),
    (
        "form.view.updated",
        public_payload(&["form_id", "view_id", "key", "view_type", "changed_fields"]),
    ),
    (
        "form.view.archived",
        public_payload(&["form_id", "view_id", "key", "view_type"]),
    ),
    (
        "form.import_mapping_template.saved",
        public_payload(&["template_id", "header_signature", "shared"]),
    ),
    (
        "form.import_mapping_template.archived",
        public_payload(&["template_id", "header_signature", "shared"]),
    ),
    (
        "form.permissions.updated",
        public_payload(&["form_id", "updated_subjects"]),
    ),
    (
        "form.attachment.created",
        public_payload(&["attachment_id", "field_key"]),
    ),
    (
        "form.attachment.archived",
        public_payload(&["attachment_id", "field_key"]),
    ),
    (
        "form.attachment.restored",
        public_payload(&["attachment_id", "field_key"]),
    ),
    (
        "form.record.created",
        record_payload(&["record_id", SECRET_CHANGES_KEY], &["values"]),
    ),
    (
        "form.record.updated",
        record_payload(&["record_id", SECRET_CHANGES_KEY], &["values"]),
    ),
    ("form.record.recalculated", record_payload(&["record_id"], &["values"])),
    (
        "form.record.child_aggregate.updated",
        record_payload(&["record_id"], &["values"]),
    ),
    // `title` is rendered from every field of the record, so it never survives a read denial.
    ("form.record.archived", public_payload(&["record_id"])),
    ("form.record.restored", public_payload(&["record_id"])),
    ("form.record.transitioned", record_payload(&["record_id"], &["values"])),
    ("form.record.relation_changed", public_payload(&["record_id"])),
    ("form.record.linked", public_payload(&["link_id"])),
    (
        "form.record.child_created",
        public_payload(&["link_id", "parent_record_id", "child_record_id", "relation_key"]),
    ),
    // `body` is the comment the actor typed, not a record field value.
    (
        "form.record.comment.created",
        public_payload(&["record_id", "comment_id", "body"]),
    ),
    (
        "form.record.signature.retention_deleted",
        record_payload(
            &[
                "record_id",
                "deleted_count",
                "value_deleted_count",
                "replacement_deleted_count",
            ],
            &["values"],
        ),
    ),
    // The top level `table_id` / `previous_table_id` are bare field values and are withheld; the
    // permitted part of the same information survives inside `values`.
    ("order.table_changed", record_payload(&["record_id"], &["values"])),
    ("print_job.created", record_payload(&["record_id"], &["values"])),
];

/// Event type prefixes owned by the form module. Literals in `routes::form` that look like one of
/// these and are not a permission action must be declared in the policy table.
pub const FORM_EVENT_TYPE_PREFIXES: [&str; 3] = ["form.", "order.", "print_job."];

/// The form events the event dispatcher delivers to webhook subscribers.
pub const DELIVERED_FORM_EVENT_TYPES: [&str; 4] = [
    "form.record.created",
    "form.record.updated",
    "form.record.archived",
    "form.record.restored",
];

/// Whether `event_type` is delivered to webhook subscribers by the event dispatcher.
pub fn is_delivered_form_event(event_type: &str) -> bool {
    DELIVERED_FORM_EVENT_TYPES.contains(&event_type)
}

/// The payload and source a webhook receiver gets for a delivered form event, `None` for any other
/// event type.
///
/// A webhook is workspace wide, so field level read permissions cannot be applied to its body:
/// the payload names the form, the record and the keys of the fields that changed, and never a
/// value. The keys come from the event's metadata (`changed_fields`, written next to the event),
/// the source keeps only the keys that cannot carry a value.
pub fn delivery_parts(event_type: &str, payload: &Value, metadata: &Value, source: &Value) -> Option<(Value, Value)> {
    if !is_delivered_form_event(event_type) {
        return None;
    }
    let record_id = payload.get("record_id").or_else(|| metadata.get("record_id"));
    let changed_fields: Vec<Value> = metadata
        .get("changed_fields")
        .and_then(Value::as_array)
        .map(|keys| keys.iter().filter(|key| key.is_string()).cloned().collect())
        .unwrap_or_default();
    let mut delivered = Map::new();
    delivered.insert(
        "form_id".to_string(),
        metadata.get("form_id").cloned().unwrap_or(Value::Null),
    );
    delivered.insert(
        "form_key".to_string(),
        metadata.get("form_key").cloned().unwrap_or(Value::Null),
    );
    delivered.insert("record_id".to_string(), record_id.cloned().unwrap_or(Value::Null));
    delivered.insert("changed_fields".to_string(), Value::Array(changed_fields));
    let safe_source: Map<String, Value> = source
        .as_object()
        .map(|entries| {
            entries
                .iter()
                .filter(|(key, _)| SAFE_EVENT_SOURCE_KEYS.contains(&key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default();
    Some((Value::Object(delivered), Value::Object(safe_source)))
}

pub fn event_payload_policy(event_type: &str) -> Option<&'static EventPayloadPolicy> {
    FORM_EVENT_PAYLOAD_POLICIES
        .iter()
        .find(|(declared, _)| *declared == event_type)
        .map(|(_, policy)| policy)
}

/// Historical values may predate link-only storage or the removal of a field.
pub(crate) async fn historical_relation_keys(
    db: &impl sea_orm::ConnectionTrait,
    form: &crate::routes::form::FormResponse,
) -> Result<BTreeSet<String>, crate::error::ApiError> {
    use sea_orm::{DbBackend, Statement};
    let rows=db.query_all(Statement::from_sql_and_values(DbBackend::Postgres,
        "SELECT DISTINCT d->>'key' AS key FROM form_schema_versions v CROSS JOIN LATERAL jsonb_array_elements(v.schema->'fields') d WHERE v.form_id=$1 AND ((d->>'type'='relation' AND d#>>'{relation,relation_type}' IS DISTINCT FROM 'parent_child') OR (d->>'type'='lookup' AND d#>>'{lookup,mode}'='live')) AND d->>'key' IS NOT NULL",
        [form.id.into()])).await?;
    let mut keys = rows
        .iter()
        .map(|r| r.try_get("", "key"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    keys.extend(super::relation_v2::virtual_fields(&form.schema).filter_map(|f| f["key"].as_str().map(str::to_owned)));
    Ok(keys)
}

pub(crate) async fn filter_relation_history(
    db: &impl sea_orm::ConnectionTrait,
    form: &crate::routes::form::FormResponse,
    reader: &super::relation_v2::Reader<'_>,
    keys: &BTreeSet<String>,
    kind: &str,
    payload: &mut Value,
) -> Result<(), crate::error::ApiError> {
    let Some(data) = payload.as_object_mut() else {
        return Ok(());
    };
    if let Some(values) = data.get_mut("values").and_then(Value::as_object_mut) {
        values.retain(|k, _| {
            !keys.contains(k)
                && form
                    .schema
                    .get("fields")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|f| f["key"] == k.as_str())
        });
    }
    if !keys.is_empty() {
        data.remove("title");
        if keys.contains("table_id") {
            data.remove("table_id");
            data.remove("previous_table_id");
        }
    }
    if kind == "form.record.child_created"
        && let Some(id) = data
            .get("child_record_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok())
    {
        match super::relation_v2::resolve_record(db, reader, form, id).await {
            Ok(_) => {}
            Err(crate::error::ApiError::Coded {
                code: "relation_not_readable",
                ..
            }) => {
                data.remove("child_record_id");
                data.remove("link_id");
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}
/// Strip everything the `reader` policy hides from an event payload.
///
/// An unrestricted reader gets it unchanged; otherwise only declared keys survive (a payload `title` is never declared), denied keys are
/// removed at any depth and restricted relation values are reduced to their reference.
pub fn redact_event_payload(event_type: &str, payload: Value, reader: &RecordReadPolicy) -> Value {
    if reader.is_unrestricted() {
        return payload;
    }
    let Some(policy) = event_payload_policy(event_type) else {
        return withheld_object();
    };
    let Value::Object(entries) = payload else {
        return withheld_object();
    };
    let mut kept = Map::new();
    let mut redacted = false;
    for (key, value) in entries {
        if key == SECRET_CHANGES_KEY && policy.public_keys.contains(&SECRET_CHANGES_KEY) {
            // Public, but only the entries of secret fields this reader may read.
            let (value, trimmed) = readable_secret_changes(value, reader);
            redacted |= trimmed;
            kept.insert(key, value);
        } else if policy.public_keys.contains(&key.as_str()) {
            kept.insert(key, value);
        } else if policy.value_maps.contains(&key.as_str()) {
            match value {
                Value::Object(map) => {
                    kept.insert(key, Value::Object(map));
                }
                // A value map that is not a map has an unexpected shape; withhold it rather than
                // guess what it carries.
                _ => redacted = true,
            }
        } else {
            redacted = true;
        }
    }
    let mut payload = Value::Object(kept);
    redacted |= redact_deep(&mut payload, reader);
    mark_redacted(payload, redacted)
}

/// The `secret_changes` entries of fields the reader may read; whether any entry was dropped.
fn readable_secret_changes(value: Value, reader: &RecordReadPolicy) -> (Value, bool) {
    let Value::Array(items) = value else {
        return (Value::Array(Vec::new()), true);
    };
    let before = items.len();
    let kept: Vec<Value> = items
        .into_iter()
        .filter(|item| {
            item.get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| !reader.denied_read_fields().contains(key))
        })
        .collect();
    let trimmed = kept.len() != before;
    (Value::Array(kept), trimmed)
}

/// Strip everything a restricted reader may not see from an event `source` object.
pub fn redact_event_source(source: Value, policy: &RecordReadPolicy) -> Value {
    retain_allowed_keys(source, &SAFE_EVENT_SOURCE_KEYS, policy)
}

/// Strip everything a restricted reader may not see from an event `metadata` object.
pub fn redact_event_metadata(metadata: Value, policy: &RecordReadPolicy) -> Value {
    retain_allowed_keys(metadata, &SAFE_EVENT_METADATA_KEYS, policy)
}

fn retain_allowed_keys(value: Value, allowed_keys: &[&str], policy: &RecordReadPolicy) -> Value {
    if policy.is_unrestricted() {
        return value;
    }
    let Value::Object(entries) = value else {
        return withheld_object();
    };
    let mut kept = Map::new();
    let mut redacted = false;
    for (key, value) in entries {
        if allowed_keys.contains(&key.as_str()) {
            kept.insert(key, value);
        } else {
            redacted = true;
        }
    }
    let mut value = Value::Object(kept);
    redacted |= redact_deep(&mut value, policy);
    mark_redacted(value, redacted)
}

fn withheld_object() -> Value {
    let mut object = Map::new();
    object.insert(EVENT_REDACTED_MARKER.to_string(), Value::Bool(true));
    Value::Object(object)
}

fn mark_redacted(mut value: Value, redacted: bool) -> Value {
    if redacted && let Some(object) = value.as_object_mut() {
        object.insert(EVENT_REDACTED_MARKER.to_string(), Value::Bool(true));
    }
    value
}

/// Remove every entry keyed by a denied field from an already pruned document, and reduce every
/// entry keyed by a restricted relation field to `{record_id, form_key}`. The walk is iterative so
/// a deeply nested document cannot exhaust the stack.
fn redact_deep(value: &mut Value, policy: &RecordReadPolicy) -> bool {
    let mut removed = false;
    let mut pending: Vec<&mut Value> = vec![value];
    while let Some(node) = pending.pop() {
        match node {
            Value::Object(entries) => {
                for denied_key in policy.denied_read_fields() {
                    if entries.remove(denied_key).is_some() {
                        removed = true;
                    }
                }
                for (key, entry) in entries.iter_mut() {
                    if policy.restricted_relation_fields().contains(key) {
                        let before = entry.clone();
                        reduce_relation_value(entry);
                        removed |= *entry != before;
                    }
                }
                pending.extend(entries.values_mut());
            }
            Value::Array(items) => pending.extend(items.iter_mut()),
            _ => {}
        }
    }
    removed
}

/// Collect every string literal of `source` that looks like a form event type.
#[cfg(test)]
fn event_type_literals(source: &str) -> BTreeSet<String> {
    let mut literals = BTreeSet::new();
    let mut chars = source.chars();
    while let Some(character) = chars.next() {
        if character != '"' {
            continue;
        }
        let mut literal = String::new();
        loop {
            match chars.next() {
                Some('\\') => {
                    if chars.next().is_none() {
                        break;
                    }
                    literal.push('\\');
                }
                Some('"') | None => break,
                Some(other) => literal.push(other),
            }
        }
        if looks_like_event_type(&literal) {
            literals.insert(literal);
        }
    }
    literals
}

#[cfg(test)]
fn looks_like_event_type(literal: &str) -> bool {
    if !FORM_EVENT_TYPE_PREFIXES
        .iter()
        .any(|prefix| literal.starts_with(prefix))
    {
        return false;
    }
    literal.chars().all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_' || character == '.'
    })
}

#[cfg(test)]
mod tests {
    use super::{
        DELIVERED_FORM_EVENT_TYPES, EVENT_REDACTED_MARKER, FORM_EVENT_PAYLOAD_POLICIES, delivery_parts,
        event_payload_policy, event_type_literals, redact_event_metadata, redact_event_payload, redact_event_source,
    };
    use crate::forms::{permissions::FORM_PERMISSION_ACTIONS, read_policy::RecordReadPolicy};
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    fn set(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|key| (*key).to_string()).collect()
    }

    fn denied(keys: &[&str]) -> RecordReadPolicy {
        RecordReadPolicy::new(String::new(), set(keys), BTreeSet::new())
    }

    #[test]
    fn a_restricted_relation_alone_drops_the_payload_title_and_reduces_nested_snapshots() {
        let policy = RecordReadPolicy::new(String::new(), BTreeSet::new(), set(&["customer"]));
        let payload = json!({
            "record_id": "r1",
            "title": "Ada ACME 9000",
            "values": {
                "name": "Ada",
                "customer": {"record_id": "c1", "form_key": "c", "title": "ACME 9000", "label": "x"},
                "nested": {"customer": [{"record_id": "c2", "display": "9000"}]}
            }
        });

        let filtered = redact_event_payload("form.record.updated", payload, &policy);

        assert!(filtered.get("title").is_none());
        assert_eq!(filtered.pointer("/values/name"), Some(&json!("Ada")));
        assert_eq!(
            filtered.pointer("/values/customer"),
            Some(&json!({"record_id": "c1", "form_key": "c"}))
        );
        assert_eq!(
            filtered.pointer("/values/nested/customer"),
            Some(&json!([{"record_id": "c2"}]))
        );
        assert!(!filtered.to_string().contains("9000"));
    }

    #[test]
    fn a_delivered_form_event_carries_ids_and_field_keys_never_values() {
        let payload = json!({ "record_id": "r1", "values": { "salary": 9000 }, "title": "Ada earns 9000" });
        let metadata = json!({ "form_id": "f1", "form_key": "staff", "record_id": "r1", "changed_fields": ["salary"] });
        let source = json!({ "type": "user", "actor_id": "u1", "signature_media": { "entries": [{ "url": "/x" }] } });
        let (body, safe_source) =
            delivery_parts("form.record.updated", &payload, &metadata, &source).expect("delivered type");
        assert_eq!(
            body,
            json!({ "form_id": "f1", "form_key": "staff", "record_id": "r1", "changed_fields": ["salary"] })
        );
        assert_eq!(safe_source, json!({ "type": "user", "actor_id": "u1" }));
        assert!(!body.to_string().contains("9000") && !body.to_string().contains("Ada"));
        // Archive and restore changed no field; any other type is not handled here.
        let (archived, _) = delivery_parts("form.record.archived", &payload, &json!({}), &source).expect("delivered");
        assert_eq!(archived.get("changed_fields"), Some(&json!([])));
        assert!(delivery_parts("form.record.recalculated", &payload, &metadata, &source).is_none());
    }

    #[test]
    fn every_delivered_form_event_type_declares_a_payload_policy() {
        for event_type in DELIVERED_FORM_EVENT_TYPES {
            assert!(event_payload_policy(event_type).is_some(), "{event_type}");
        }
    }

    #[test]
    fn readers_without_denials_see_the_untouched_event() {
        let payload = json!({ "record_id": "r1", "title": "Alice earns 9000", "values": { "salary": 9000 } });
        let filtered = redact_event_payload(
            "form.record.archived",
            payload.clone(),
            &RecordReadPolicy::unrestricted(String::new()),
        );
        assert_eq!(filtered, payload);
    }

    #[test]
    fn archived_record_event_withholds_the_rendered_title() {
        let payload = json!({ "record_id": "r1", "title": "Alice earns 9000" });
        let filtered = redact_event_payload("form.record.archived", payload, &denied(&["salary"]));
        assert_eq!(filtered.get("record_id"), Some(&json!("r1")));
        assert!(filtered.get("title").is_none());
        assert_eq!(filtered.get(EVENT_REDACTED_MARKER), Some(&json!(true)));
    }

    #[test]
    fn restored_record_event_withholds_the_rendered_title() {
        let payload = json!({ "record_id": "r1", "title": "Alice earns 9000" });
        let filtered = redact_event_payload("form.record.restored", payload, &denied(&["salary"]));
        assert!(filtered.get("title").is_none());
    }

    #[test]
    fn order_table_change_withholds_top_level_field_values() {
        let payload = json!({
            "record_id": "r1",
            "previous_table_id": "T1",
            "table_id": "T2",
            "values": { "table_id": "T2", "guests": 4 }
        });
        let filtered = redact_event_payload("order.table_changed", payload, &denied(&["table_id"]));
        assert!(filtered.get("table_id").is_none());
        assert!(filtered.get("previous_table_id").is_none());
        assert_eq!(
            filtered.get("values").and_then(|values| values.get("guests")),
            Some(&json!(4))
        );
        assert!(
            filtered
                .get("values")
                .and_then(|values| values.get("table_id"))
                .is_none()
        );
    }

    #[test]
    fn signature_audit_entries_are_withheld_from_the_event_source() {
        let source = json!({
            "type": "user",
            "actor_id": "a1",
            "signature_media": {
                "entries": [{
                    "field_key": "signature",
                    "url": "/api/v1/uploads/signatures/signature-signature-1.png",
                    "previous_url": "/api/v1/uploads/signatures/signature-signature-0.png",
                    "reason": "approved by the CFO"
                }]
            }
        });
        let filtered = redact_event_source(source, &denied(&["signature"]));
        assert_eq!(filtered.get("type"), Some(&json!("user")));
        assert!(filtered.get("signature_media").is_none());
        assert_eq!(filtered.get(EVENT_REDACTED_MARKER), Some(&json!(true)));
    }

    #[test]
    fn client_supplied_source_keys_are_withheld() {
        let source = json!({ "type": "user", "imported_row": { "salary": 9000 } });
        let filtered = redact_event_source(source, &denied(&["salary"]));
        assert!(filtered.get("imported_row").is_none());
    }

    #[test]
    fn metadata_keeps_only_the_generated_keys() {
        let metadata = json!({ "form_id": "f1", "record_id": "r1", "extra": "leak" });
        let filtered = redact_event_metadata(metadata, &denied(&["salary"]));
        assert_eq!(filtered.get("form_id"), Some(&json!("f1")));
        assert!(filtered.get("extra").is_none());
    }

    #[test]
    fn undeclared_event_type_withholds_the_whole_payload() {
        let payload = json!({ "record_id": "r1", "salary_snapshot": 9000 });
        let filtered = redact_event_payload("form.record.invented_by_a_new_producer", payload, &denied(&["salary"]));
        assert_eq!(filtered, json!({ EVENT_REDACTED_MARKER: true }));
    }

    #[test]
    fn value_maps_keep_permitted_fields() {
        let payload = json!({ "record_id": "r1", "values": { "salary": 9000, "name": "Alice" } });
        let filtered = redact_event_payload("form.record.updated", payload, &denied(&["salary"]));
        assert_eq!(
            filtered.get("values"),
            Some(&json!({ "name": "Alice" })),
            "permitted fields must survive"
        );
        assert_eq!(filtered.get(EVENT_REDACTED_MARKER), Some(&json!(true)));
    }

    #[test]
    fn denied_keys_are_removed_at_any_depth_of_a_kept_subtree() {
        let payload = json!({
            "record_id": "r1",
            "values": { "rows": [{ "salary": 9000, "name": "Alice" }] }
        });
        let filtered = redact_event_payload("form.record.created", payload, &denied(&["salary"]));
        let serialized = filtered.to_string();
        assert!(!serialized.contains("salary"), "denied key survived: {serialized}");
        assert!(serialized.contains("Alice"));
    }

    #[test]
    fn non_object_payloads_are_withheld() {
        let filtered = redact_event_payload("form.record.created", json!(["leak"]), &denied(&["salary"]));
        assert_eq!(filtered, json!({ EVENT_REDACTED_MARKER: true }));
    }

    #[test]
    fn policy_table_declares_each_event_type_once() {
        let mut seen = BTreeSet::new();
        for (event_type, _) in FORM_EVENT_PAYLOAD_POLICIES {
            assert!(seen.insert(*event_type), "duplicate policy for {event_type}");
        }
    }

    /// Enumerates every form event type literal in `routes::form` and fails when a producer emits
    /// one that no policy declares, so a new payload key can never be added unnoticed.
    #[test]
    fn every_emitted_form_event_type_declares_a_payload_policy() {
        let source = concat!(
            include_str!("../routes/form.rs"),
            "\n",
            include_str!("../routes/form/records.rs"),
            include_str!("../routes/form/relations.rs"),
            include_str!("relation_v2/write.rs"),
            "\n",
            include_str!("../routes/form/jobs.rs"),
            "\n",
            include_str!("../routes/form/attachments.rs"),
            "\n",
            include_str!("signature_objects/worker.rs")
        );
        let literals = event_type_literals(source);
        assert!(
            literals.len() > 20,
            "event type scan found too few literals: {}",
            literals.len()
        );
        let undeclared: Vec<&String> = literals
            .iter()
            .filter(|literal| !FORM_PERMISSION_ACTIONS.contains(&literal.as_str()))
            .filter(|literal| event_payload_policy(literal).is_none())
            .collect();
        assert!(
            undeclared.is_empty(),
            "these event types are emitted by routes::form but declare no payload policy: {undeclared:?}"
        );
    }

    #[test]
    fn event_type_scan_reads_literals_and_ignores_other_strings() {
        let source = r#"
            insert_form_event(&tx, &form, None, "form.example.created", actor, source, json!({}));
            let message = "not an event type";
            let escaped = "quote \" inside";
            let action = "form.view";
        "#;
        let literals = event_type_literals(source);
        assert!(literals.contains("form.example.created"));
        assert!(literals.contains("form.view"));
        assert!(!literals.contains("not an event type"));
    }

    #[test]
    fn declared_policies_are_reachable() {
        assert!(event_payload_policy("form.record.created").is_some());
        assert!(event_payload_policy("nope").is_none());
    }

    #[test]
    fn payload_stays_an_object_after_redaction() {
        let filtered: Value =
            redact_event_payload("form.record.linked", json!({ "link_id": "l1" }), &denied(&["salary"]));
        assert!(filtered.is_object());
    }
}
