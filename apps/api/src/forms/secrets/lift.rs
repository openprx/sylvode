//! The write path of `secret` values (design 4.1, 4.2 steps 0a-0c and 6s).
//!
//! A secret key travels in the ordinary `values` object. [`lift`] removes it before anything else
//! sees `values`, so defaults, read-only checks, normalisation, CEL, plugin rules, hooks, formulas,
//! titles and autonumbers never get the value. What is left is a [`SecretWrites`]: per field a
//! `Set` of a [`SecretValue`] or a `Clear`. The clear text lives in a `Zeroizing` buffer from here
//! to the encryption in [`super::write`]. The one short-lived copy is the operand the length and
//! pattern rules compare; it is reused across rules and wiped when validation ends.

use serde_json::{Map, Value, json};
use sv_rules::{Operand, RuleSpecKind, check_builtin};
use zeroize::Zeroize;

use super::{
    crypto::{MAX_SECRET_BYTES, SecretValue},
    transport,
};
use crate::{
    error::ApiError,
    forms::{
        rules::{FieldError, FieldErrors, FieldPlan, Stage, external::Writer, write_plan},
        values::{field_hidden_by_condition, field_read_only_by_condition},
    },
};

/// What one write does to one secret field.
#[derive(Debug)]
pub enum SecretOp {
    Set(SecretValue),
    Clear,
}

/// One lifted write.
#[derive(Debug)]
pub struct SecretWrite {
    pub field_id: String,
    pub key: String,
    pub op: SecretOp,
}

/// The secret writes of one request. `Debug` shows keys and operations only.
#[derive(Debug, Default)]
pub struct SecretWrites {
    items: Vec<SecretWrite>,
}

impl SecretWrites {
    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether any write sets a value (a clear needs neither key ring nor TLS).
    pub fn sets_a_value(&self) -> bool {
        self.items.iter().any(|write| matches!(write.op, SecretOp::Set(_)))
    }
}

impl IntoIterator for SecretWrites {
    type Item = SecretWrite;
    type IntoIter = std::vec::IntoIter<SecretWrite>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

fn invalid_value(key: &str) -> ApiError {
    ApiError::Coded {
        status: 400,
        code: "invalid_secret_value",
        message: "a secret value must be a non-empty string, or null to clear it".to_owned(),
        details: Some(json!({ "field": key })),
    }
}

/// Step 0a: removes every side-stored key from `values` into [`SecretWrites`].
///
/// `null` clears, a non-empty string sets; anything else (an empty string, a number, an object, a
/// `{"set": ...}` marker) is `invalid_secret_value`, and the refusal names the field only.
pub fn lift(schema: &Value, values: &mut Value) -> Result<SecretWrites, ApiError> {
    let plan = write_plan(schema).map_err(ApiError::BadRequest)?;
    let mut items = Vec::new();
    for field in plan.fields.iter().filter(|plan| plan.ty.side_stored()) {
        let Some(map) = values.as_object_mut() else {
            break;
        };
        let Some(raw) = map.remove(&field.field.key) else {
            continue;
        };
        let op = match raw {
            Value::Null => SecretOp::Clear,
            Value::String(text) if !text.is_empty() => SecretOp::Set(SecretValue::new(text)),
            _ => return Err(invalid_value(&field.field.key)),
        };
        items.push(SecretWrite {
            field_id: field.field.field_id.clone(),
            key: field.field.key.clone(),
            op,
        });
    }
    Ok(SecretWrites { items })
}

impl SecretWrites {
    /// Steps 0b and 0c: who may write a secret, and over which transport.
    ///
    /// A plugin call may neither set nor clear; an import, a Flow conversion and a public site have
    /// no secret column; a value over plain HTTP needs the `allow_plain_http` override; a value
    /// needs a key ring.
    pub fn gate(&self, writer: Writer, from_plugin: bool) -> Result<(), ApiError> {
        if self.is_empty() {
            return Ok(());
        }
        if from_plugin || crate::extensions::current().is_some() {
            return Err(ApiError::Coded {
                status: 403,
                code: "secret_not_writable_by_plugin",
                message: "a plugin cannot set or clear a secret value".to_owned(),
                details: None,
            });
        }
        match writer {
            Writer::Import => {
                return Err(ApiError::bad_request_coded(
                    "field_not_importable",
                    "a secret field cannot be written by an import",
                ));
            }
            Writer::FlowConversion | Writer::Site => {
                return Err(ApiError::bad_request_coded(
                    "secret_not_mappable",
                    "a secret field cannot be written from a conversion or a public site",
                ));
            }
            Writer::Create | Writer::Update | Writer::ChildCreate | Writer::Recalculate | Writer::Preview => {}
        }
        if self.sets_a_value() {
            if crate::config::runtime().forms_secrets.ring().is_none() {
                return Err(keys_not_configured());
            }
            transport::ensure_secure_for_value()?;
        }
        Ok(())
    }

