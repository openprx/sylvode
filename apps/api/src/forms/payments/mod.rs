//! Payment values are projections of server-owned intents. Every outcome shares the
//! transaction that validates the named transition and applies its counter receipts.
mod actions;
use crate::{
    error::ApiError,
    forms::{relation_v2, types::DefError},
};
pub(crate) use actions::{Command, run};
pub use actions::{settle, start};
use platform::timestamp::Timestamp;
use rust_decimal::Decimal;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Statement};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Success,
    Failure,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Callback {
    pub outcome: Outcome,
}

trait Provider: Sync {
    fn create_intent(&self, id: Uuid, amount: &Value) -> Result<String, ApiError>;
    fn verify_callback(&self, reference: &str, outcome: Outcome) -> Result<Outcome, ApiError>;
    fn refund(&self, reference: &str) -> Result<(), ApiError>;
}
struct Mock;
impl Provider for Mock {
    fn create_intent(&self, id: Uuid, amount: &Value) -> Result<String, ApiError> {
        let number = amount.get("decimal").or_else(|| amount.get("value")).unwrap_or(amount);
        let n = number
            .as_str()
            .and_then(|s| s.parse::<Decimal>().ok())
            .or_else(|| number.as_i64().map(Decimal::from));
        if n.is_none_or(|v| v <= Decimal::ZERO) {
            return Err(refused("payment_amount_invalid"));
        }
        Ok(format!("mock_{id}"))
    }
    fn verify_callback(&self, reference: &str, outcome: Outcome) -> Result<Outcome, ApiError> {
        check_reference(reference)?;
        Ok(outcome)
    }
    fn refund(&self, reference: &str) -> Result<(), ApiError> {
        check_reference(reference)
    }
}
fn check_reference(reference: &str) -> Result<(), ApiError> {
    reference
        .strip_prefix("mock_")
        .and_then(|s| Uuid::parse_str(s).ok())
        .map(|_| ())
        .ok_or_else(|| refused("payment_reference_invalid"))
}
fn refused(code: &'static str) -> ApiError {
    ApiError::Coded {
        status: 422,
        code,
        message: code.replace('_', " "),
        details: None,
    }
}
fn fields(schema: &Value) -> impl Iterator<Item = &Value> {
    schema["fields"].as_array().into_iter().flatten()
}
fn transition<'a>(schema: &'a Value, key: &str) -> Option<(&'a Value, &'a Value)> {
    fields(schema).find_map(|f| Some((f, f["transitions"].as_array()?.iter().find(|t| t["key"] == key)?)))
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str, ApiError> {
    v[k].as_str().ok_or_else(|| refused("payment_configuration"))
}

/// Exactly one timer may leave a payable state. It must be runnable by the worker
/// without a guard or a required field, and cannot double as an outcome.
fn expiry_key<'a>(state: &'a Value, success: &Value, failure: &Value, config: &Value) -> Option<&'a str> {
    let seconds = config
        .get("expires")?
        .as_str()
        .and_then(relation_v2::transitions::seconds)?;
    let from = success.get("from")?.as_array()?;
    let mut timers = state.get("transitions")?.as_array()?.iter().filter(|t| {
        t.get("after").is_some()
            && t.get("from")
                .and_then(Value::as_array)
                .is_some_and(|states| states.iter().any(|s| from.contains(s)))
    });
    let timer = timers.next()?;
    let destination = timer.get("to")?;
    let unavailable = ["option_disabled", "option_archived"]
        .iter()
        .filter_map(|name| state.get(name)?.as_array())
        .any(|options| options.contains(destination));
    (timers.next().is_none()
        && !unavailable
        && timer.get("after")?.as_str().and_then(relation_v2::transitions::seconds) == Some(seconds)
        && timer.get("from") == success.get("from")
        && timer.get("to") != success.get("to")
        && timer.get("to") != failure.get("to")
        && timer.get("actors") == Some(&json!(["system"]))
        && timer.get("guard").is_none()
        && timer
            .get("requires")
            .is_none_or(|r| r.as_array().is_some_and(Vec::is_empty)))
    .then_some(timer.get("key")?.as_str()?)
}

