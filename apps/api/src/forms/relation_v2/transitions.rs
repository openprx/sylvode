//! State machines and counters are capabilities of existing scalar fields.
use super::{Reader, Refusal, key, owner};
use crate::{
    error::ApiError,
    forms::{rules::WriteContext, types::DefError},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use sv_rules::{Env, Vars};
use uuid::Uuid;

pub(super) fn fields(schema: &Value) -> impl Iterator<Item = &Value> {
    schema["fields"].as_array().into_iter().flatten()
}

fn contains(list: &Value, value: &Value) -> bool {
    list.as_array().is_some_and(|items| items.contains(value))
}

pub fn denied() -> ApiError {
    ApiError::Coded {
        status: 422,
        code: "transition_not_allowed",
        message: "transition not allowed".into(),
        details: None,
    }
}

pub(super) fn seconds(after: &str) -> Option<i64> {
    let n = after.get(..after.len().checked_sub(1)?)?;
    let unit = match after.as_bytes().last()? {
        b's' => 1,
        b'm' => 60,
        b'h' => 3600,
        b'd' => 86400,
        _ => return None,
    };
    n.bytes().all(|c| c.is_ascii_digit()).then_some(())?;
    n.parse::<i32>()
        .ok()?
        .checked_mul(unit)
        .filter(|n| *n > 0)
        .map(i64::from)
}

fn strings(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|a| !a.is_empty() && a.len() <= 200 && a.iter().all(|s| s.as_str().is_some_and(|s| !s.is_empty())))
}

pub(super) fn check_field(f: &Value, schema: &Value) -> Result<(), DefError> {
    let bad = |p| DefError::invalid(p, "invalid field capability");
    if let Some(cfg) = f.get("counter")
        && (f["type"] != "integer"
            || cfg.as_object().is_none_or(|o| {
                o.iter()
                    .any(|(k, v)| !matches!(k.as_str(), "min" | "max") || !v.is_i64())
            })
            || cfg["min"].as_i64().zip(cfg["max"].as_i64()).is_some_and(|(a, b)| a > b))
    {
        return Err(bad("/counter"));
    }
    if f.get("initial").is_some() || f.get("transitions").is_some() {
        let table = f["transitions"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 200)
            .ok_or_else(|| bad("/transitions"))?;
        if f["type"] != "single_select"
            || !f["initial"].is_string()
            || !contains(&f["options"], &f["initial"])
            || f.get("default").is_some()
        {
            return Err(bad("/initial"));
        }
        let mut keys = BTreeSet::new();
        for def in fields(schema) {
            for t in def["transitions"].as_array().into_iter().flatten() {
                let name = t["key"]
                    .as_str()
                    .filter(|k| crate::forms::schema::normalize_key(k).is_ok_and(|n| n == *k))
                    .ok_or_else(|| bad("/transitions/key"))?;
                if !keys.insert(name) {
                    return Err(bad("/transitions/key"));
                }
            }
        }
        for t in table {
            if !strings(&t["from"])
                || !contains(&f["options"], &t["to"])
                || contains(&t["from"], &t["to"])
                || t["from"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|v| !contains(&f["options"], v))
                || !strings(&t["actors"])
                || t.get("requires").is_some_and(|r| {
                    r.as_array()
                        .is_none_or(|ks| ks.iter().any(|k| !fields(schema).any(|f| f["key"] == *k)))
                })
                || t.get("guard")
                    .is_some_and(|g| sv_rules::compile(g.as_str().unwrap_or_default(), Env::FieldRule).is_err())
                || t.get("after").is_some_and(|v| {
                    v.as_str().and_then(seconds).is_none() || !contains(&t["actors"], &json!("system"))
                })
            {
                return Err(bad("/transitions"));
            }
        }
    }
    if (f.get("counter").is_some() || f.get("transitions").is_some())
        && (["conditional", "formula"].iter().any(|k| f.get(k).is_some())
            || ["normalize", "transform"].iter().any(|k| {
                f.get("rules")
                    .and_then(|r| r.get(k))
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
            }))
    {
        return Err(bad("/rules"));
    }
    if let Some(effects) = f.get("effects")
        && (!super::is_relation(f)
            || effects
                .as_array()
                .is_none_or(|a| a.is_empty() || a.len() > 200 || !a.iter().all(valid_effect) || !reversals_pair(a)))
    {
        return Err(bad("/effects"));
    }
    Ok(())
}