    /// Maximum secret fields a create request may defer to human URL entry.
    const MAX_DEFERRED_SECRET_FIELDS: usize = 5;

    /// Drops the writes of fields the record's other values hide (`hidden_when`), like any hidden
    /// field's submitted value; checks the rest against the field's rules (step 6s).
    ///
    /// `input` is the record as the write leaves it (submitted values, defaults), `existing` the
    /// stored values on an update. Errors carry schema constants only, never the value, its length
    /// or the pattern.
    pub fn check(&mut self, schema: &Value, input: &Value, existing: Option<&Value>) -> Result<FieldErrors, ApiError> {
        self.check_with_deferred(schema, input, existing, &[])
    }

    /// Like [`Self::check`], allowing a create request to explicitly defer up to
    /// [`MAX_DEFERRED_SECRET_FIELDS`] required secret fields to human URL entry (MCP MRTR R3).
    pub fn check_with_deferred(
        &mut self,
        schema: &Value,
        input: &Value,
        existing: Option<&Value>,
        deferred_secret_fields: &[String],
    ) -> Result<FieldErrors, ApiError> {
        let plan = write_plan(schema).map_err(ApiError::BadRequest)?;
        let empty = Map::new();
        let input = input.as_object().unwrap_or(&empty);
        let creating = existing.is_none();
        let mut deferred: Vec<&str> = Vec::new();
        if !deferred_secret_fields.is_empty() {
            if !creating {
                return Err(ApiError::BadRequest(
                    "deferred_secret_fields is only valid when creating a record".to_owned(),
                ));
            }
            for key in deferred_secret_fields {
                if key.is_empty() || key.len() > 64 {
                    return Err(ApiError::BadRequest(
                        "deferred_secret_fields entries must be 1 to 64 characters".to_owned(),
                    ));
                }
                if !deferred.iter().any(|known| *known == key) {
                    deferred.push(key.as_str());
                }
            }
            if deferred.len() > Self::MAX_DEFERRED_SECRET_FIELDS {
                return Err(ApiError::BadRequest(format!(
                    "deferred_secret_fields may list at most {} fields",
                    Self::MAX_DEFERRED_SECRET_FIELDS
                )));
            }
            for &key in &deferred {
                let is_secret = plan.field(key).is_some_and(|field| field.ty.side_stored());
                if !is_secret {
                    return Err(ApiError::BadRequest(format!(
                        "deferred_secret_fields entry '{key}' is not a secret field of this form"
                    )));
                }
                if self.items.iter().any(|write| write.key == key) {
                    return Err(ApiError::BadRequest(format!(
                        "secret field '{key}' cannot be both supplied in values and listed in deferred_secret_fields"
                    )));
                }
            }
        }
        let mut errors = FieldErrors::default();
        self.items.retain(|write| {
            plan.field(&write.key)
                .is_some_and(|field| !field_hidden_by_condition(&field.field, input, existing))
        });
        for field in plan.fields.iter().filter(|plan| plan.ty.side_stored()) {
            let key = field.field.key.as_str();
            let field_id = field.field.field_id.as_str();
            let write = self.items.iter().find(|write| write.key == key);
            let hidden = field_hidden_by_condition(&field.field, input, existing);
            match write.map(|write| &write.op) {
                None => {
                    if creating && field.field.required && !hidden && !deferred.contains(&key) {
                        errors.push(FieldError::new(key, field_id, Stage::Validate, "required"));
                    }
                }
                Some(op) => {
                    if existing.is_some() && field_read_only_by_condition(&field.field, input, existing) {
                        errors.push(FieldError::new(key, field_id, Stage::ReadOnly, "read_only"));
                        continue;
                    }
                    match op {
                        SecretOp::Clear => {
                            if field.field.required {
                                errors.push(FieldError::new(key, field_id, Stage::Validate, "required"));
                            }
                        }
                        SecretOp::Set(value) => {
                            check_value(field, value, &mut errors);
                        }
                    }
                }
            }
        }
        Ok(errors)
    }
}

/// Owns the validator's plaintext copy and wipes it on every exit path.
struct SecretOperand(Operand);

impl Drop for SecretOperand {
    fn drop(&mut self) {
        if let Operand::Str(text) = &mut self.0 {
            text.zeroize();
        }
    }
}

/// The rules of one field against a value to set.
fn check_value(field: &FieldPlan, value: &SecretValue, errors: &mut FieldErrors) {
    let (key, field_id) = (field.field.key.as_str(), field.field.field_id.as_str());
    if value.len() > MAX_SECRET_BYTES {
        let mut params = Map::new();
        params.insert("bound".to_owned(), Value::from(MAX_SECRET_BYTES));
        errors.push(
            FieldError::new(key, field_id, Stage::Validate, "max_length")
                .with_rule("max_bytes".to_owned(), Some(params)),
        );
        return;
    }
    let operand = SecretOperand(Operand::Str(value.expose().to_owned()));
    for step in &field.validate {
        let RuleSpecKind::Builtin(rule) = &step.spec.kind else {
            continue;
        };
        if let Err(code) = check_builtin(rule, &operand.0) {
            let code: std::borrow::Cow<'static, str> = match &step.spec.code {
                Some(custom) if code != "rule_invalid" => std::borrow::Cow::Owned(custom.clone()),
                _ => std::borrow::Cow::Borrowed(code),
            };
            errors.push(
                FieldError::new(key, field_id, Stage::Validate, code)
                    .with_rule(format!("validate[{}]", step.index), rule.params()),
            );
        }
    }
}

