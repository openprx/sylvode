//! Action buttons advertised by the installed site routes and the caller's binding.
//! Only projected field values enter a button's display condition.
use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::{projection::EffectiveRead, records::Binding, session::Caller};

pub(super) struct RecordActions {
    pub(super) transitions: Vec<String>,
    pub(super) payment_fields: Vec<String>,
    pub(super) transition_requires: BTreeMap<String, Vec<String>>,
}

pub(super) fn record_actions(
    binding: &Binding,
    caller: &Caller,
    read: &EffectiveRead,
    writable: &[String],
    values: &Value,
    owner: bool,
) -> RecordActions {
    let payments = caller.admit("site.records.update/payment_start").is_ok() && crate::forms::payments::mock_enabled();
    let mut choices = Vec::new();
    let mut charges = Vec::new();
    let mut transition_requires: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let owner_actions = crate::forms::relation_v2::owner::definition(&binding.form.schema)
        .and_then(|f| f.pointer("/owner_can/transitions"))
        .and_then(Value::as_array);
    for f in binding
        .form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(key) = f.get("key").and_then(Value::as_str) else {
            continue;
        };
        if !read.allows(key) || read.masked.contains(key) {
            continue;
        }
        if payments
            && owner
            && f.get("type").and_then(Value::as_str) == Some("payment")
            && values
                .get(key)
                .and_then(|v| v.get("status"))
                .and_then(Value::as_str)
                .is_none_or(|s| s == "none")
        {
            charges.push(key.to_owned());
        }
        if !writable.iter().any(|k| k == key) {
            continue;
        }
        for action in f.get("transitions").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = action.get("key").and_then(Value::as_str) else {
                continue;
            };
            let actor = action.get("actors").and_then(Value::as_array).is_some_and(|roles| {
                roles.iter().any(|r| match r.as_str() {
                    Some("system") | None => false,
                    Some("owner") => owner && owner_actions.is_some_and(|a| a.iter().any(|v| v == name)),
                    Some(role) => caller.operator.as_ref().is_some_and(|op| role == op.workspace_role),
                })
            });
            let current = values.get(key);
            let mut missing_writable = Vec::new();
            let requires_ok = action
                .get("requires")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .all(|k| {
                    let Some(k) = k.as_str() else {
                        return false;
                    };
                    if read.masked.contains(k) {
                        return false;
                    }
                    if !crate::forms::values::is_missing(values.get(k)) {
                        return true;
                    }
                    if writable.iter().any(|w| w == k) {
                        missing_writable.push(k.to_owned());
                        return true;
                    }
                    false
                });
            if actor
                && action
                    .get("from")
                    .and_then(Value::as_array)
                    .is_some_and(|from| current.is_some_and(|v| from.contains(v)))
                && requires_ok
                && display_guard(action, key, values, read, caller)
            {
                if !missing_writable.is_empty() {
                    transition_requires.insert(name.to_owned(), missing_writable);
                }
                choices.push(name.to_owned());
            }
        }
    }
    RecordActions {
        transitions: choices,
        payment_fields: charges,
        transition_requires,
    }
}

fn display_guard(action: &Value, key: &str, values: &Value, read: &EffectiveRead, caller: &Caller) -> bool {
    let Some(guard) = action.get("guard") else { return true };
    let Some(program) = guard
        .as_str()
        .and_then(|s| sv_rules::compile(s, sv_rules::Env::FieldRule).ok())
    else {
        return false;
    };
    let prior: Map<String, Value> = values
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| !read.masked.contains(*k))
        .map(|(k, v)| {
            (
                k.clone(),
                v.get("decimal").or_else(|| v.get("value")).unwrap_or(v).clone(),
            )
        })
        .collect();
    if ["prior", "record"].into_iter().any(|var| {
        program
            .variable_keys(var)
            .is_none_or(|keys| keys.iter().any(|k| !prior.contains_key(k)))
    }) {
        return false;
    }
    let mut next = prior.clone();
    let Some(to) = action.get("to") else { return false };
    next.insert(key.to_owned(), to.clone());
    let vars = sv_rules::Vars::new()
        .with("value", to.clone())
        .with("record", Value::Object(next))
        .with("prior", Value::Object(prior))
        .with("now", json!(platform::timestamp::Timestamp::now().unix_timestamp()))
        .with(
            "user",
            caller.operator.as_ref().map_or_else(
                || json!({"role":"site_visitor","id":null}),
                |op| json!({"role":op.workspace_role,"id":op.user_id}),
            ),
        );
    program.eval_bool(&vars).unwrap_or(false)
}
