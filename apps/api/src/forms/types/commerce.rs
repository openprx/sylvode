use super::{CelType, DefError, FieldType, Outlet, OutletRule, StorageKind, TypeError, opaque_outlet};
use crate::forms::schema::FormField;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sv_rules::RuleKind;
use uuid::Uuid;

pub const ADDRESS_PARTS: &[&str] = &[
    "recipient",
    "phone",
    "line1",
    "line2",
    "city",
    "region",
    "postcode",
    "country",
];

pub fn required_parts(field: &Value) -> Result<Vec<String>, DefError> {
    let Some(config) = field.get("address") else {
        return Ok(Vec::new());
    };
    let bad = || DefError::invalid("/address/required", "expected a boolean for each address part");
    let config = config.as_object().ok_or_else(bad)?;
    let Some(flags) = config.get("required") else {
        return Ok(Vec::new());
    };
    flags
        .as_object()
        .ok_or_else(bad)?
        .iter()
        .filter_map(|(k, v)| match (ADDRESS_PARTS.contains(&k.as_str()), v.as_bool()) {
            (true, Some(true)) => Some(Ok(k.clone())),
            (true, Some(false)) => None,
            _ => Some(Err(bad())),
        })
        .collect()
}

pub fn address_text(value: &Value) -> String {
    ADDRESS_PARTS
        .iter()
        .filter_map(|part| value.get(part)?.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

pub struct Address;
impl FieldType for Address {
    fn name(&self) -> &'static str {
        "address"
    }
    fn storage(&self) -> StorageKind {
        StorageKind::Json
    }
    fn cel_type(&self) -> Option<CelType> {
        None
    }
    fn allowed_rules(&self) -> &'static [RuleKind] {
        &[]
    }
    fn maskable(&self) -> bool {
        true
    }
    fn mask(&self, _: &FormField, value: &Value, rule: &super::MaskRule) -> Option<Value> {
        Some(Value::String(super::mask_text(&address_text(value), rule)))
    }
    fn normalize(&self, field: &FormField, raw: &Value, _: Option<&Value>) -> Result<Value, TypeError> {
        let mut parts = Map::new();
        for (k, v) in raw.as_object().ok_or(TypeError::Mismatch)? {
            if !ADDRESS_PARTS.contains(&k.as_str()) {
                return Err(TypeError::Mismatch);
            }
            let text = v.as_str().ok_or(TypeError::Mismatch)?.trim();
            if !text.is_empty() {
                parts.insert(k.clone(), Value::from(text));
            }
        }
        if field.address_required.iter().any(|k| !parts.contains_key(k)) || (field.required && parts.is_empty()) {
            return Err(TypeError::Mismatch);
        }
        Ok(Value::Object(parts))
    }
    fn import_cell(&self, trimmed: &str) -> Value {
        serde_json::from_str(trimmed).unwrap_or_else(|_| Value::from(trimmed))
    }
}

pub struct Image;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GalleryImage {
    pub file_id: Uuid,
    pub name: String,
    pub width: u32,
    pub height: u32,
}

impl FieldType for Image {
    fn name(&self) -> &'static str {
        "image"
    }
    fn storage(&self) -> StorageKind {
        StorageKind::Blob
    }
    fn cel_type(&self) -> Option<CelType> {
        None
    }
    fn allowed_rules(&self) -> &'static [RuleKind] {
        &[]
    }
    fn holds_files(&self) -> bool {
        true
    }
    fn import_cell(&self, trimmed: &str) -> Value {
        serde_json::from_str(trimmed).unwrap_or_else(|_| Value::from(trimmed))
    }
    fn outlet(&self, o: Outlet) -> OutletRule {
        if o == Outlet::SiteRead {
            OutletRule::Value
        } else {
            opaque_outlet(o)
        }
    }
    fn normalize(&self, field: &FormField, raw: &Value, _: Option<&Value>) -> Result<Value, TypeError> {
        if !field.multiple_images {
            return Ok(raw.clone());
        }
        let items = raw.as_array().filter(|a| a.len() <= 12).ok_or(TypeError::Mismatch)?;
        for item in items {
            let image = GalleryImage::deserialize(item).map_err(|_| TypeError::Mismatch)?;
            if image.name.is_empty() || image.width == 0 || image.height == 0 {
                return Err(TypeError::Mismatch);
            }
        }
        Ok(raw.clone())
    }
}