/// The 400 for a secret value on an instance without a key ring.
pub fn keys_not_configured() -> ApiError {
    ApiError::bad_request_coded(
        "secret_keys_not_configured",
        "this server has no [forms.secrets] key ring, so secret values cannot be stored",
    )
}

/// The 400 for an import that names a secret column or key.
pub fn not_importable() -> ApiError {
    ApiError::bad_request_coded(
        "field_not_importable",
        "a secret field cannot be imported: its values never pass through an import",
    )
}

/// Refuses import rows that carry a key of a side-stored field, before any row is validated or any
/// job input is stored.
pub fn ensure_rows_importable<'a>(schema: &Value, rows: impl IntoIterator<Item = &'a Value>) -> Result<(), ApiError> {
    let plan = write_plan(schema).map_err(ApiError::BadRequest)?;
    let keys: Vec<&str> = plan
        .fields
        .iter()
        .filter(|plan| plan.ty.side_stored())
        .map(|plan| plan.field.key.as_str())
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    for row in rows {
        if let Some(object) = row.as_object()
            && keys.iter().any(|key| object.contains_key(*key))
        {
            return Err(not_importable());
        }
    }
    Ok(())
}

#[cfg(test)]
mod deferred_tests {
    use super::*;
    use serde_json::json;

    fn secret_schema() -> Value {
        json!({
            "version": "sv.form.schema.v2",
            "fields": [
                {"field_id": "fld_item_name", "key": "item_name", "type": "text", "required": true},
                {"field_id": "fld_api_secret", "key": "api_secret", "type": "secret", "required": true}
            ]
        })
    }

    #[test]
    fn required_secret_can_be_deferred_on_create() {
        let schema = secret_schema();
        let mut values = json!({"item_name": "demo"});
        let mut writes = lift(&schema, &mut values).expect("lift");

        let without_defer = writes.check(&schema, &values, None).expect("check");
        assert!(!without_defer.is_empty());

        let with_defer = writes
            .check_with_deferred(&schema, &values, None, &["api_secret".to_owned()])
            .expect("check_with_deferred");
        assert!(with_defer.is_empty());
    }

    #[test]
    fn deferred_secret_validation_rejects_non_secret_and_conflicts() {
        let schema = secret_schema();
        let mut values = json!({"item_name": "demo"});
        let mut writes = lift(&schema, &mut values).expect("lift");
        assert!(
            writes
                .check_with_deferred(&schema, &values, None, &["item_name".to_owned()])
                .is_err()
        );

        let mut both = json!({"item_name": "demo", "api_secret": "shh"});
        let mut writes_both = lift(&schema, &mut both).expect("lift");
        assert!(
            writes_both
                .check_with_deferred(&schema, &both, None, &["api_secret".to_owned()])
                .is_err()
        );
    }
}