/// A state effect on the counter a create/link effect changes undoes that recorded application,
/// so it must be recognisably its opposite. An unpaired one would apply a fresh delta on top of
/// the receipt instead, so the schema refuses it.
fn reversals_pair(effects: &[Value]) -> bool {
    let program = |e: &Value| sv_rules::compile(e["delta"].as_str().unwrap_or_default(), Env::Computed).ok();
    effects
        .iter()
        .filter(|e| e["when"].as_str().is_some_and(|w| w.starts_with("state:")))
        .all(|reverse| {
            let target = super::effects::canonical(reverse.get("target_field"));
            let forwards: Vec<_> = effects
                .iter()
                .filter(|e| matches!(e["when"].as_str(), Some("create" | "link")))
                .filter(|e| super::effects::canonical(e.get("target_field")) == target)
                .collect();
            forwards.is_empty()
                || program(reverse).is_some_and(|r| {
                    forwards
                        .iter()
                        .any(|e| program(e).is_some_and(|p| p.opposite_delta(&r)))
                })
        })
}

fn valid_effect(effect: &Value) -> bool {
    let Some(when) = effect["when"].as_str() else {
        return false;
    };
    (matches!(when, "link" | "create") || when.strip_prefix("state:").is_some_and(|s| !s.is_empty()))
        && effect["target_field"].as_str().is_some_and(|name| !name.is_empty())
        && sv_rules::compile(effect["delta"].as_str().unwrap_or_default(), Env::Computed).is_ok()
}

pub fn patch(schema: &Value, name: &str) -> Result<Value, ApiError> {
    for f in fields(schema) {
        if let Some(t) = f["transitions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["key"] == name)
        {
            return Ok(json!({(key(f,"key")?):t["to"]}));
        }
    }
    Err(denied())
}

fn is_admin(reader: &Reader<'_>) -> bool {
    matches!(reader, Reader::ConsoleUser{role,..} | Reader::SiteOperator{role,..} if crate::forms::permissions::role_is_form_admin(role))
}

pub fn prepare(
    schema: &Value,
    reader: &Reader<'_>,
    prior: Option<&Value>,
    input: &Value,
    values: &mut Value,
) -> Result<(), ApiError> {
    for f in fields(schema) {
        let Some(k) = f["key"].as_str() else { continue };
        if let (Some(table), Some(old), Some(next)) = (f["transitions"].as_array(), prior, input.get(k))
            && old.get(k) != Some(next)
            && !table.iter().any(|t| contains(&t["from"], &old[k]) && &t["to"] == next)
        {
            return Err(denied());
        }
        if f.get("transitions").is_some() && prior.is_none() {
            if input.get(k).is_some() {
                return Err(denied());
            }
            values
                .as_object_mut()
                .ok_or_else(|| ApiError::bad_request_coded("invalid_values", "values must be an object"))?
                .insert(k.to_owned(), f["initial"].clone());
        }
        if f.get("counter").is_some() {
            if input.get(k).is_some() && !is_admin(reader) {
                return Err(ApiError::forbidden("only administrators can edit counters"));
            }
            if prior.is_none() && values.get(k).is_none() {
                values
                    .as_object_mut()
                    .ok_or_else(|| ApiError::bad_request_coded("invalid_values", "values must be an object"))?
                    .insert(k.to_owned(), json!(0));
            }
        }
    }
    Ok(())
}

pub(super) fn bound(id: impl Into<Option<Uuid>>, field: &str) -> ApiError {
    ApiError::Coded {
        status: 422,
        code: "counter_bound",
        message: "counter outside its bounds".into(),
        details: Some(json!({"record":id.into(),"field":field})),
    }
}

pub(super) fn check_bound(f: &Value, n: i64, id: impl Into<Option<Uuid>>) -> Result<(), ApiError> {
    let cfg = &f["counter"];
    if cfg["min"].as_i64().is_some_and(|min| n < min) || cfg["max"].as_i64().is_some_and(|max| n > max) {
        return Err(bound(id, key(f, "key")?));
    }
    Ok(())
}

pub fn owner_allows(schema: &Value, reader: &Reader<'_>, values: &Value, name: &str) -> bool {
    owner::definition(schema).is_some_and(|f| {
        owner::principal(reader).is_some_and(|p| f["key"].as_str().and_then(|k| values.get(k)) == Some(&p))
            && f.pointer("/owner_can/transitions")
                .is_some_and(|allowed| contains(allowed, &json!(name)))
    })
}

pub(super) fn vars_record(schema: &Value, values: &Value, denied: &BTreeSet<String>) -> Result<Value, ApiError> {
    let mut map = serde_json::Map::new();
    for f in fields(schema).filter(|f| f["type"] != "secret") {
        let name = key(f, "key")?;
        if !denied.contains(name) {
            map.insert(name.to_owned(), super::computed::operand(f, &values[name])?);
        }
    }
    Ok(Value::Object(map))
}

pub(super) struct Change<'a> {
    pub field: &'a str,
    pub key: &'a str,
    pub from: &'a Value,
    pub to: &'a Value,
}

