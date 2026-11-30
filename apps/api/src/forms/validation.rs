//! Record value validation as every writer runs it: type normalisation, then the rule pipeline
//! of the schema ([`super::rules`]). Each entry point names its writer's policy.

use std::collections::BTreeSet;

use serde_json::Value;
use uuid::Uuid;

use super::{
    rules::{
        FieldError, FieldErrors, PipelineInput, PipelineOutput, RulePolicy, WriteContext,
        external::{RuleCaller, Writer},
        run,
    },
    values::NormalizedValues,
};
use crate::{error::ApiError, routes::form::FormResponse};

/// The write context of a form write.
#[must_use]
pub fn write_context(
    form: &FormResponse,
    record_id: Option<Uuid>,
    caller: RuleCaller,
    writer: Writer,
    denied_read_fields: BTreeSet<String>,
) -> WriteContext {
    WriteContext {
        writer,
        workspace_id: form.workspace_id,
        project_id: form.project_id,
        form_id: form.id,
        record_id,
        caller,
        now: WriteContext::now_seconds(),
        denied_read_fields,
    }
}

/// The caller of a user or bot write.
#[must_use]
pub fn caller(actor_id: Uuid, role: &str, is_bot: bool) -> RuleCaller {
    RuleCaller {
        actor_id: Some(actor_id),
        role: role.to_string(),
        is_bot,
    }
}

/// The writer a write's `source` names (plugin rule calls are told who writes): a public site
/// (`kind: site`), a Flow conversion, an import, else `default`.
#[must_use]
pub fn writer_for_source(source: &Value, default: Writer) -> Writer {
    if source.get("kind").and_then(Value::as_str) == Some("site") {
        Writer::Site
    } else if source.get("type").and_then(Value::as_str) == Some("flow_conversion") {
        Writer::FlowConversion
    } else if source.get("origin").and_then(Value::as_str) == Some("import") {
        Writer::Import
    } else {
        default
    }
}

/// Keys of a record `source` that only the public site's own handlers may set (contract C3
/// section 6.1): the visitor scope and the site writer are derived from them.
const SITE_ORIGIN_KEYS: [&str; 4] = ["site_visitor_id", "site_id", "visitor_actor", "operator_id"];

/// The members of the origin a plugin call stamps (`extensions::provenance_source`); a client may
/// not send them either, or a person could make a write look like a plugin acting for someone else.
const PLUGIN_ORIGIN_KEYS: [&str; 3] = ["surface", "installation", "generation"];

/// Refuses a client-supplied `source` that claims the site or the plugin origin.
///
/// The site origin is `kind: "site"` or any of the site keys at its top level; the plugin origin is
/// `type: "plugin"`, or `surface`, `installation` or `generation`. The answer is `400 source_reserved`.
///
/// # Errors
/// `source_reserved` when the source claims the site origin.
pub fn ensure_no_site_origin(source: &Value) -> Result<(), ApiError> {
    let claims_site = source.get("kind").and_then(Value::as_str) == Some("site")
        || source.get("type").and_then(Value::as_str) == Some("plugin")
        || source.as_object().is_some_and(|object| {
            SITE_ORIGIN_KEYS
                .iter()
                .chain(PLUGIN_ORIGIN_KEYS.iter())
                .any(|key| object.contains_key(*key))
        });
    if claims_site {
        Err(ApiError::bad_request_coded(
            "source_reserved",
            "the site origin of a record is set by the site only",
        ))
    } else {
        Ok(())
    }
}

/// All record writers derive CEL outputs once scalar rules have produced the final stored inputs.
pub async fn run_record(
    db: &impl sea_orm::ConnectionTrait,
    form: &FormResponse,
    ctx: &WriteContext,
    input: PipelineInput<'_>,
    proposed: Option<&serde_json::Map<String, Value>>,
) -> Result<Result<PipelineOutput, FieldErrors>, ApiError> {
    let mut result = run(&form.schema, ctx, input).await?;
    if let Ok(output) = &mut result {
        Box::pin(super::payments::project(
            db,
            &form.schema,
            ctx.record_id,
            &mut output.values,
        ))
        .await?;
        Box::pin(super::gallery::validate(db, form, &mut output.values)).await?;
        Box::pin(super::relation_v2::compute_values(
            db,
            form,
            ctx.record_id,
            &mut output.values,
            proposed,
        ))
        .await?;
    }
    Ok(result)
}

