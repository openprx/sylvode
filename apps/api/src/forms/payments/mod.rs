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
    let seconds = cfg["expires"]
        .as_str()
        .and_then(relation_v2::transitions::seconds)
        .ok_or_else(bad)?;
    let timer = state["transitions"].as_array().into_iter().flatten().any(|t| {
        t["after"].as_str().and_then(relation_v2::transitions::seconds) == Some(seconds)
            && t["from"] == success["from"]
            && t["actors"] == json!(["system"])
    });
    if cfg["provider"] != "mock"
        || !timer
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
        json!({"intent_id":self.id,"status":self.status,"paid_at":self.paid_at,"provider_ref":self.provider_ref})
    }
}
fn none() -> Value {
    json!({"intent_id":null,"status":"none","paid_at":null,"provider_ref":null})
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

/// Called only after B3 has authorized this exact state change. Ordinary writes cannot
/// stand in for a callback, even if another transition leads to the same destination.
pub(super) async fn transitioned(
    tx: &DatabaseTransaction,
    form: &crate::routes::form::FormResponse,
    record: Uuid,
    state: &str,
    key: &str,
    callback: Option<&str>,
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
        let (from, to) = if change["to"] == success["to"] || change["to"] == failure["to"] {
            if callback != Some(field) || (change != success && change != failure) {
                return Err(relation_v2::transitions::denied());
            }
            ("pending", if change == success { "succeeded" } else { "failed" })
        } else if change.get("after").is_some()
            && change["after"].as_str().and_then(relation_v2::transitions::seconds)
                == cfg["expires"].as_str().and_then(relation_v2::transitions::seconds)
            && change["from"] == success["from"]
        {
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
        let changed=tx.execute(Statement::from_sql_and_values(DbBackend::Postgres,
            "UPDATE form_payment_intents SET status=$4, paid_at=CASE WHEN $4='succeeded' THEN clock_timestamp() ELSE paid_at END
             WHERE record_id=$1 AND field_id=$2 AND status=$3 AND ($4 NOT IN ('succeeded','failed') OR expires_at>clock_timestamp())",
            [record.into(),text(f,"field_id")?.into(),from.into(),to.into()])).await?;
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

fn provider() -> Result<Mock, ApiError> {
    #[cfg(test)]
    if TEST_MOCK_ENABLED.try_with(|()| ()).is_ok() {
        return Ok(Mock);
    }
    if crate::config::runtime().mock_payments {
        Ok(Mock)
    } else {
        Err(refused("payment_provider_disabled"))
    }
}