/// The worker's expiry write must be accepted whatever the record holds, or reserved stock
/// would stay reserved. The schema can only promise that when nothing configured on the form
/// can refuse the state change: every rule on the state field is a built-in validate rule that
/// accepts the expiry option (CEL and plugin rules cannot be decided at save, and normalize or
/// transform rules could rewrite the option), and no unique tuple contains the state field or a
/// computed value that may follow it.
fn expiry_cannot_be_refused(state: &Value, destination: &Value, schema: &Value) -> bool {
    use sv_rules::{Operand, RuleKind, RuleSpecKind, check_builtin, parse_rule};
    let Some(option) = destination.as_str() else {
        return false;
    };
    let rules_accept = state.get("rules").is_none_or(|stages| {
        stages.as_object().is_some_and(|stages| {
            stages.iter().all(|(stage, rules)| {
                let Some(rules) = rules.as_array() else {
                    return false;
                };
                rules.is_empty()
                    || (stage == "validate"
                        && rules.iter().all(|rule| {
                            parse_rule(rule, RuleKind::ALL).is_ok_and(|spec| match spec.kind {
                                RuleSpecKind::Builtin(rule) => {
                                    check_builtin(&rule, &Operand::Str(option.to_owned())).is_ok()
                                }
                                RuleSpecKind::Cel(_) | RuleSpecKind::Plugin(_) => false,
                            })
                        }))
            })
        })
    });
    let state_key = state.get("key");
    let follows_state = |key: &Value| {
        Some(key) == state_key
            || fields(schema)
                .any(|f| f.get("key") == Some(key) && f.get("type").and_then(Value::as_str) == Some("computed"))
    };
    let unique_free = schema
        .get("unique")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|rule| rule.get("fields").and_then(Value::as_array))
        .all(|keys| !keys.iter().any(follows_state));
    rules_accept && unique_free
}

pub(super) fn validate(f: &Value, schema: &Value) -> Result<(), DefError> {
    if f["type"] != "payment" {
        return Ok(());
    }
    let cfg = &f["payment"];
    let bad = || {
        DefError::invalid(
            "/payment",
            "payment needs a mock provider, stored amount, distinct system outcomes and a matching expiry transition",
        )
    };
    let outcome = |k| transition(schema, cfg.get(k)?.as_str()?);
    let (state, success) = outcome("on_success").ok_or_else(bad)?;
    let (other, failure) = outcome("on_failure").ok_or_else(bad)?;
    let transitions = state.get("transitions").and_then(Value::as_array).ok_or_else(bad)?;
    let overlap = fields(schema)
        .filter(|other| other.get("field_id") != f.get("field_id"))
        .any(|other| {
            other.get("type").and_then(Value::as_str) == Some("payment")
                && transitions
                    .iter()
                    .any(|t| t.get("key") == other.pointer("/payment/on_success"))
        });
    if cfg["provider"] != "mock"
        || expiry_key(state, success, failure, cfg)
            .and_then(|key| transitions.iter().find(|t| t["key"] == key))
            .is_none_or(|timer| !expiry_cannot_be_refused(state, &timer["to"], schema))
        || overlap
        || state != other
        || success["to"] == failure["to"]
        || success["from"] != failure["from"]
        || [success, failure].iter().any(|t| {
            t["actors"]
                .as_array()
                .is_none_or(|actors| !actors.iter().any(|actor| actor == "system"))
                || t.get("after").is_some()
        })
        || relation_v2::owner::definition(schema).is_none()
        || ["default", "conditional", "formula"]
            .iter()
            .any(|key| f.get(*key).is_some())
        || !fields(schema).any(|a| {
            a["key"] == cfg["amount"]
                && (a["type"] == "amount"
                    || relation_v2::validated_rollup(a)
                    || (a["type"] == "computed"
                        && matches!(
                            a.pointer("/computed/result").and_then(Value::as_str),
                            Some("decimal" | "int")
                        )))
        })
    {
        return Err(bad());
    }
    Ok(())
}

#[derive(FromQueryResult)]
struct Intent {
    id: Uuid,
    amount: Value,
    status: String,
    provider_ref: String,
    paid_at: Option<Timestamp>,
    expires_at: Timestamp,
}
impl Intent {
    async fn load(db: &impl ConnectionTrait, record: Uuid, field: &str) -> Result<Option<Self>, ApiError> {
        Ok(Self::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres,
            "SELECT id,amount,status,provider_ref,paid_at,expires_at FROM form_payment_intents WHERE record_id=$1 AND field_id=$2",
            [record.into(),field.into()])).one(db).await?)
    }
    fn value(&self) -> Value {
        json!({
            "intent_id": self.id,
            "status": self.status,
            "amount": self.amount,
            "paid_at": self.paid_at,
            "expires_at": self.expires_at,
            "provider_ref": self.provider_ref,
        })
    }
}
fn none() -> Value {
    json!({
        "intent_id": null,
        "status": "none",
        "amount": null,
        "paid_at": null,
        "expires_at": null,
        "provider_ref": null,
    })
}
pub(super) async fn project(
    db: &impl ConnectionTrait,
    schema: &Value,
    record: Option<Uuid>,
    values: &mut Value,
) -> Result<(), ApiError> {
    for f in fields(schema).filter(|f| f["type"] == "payment") {
        let intent = if let Some(id) = record {
            Intent::load(db, id, text(f, "field_id")?).await?
        } else {
            None
        };
        values
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(text(f, "key")?.to_owned(), intent.map_or_else(none, |i| i.value()));
    }
    Ok(())
}