pub(super) fn check<'a>(
    schema: &'a Value,
    reader: &Reader<'_>,
    ctx: &WriteContext,
    prior: Option<&'a Value>,
    values: &Value,
    requested: Option<&str>,
    effect: Option<&Value>,
) -> Result<Vec<Change<'a>>, ApiError> {
    let mut changes = Vec::new();
    for f in fields(schema).filter(|f| f.get("counter").is_some() || f.get("transitions").is_some()) {
        let name = key(f, "key")?;
        if f.get("counter").is_some() {
            if let Some(old) = prior
                && old.get(name) != values.get(name)
                && !is_admin(reader)
                && !effect
                    .and_then(|p| p.get(name))
                    .is_some_and(|n| values[name].get("value") == Some(n))
            {
                return Err(ApiError::forbidden("only administrators can edit counters"));
            }
            let id = ctx.record_id;
            let n = values
                .get(name)
                .and_then(|v| v.get("value"))
                .and_then(Value::as_i64)
                .ok_or_else(|| bound(id, name))?;
            check_bound(f, n, id)?;
        }
        let Some(table) = f["transitions"].as_array() else {
            continue;
        };
        let Some(old) = prior else {
            if values[name] != f["initial"] {
                return Err(denied());
            }
            continue;
        };
        if old[name] == values[name] {
            continue;
        }
        if effect.is_some() {
            return Err(denied());
        }
        let mut permitted = None;
        for t in table {
            let transition = key(t, "key")?;
            if requested.is_some_and(|r| r != transition)
                || !contains(&t["from"], &old[name])
                || t["to"] != values[name]
            {
                continue;
            }
            let actor = t["actors"].as_array().is_some_and(|roles| {
                roles.iter().any(|r| match r.as_str() {
                    Some("system") => matches!(reader, Reader::System),
                    Some("owner") => owner_allows(schema, reader, old, transition),
                    Some(role) => reader.role() == Some(role),
                    None => false,
                })
            });
            if !actor
                || t["requires"].as_array().into_iter().flatten().any(|r| {
                    r.as_str()
                        .is_none_or(|k| crate::forms::values::is_missing(values.get(k)))
                })
            {
                continue;
            }
            if let Some(g) = t.get("guard") {
                let vars = Vars::new()
                    .with("value", values[name].clone())
                    .with("record", vars_record(schema, values, &ctx.denied_read_fields)?)
                    .with("prior", vars_record(schema, old, &ctx.denied_read_fields)?)
                    .with("now", json!(ctx.now))
                    .with("user", json!({"role":ctx.caller.role,"id":ctx.caller.actor_id}));
                if !sv_rules::compile(g.as_str().unwrap_or_default(), Env::FieldRule)
                    .map_err(|_| Refusal::Configuration.error())?
                    .eval_bool(&vars)
                    .unwrap_or(false)
                {
                    continue;
                }
            }
            permitted = Some(Change {
                field: name,
                key: transition,
                from: &old[name],
                to: &t["to"],
            });
            break;
        }
        changes.push(permitted.ok_or_else(denied)?);
    }
    if requested.is_some() && changes.len() != 1 {
        return Err(denied());
    }
    Ok(changes)
}

/// Snapshot link-backed operands while the stored links are still intact.
pub async fn prior_view(
    db: &impl sea_orm::ConnectionTrait,
    reader: &Reader<'_>,
    form: &crate::routes::form::FormResponse,
    ctx: &WriteContext,
    prior: Option<&Value>,
    proposed: &Value,
) -> Result<Option<Value>, ApiError> {
    let Some((record, old)) = ctx.record_id.zip(prior) else {
        return Ok(None);
    };
    let changing = fields(&form.schema)
        .filter(|f| f.get("transitions").is_some())
        .filter_map(|f| f.get("key").and_then(Value::as_str))
        .any(|key| proposed.get(key).is_some_and(|next| Some(next) != old.get(key)));
    if !changing || super::virtual_fields(&form.schema).next().is_none() {
        return Ok(None);
    }
    let mut view = old.clone();
    super::present(db, reader, form, record, &mut view, &ctx.denied_read_fields, &[]).await?;
    Ok(Some(view))
}

pub fn validate_preview(
    schema: &Value,
    reader: &Reader<'_>,
    ctx: &WriteContext,
    prior: Option<&Value>,
    values: &Value,
) -> Result<(), ApiError> {
    check(schema, reader, ctx, prior, values, None, None).map(|_| ())
}
