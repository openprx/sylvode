//! Action buttons advertised by the installed site routes and the caller's binding.
//! Only projected field values enter a button's display condition.
use serde_json::{Map, Value, json};

use super::{projection::EffectiveRead, records::Binding, session::Caller};

const TRANSITIONS_ROUTE: &str = "/api/site/v1/{slug}/bindings/{binding}/records/{id}/transitions/{key}";

pub(super) fn record_actions(
    binding: &Binding,
    caller: &Caller,
    read: &EffectiveRead,
    writable: &[String],
    values: &Value,
    owner: bool,
) -> (Vec<String>, Vec<String>) {
    let transitions = crate::catalogue::by_route("POST", TRANSITIONS_ROUTE).is_some();
    let payments = crate::catalogue::entries().any(|e| {
        e.method == crate::catalogue::Method::Post
            && e.path
                .starts_with("/api/site/v1/{slug}/bindings/{binding}/records/{id}/fields/")
            && e.path.ends_with("/start")
    });
    if !transitions && !payments {
        return (vec![], vec![]);
    }
    let mut choices = Vec::new();
    let mut charges = Vec::new();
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
        if !transitions || !writable.iter().any(|k| k == key) {
            continue;
        }
        for action in f.get("transitions").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = action.get("key").and_then(Value::as_str) else {
                continue;
            };
            let actor = action.get("actors").and_then(Value::as_array).is_some_and(|roles| {
                roles.iter().any(|r| {
                    (r == "owner" && owner && owner_actions.is_some_and(|a| a.iter().any(|v| v == name)))
                        || caller
                            .operator
                            .as_ref()
                            .is_some_and(|op| r == op.workspace_role.as_str())
                })
            });
            let current = values.get(key);
            if actor
                && action
                    .get("from")
                    .and_then(Value::as_array)
                    .is_some_and(|from| current.is_some_and(|v| from.contains(v)))
                && action
                    .get("requires")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .all(|k| {
                        k.as_str().is_some_and(|k| {
                            !read.masked.contains(k) && !crate::forms::values::is_missing(values.get(k))
                        })
                    })
                && display_guard(action, key, values, read, caller)
            {
                choices.push(name.to_owned());
            }
        }
    }
    (choices, charges)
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