/// The locked intent supplies the expected price for the outcome compare-and-set.
#[derive(Clone, Copy)]
pub struct Settlement<'a> {
    pub field: &'a str,
    pub amount: &'a Value,
}

/// Called only after B3 has authorized this exact state change. Ordinary writes cannot
/// stand in for a callback, even if another transition leads to the same destination.
pub(super) async fn transitioned(
    tx: &DatabaseTransaction,
    form: &crate::routes::form::FormResponse,
    record: Uuid,
    state: &str,
    key: &str,
    callback: Option<Settlement<'_>>,
    values: &mut Value,
) -> Result<(), ApiError> {
    let schema = &form.schema;
    for f in fields(schema).filter(|f| f["type"] == "payment") {
        let cfg = &f["payment"];
        let (machine, success) =
            transition(schema, text(cfg, "on_success")?).ok_or_else(|| refused("payment_configuration"))?;
        if machine["key"] != state {
            continue;
        }
        let (_, failure) =
            transition(schema, text(cfg, "on_failure")?).ok_or_else(|| refused("payment_configuration"))?;
        let field = text(f, "key")?;
        let change = transition(schema, key)
            .ok_or_else(|| refused("payment_configuration"))?
            .1;
        let settling = callback.map(|settlement| settlement.field) == Some(field);
        let (from, to) = if change["to"] == failure["to"] && !settling {
            // A transition the table permits (an owner or operator cancelling) reaches the failure
            // state without a provider outcome. An open intent closes as failed, so no later
            // success can fulfil it; B3 releases the reservation through its receipt. Without an
            // open intent there is nothing to close.
            if values.get(field).and_then(|v| v.get("status")).and_then(Value::as_str) != Some("pending") {
                continue;
            }
            ("pending", "failed")
        } else if change["to"] == success["to"] || change["to"] == failure["to"] {
            // Only the provider outcome may settle: success is never reachable without a callback.
            if !settling || (change != success && change != failure) {
                return Err(relation_v2::transitions::denied());
            }
            ("pending", if change == success { "succeeded" } else { "failed" })
        } else if expiry_key(machine, success, failure, cfg) == Some(key) {
            if values.get(field).and_then(|v| v.get("status")).and_then(Value::as_str) == Some("none") {
                continue;
            }
            ("pending", "expired")
        } else if key == "refund" {
            provider()?.refund(text(&values[field], "provider_ref")?)?;
            ("succeeded", "refunded")
        } else {
            continue;
        };
        let changed = tx
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE form_payment_intents SET status=$4,
                 paid_at=CASE WHEN $4='succeeded' THEN clock_timestamp() ELSE paid_at END
             WHERE record_id=$1 AND field_id=$2 AND status=$3
               AND ($6 OR $4 NOT IN ('succeeded','failed') OR (expires_at>clock_timestamp() AND amount=$5))",
                [
                    record.into(),
                    text(f, "field_id")?.into(),
                    from.into(),
                    to.into(),
                    callback.map(|settlement| settlement.amount.clone()).into(),
                    // A permitted cancellation closes the intent; only provider outcomes compare price and time.
                    (to == "failed" && !settling).into(),
                ],
            ))
            .await?;
        if changed.rows_affected() != 1 {
            return Err(refused("payment_not_pending"));
        }
        let updated = Intent::load(tx, record, text(f, "field_id")?)
            .await?
            .ok_or(ApiError::Internal)?
            .value();
        values
            .as_object_mut()
            .ok_or(ApiError::Internal)?
            .insert(field.to_owned(), updated);
        Box::pin(relation_v2::compute_values(tx, form, Some(record), values, None)).await?;
    }
    Ok(())
}
#[cfg(test)]
tokio::task_local! { pub(crate) static TEST_MOCK_ENABLED: (); }

pub(crate) fn mock_enabled() -> bool {
    #[cfg(test)]
    if TEST_MOCK_ENABLED.try_with(|()| ()).is_ok() {
        return true;
    }
    crate::config::runtime().mock_payments
}

fn provider() -> Result<Mock, ApiError> {
    if mock_enabled() {
        Ok(Mock)
    } else {
        Err(refused("payment_provider_disabled"))
    }
}