/// Create (and every create-shaped writer): normalises and checks every field; refuses on any error.
/// `defaulted` lists the keys filled from defaults.
pub async fn validate_create(
    db: &impl sea_orm::ConnectionTrait,
    form: &FormResponse,
    ctx: &WriteContext,
    values: Value,
    defaulted: &BTreeSet<String>,
) -> Result<Value, ApiError> {
    validate_create_report(db, form, ctx, values, defaulted, RulePolicy::Refuse, None)
        .await?
        .map(|output| output.values)
        .map_err(FieldErrors::into_api_error)
}

/// Create without refusing: the field errors come back for per-row reports (import preview), the
/// validate endpoint and the recalculation preview.
pub async fn validate_create_report(
    db: &impl sea_orm::ConnectionTrait,
    form: &FormResponse,
    ctx: &WriteContext,
    values: Value,
    defaulted: &BTreeSet<String>,
    policy: RulePolicy,
    proposed: Option<&serde_json::Map<String, Value>>,
) -> Result<Result<PipelineOutput, FieldErrors>, ApiError> {
    let none = BTreeSet::new();
    run_record(
        db,
        form,
        ctx,
        PipelineInput {
            values,
            existing: None,
            always_check: &none,
            defaulted,
            policy,
            report_untouched: false,
        },
        proposed,
    )
    .await
}

/// Update: normalises against the stored values and checks every value this write sets or changes.
///
/// Also reports the required fields that were already unmet and that this write did not address.
/// `always_check` lists keys checked even when unchanged (the submitted read-denied keys).
pub async fn validate_update(
    db: &impl sea_orm::ConnectionTrait,
    form: &FormResponse,
    ctx: &WriteContext,
    values: Value,
    existing_values: &Value,
    always_check: &BTreeSet<String>,
) -> Result<NormalizedValues, ApiError> {
    let none = BTreeSet::new();
    let output = run_record(
        db,
        form,
        ctx,
        PipelineInput {
            values,
            existing: Some(existing_values),
            always_check,
            defaulted: &none,
            policy: RulePolicy::Refuse,
            report_untouched: false,
        },
        None,
    )
    .await?
    .map_err(FieldErrors::into_api_error)?;
    Ok(NormalizedValues {
        values: output.values,
        unmet_required_fields: output.unmet_required_fields,
    })
}

/// The values a recalculation stores and the rule failures it carries.
pub struct RecalculatedValues {
    pub values: Value,
    /// Derived outputs that break their field rules. They are stored as computed and reported, never
    /// refused: a recalculation is a system write (also run after a child record commits), and
    /// failing it would leave the user's own, already accepted write looking refused.
    pub carried: Vec<FieldError>,
}

/// Recalculation: type errors (and refused plugin calls) still refuse; rule failures are carried.
pub async fn validate_recalculated(
    db: &impl sea_orm::ConnectionTrait,
    form: &FormResponse,
    ctx: &WriteContext,
    values: Value,
    existing_values: &Value,
) -> Result<RecalculatedValues, ApiError> {
    let none = BTreeSet::new();
    let output = run_record(
        db,
        form,
        ctx,
        PipelineInput {
            values,
            existing: Some(existing_values),
            always_check: &none,
            defaulted: &none,
            policy: RulePolicy::CarryAll,
            report_untouched: false,
        },
        None,
    )
    .await?
    .map_err(FieldErrors::into_api_error)?;
    Ok(RecalculatedValues {
        values: output.values,
        carried: output.carried,
    })
}

#[cfg(test)]
mod site_origin_tests {
    use serde_json::json;

    use super::ensure_no_site_origin;

    #[test]
    fn the_site_origin_is_reserved() {
        assert!(ensure_no_site_origin(&json!({"type": "user", "actor_id": "x"})).is_ok());
        assert!(ensure_no_site_origin(&json!("text")).is_ok());
        for source in [
            json!({"kind": "site"}),
            json!({"type": "user", "visitor_actor": "v"}),
            json!({"site_id": "s"}),
            json!({"operator_id": "o"}),
            json!({"type": "plugin", "installation": "i", "generation": 1, "actor": "a"}),
            json!({"type": "user", "surface": "plugin"}),
            json!({"installation": "i"}),
        ] {
            assert!(ensure_no_site_origin(&source).is_err(), "{source}");
        }
    }
}
