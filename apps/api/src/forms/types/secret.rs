//! `secret`: a write-only text value kept encrypted outside `form_records.values`
//! (DESIGN-SECRET-FIELD §3). The value never enters the rule pipeline: the write path lifts it
//! out of the submitted values first, so every method here that takes a value is defensive.

use serde_json::Value;
use sv_rules::{Operand, RuleKind};

use super::{CelType, FieldType, Outlet, OutletRule, StorageKind, TypeError};
use crate::forms::schema::FormField;

/// The validate rules a secret accepts (design 3.1).
const SECRET_RULES: &[RuleKind] = &[RuleKind::MinLength, RuleKind::MaxLength, RuleKind::Pattern];

pub struct Secret;

impl FieldType for Secret {
    fn name(&self) -> &'static str {
        "secret"
    }
    fn storage(&self) -> StorageKind {
        StorageKind::Blob
    }
    fn cel_type(&self) -> Option<CelType> {
        None
    }
    fn allowed_rules(&self) -> &'static [RuleKind] {
        SECRET_RULES
    }
    /// A secret is never normalised: it does not travel through `values`.
    fn normalize(&self, _field: &FormField, _raw: &Value, _prior: Option<&Value>) -> Result<Value, TypeError> {
        Err(TypeError::Mismatch)
    }
    /// The string operand of the length and pattern rules, used only by the secret validator.
    fn operand(&self, _field: &FormField, value: &Value) -> Option<Operand> {
        value.as_str().map(|text| Operand::Str(text.to_string()))
    }
    fn outlet(&self, outlet: Outlet) -> OutletRule {
        match outlet {
            Outlet::RecordRead | Outlet::List | Outlet::EventPayload => OutletRule::Marker,
            Outlet::Export | Outlet::FlowSummary | Outlet::Log => OutletRule::Omit,
            Outlet::Filter
            | Outlet::Sort
            | Outlet::Group
            | Outlet::Formula
            | Outlet::ConditionSource
            | Outlet::TitleTemplate
            | Outlet::DefaultValue
            | Outlet::Import
            | Outlet::PluginInput
            | Outlet::FlowConversion
            | Outlet::SiteRead
            | Outlet::SiteSubmit => OutletRule::Reject,
        }
    }
    fn side_stored(&self) -> bool {
        true
    }
    /// Defaults, options and placeholders of the field never appear in a review or a diff.
    fn sensitive(&self) -> bool {
        true
    }
    /// The server never writes a secret, so a conversion mapping has no business with it.
    fn conversion_target(&self) -> bool {
        false
    }
}
