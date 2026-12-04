//! Domain types, validation rules, pure tree math, and HTTP DTOs for the composable spaces
//! substrate (`sv_spaces`, `sv_mounts`, `sv_links`).

use platform::timestamp::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value as JsonValue;
use uuid::Uuid;

use crate::error::ApiError;

/// Maximum nesting depth for `sv_spaces` (`depth = 0` is the workspace root).
pub const MAX_SPACE_DEPTH: i16 = 16;

/// Valid `sv_spaces.node_kind` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    WorkspaceRoot,
    Space,
    Store,
    Region,
    Asset,
    AppSpace,
}

impl NodeKind {
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw.trim() {
            "workspace_root" => Ok(Self::WorkspaceRoot),
            "space" => Ok(Self::Space),
            "store" => Ok(Self::Store),
            "region" => Ok(Self::Region),
            "asset" => Ok(Self::Asset),
            "app_space" => Ok(Self::AppSpace),
            _ => Err(ApiError::bad_request_coded(
                "space_node_kind_invalid",
                "node_kind must be one of: workspace_root, space, store, region, asset, app_space",
            )),
        }
    }

    pub fn parse_user_creatable(raw: &str) -> Result<Self, ApiError> {
        let kind = Self::parse(raw)?;
        if kind == Self::WorkspaceRoot {
            return Err(ApiError::bad_request_coded(
                "space_node_kind_reserved",
                "workspace_root is reserved for the system root space",
            ));
        }
        Ok(kind)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceRoot => "workspace_root",
            Self::Space => "space",
            Self::Store => "store",
            Self::Region => "region",
            Self::Asset => "asset",
            Self::AppSpace => "app_space",
        }
    }
}

/// Valid `sv_mounts.module_kind` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleKind {
    WorkItems,
    Board,
    Sprints,
    Forms,
    Form,
    Flow,
    Site,
    Installation,
    Governance,
    Layout,
    Alerts,
    AiRunner,
}

impl ModuleKind {
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw.trim() {
            "work_items" => Ok(Self::WorkItems),
            "board" => Ok(Self::Board),
            "sprints" => Ok(Self::Sprints),
            "forms" => Ok(Self::Forms),
            "form" => Ok(Self::Form),
            "flow" => Ok(Self::Flow),
            "site" => Ok(Self::Site),
            "installation" => Ok(Self::Installation),
            "governance" => Ok(Self::Governance),
            "layout" => Ok(Self::Layout),
            "alerts" => Ok(Self::Alerts),
            "ai_runner" => Ok(Self::AiRunner),
            _ => Err(ApiError::bad_request_coded(
                "mount_module_kind_invalid",
                "module_kind must be one of: work_items, board, sprints, forms, form, flow, site, installation, governance, layout, alerts, ai_runner",
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkItems => "work_items",
            Self::Board => "board",
            Self::Sprints => "sprints",
            Self::Forms => "forms",
            Self::Form => "form",
            Self::Flow => "flow",
            Self::Site => "site",
            Self::Installation => "installation",
            Self::Governance => "governance",
            Self::Layout => "layout",
            Self::Alerts => "alerts",
            Self::AiRunner => "ai_runner",
        }
    }
}

/// Valid `sv_mounts.mount_mode` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountMode {
    Owned,
    Linked,
    Inherited,
}

impl MountMode {
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw.trim() {
            "owned" => Ok(Self::Owned),
            "linked" => Ok(Self::Linked),
            "inherited" => Ok(Self::Inherited),
            _ => Err(ApiError::bad_request_coded(
                "mount_mode_invalid",
                "mount_mode must be one of: owned, linked, inherited",
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owned => "owned",
            Self::Linked => "linked",
            Self::Inherited => "inherited",
        }
    }
}

/// Valid `sv_links.source_kind` / `target_kind` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkEntityKind {
    Space,
    WorkItem,
    Form,
    FormRecord,
    FlowPage,
    Site,
    Proposal,
    Alert,
    Installation,
    External,
}

impl LinkEntityKind {
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw.trim() {
            "space" => Ok(Self::Space),
            "work_item" => Ok(Self::WorkItem),
            "form" => Ok(Self::Form),
            "form_record" => Ok(Self::FormRecord),
            "flow_page" => Ok(Self::FlowPage),
            "site" => Ok(Self::Site),
            "proposal" => Ok(Self::Proposal),
            "alert" => Ok(Self::Alert),
            "installation" => Ok(Self::Installation),
            "external" => Ok(Self::External),
            _ => Err(ApiError::bad_request_coded(
                "link_entity_kind_invalid",
                "entity kind must be one of: space, work_item, form, form_record, flow_page, site, proposal, alert, installation, external",
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Space => "space",
            Self::WorkItem => "work_item",
            Self::Form => "form",
            Self::FormRecord => "form_record",
            Self::FlowPage => "flow_page",
            Self::Site => "site",
            Self::Proposal => "proposal",
            Self::Alert => "alert",
            Self::Installation => "installation",
            Self::External => "external",
        }
    }

    /// Whether the entity id is expected to parse as a UUID.
    pub const fn expects_uuid_id(self) -> bool {
        !matches!(self, Self::External | Self::Proposal)
    }
}

/// Built-in composable workspace presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    RetailStore,
    SoloShop,
    FactoryOps,
    SoftwareAi,
    BlankDiy,
}

impl PresetKind {
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw.trim() {
            "retail_store" => Ok(Self::RetailStore),
            "solo_shop" => Ok(Self::SoloShop),
            "factory_ops" => Ok(Self::FactoryOps),
            "software_ai" => Ok(Self::SoftwareAi),
            "blank_diy" => Ok(Self::BlankDiy),
            _ => Err(ApiError::bad_request_coded(
                "space_preset_invalid",
                "preset must be one of: retail_store, solo_shop, factory_ops, software_ai, blank_diy",
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RetailStore => "retail_store",
            Self::SoloShop => "solo_shop",
            Self::FactoryOps => "factory_ops",
            Self::SoftwareAi => "software_ai",
            Self::BlankDiy => "blank_diy",
        }
    }
}

/// Deserializes a JSON field that distinguishes omitted (`None`), explicit `null` (`Some(None)`),
/// and a value (`Some(Some(T))`).
#[allow(clippy::option_option)]
pub fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Validates and trims a space display name (`1..=120` chars).
pub fn validate_name(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > 120 {
        return Err(ApiError::bad_request_coded(
            "space_name_invalid",
            "name must be between 1 and 120 characters",
        ));
    }
    Ok(trimmed.to_string())
}

/// Validates an explicit user-supplied slug (`1..=64` ASCII lowercase, digits, `-`, `_`; cannot be `_root`).
pub fn validate_slug(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(ApiError::bad_request_coded(
            "space_slug_invalid",
            "slug must be between 1 and 64 characters",
        ));
    }
    if trimmed == "_root" {
        return Err(ApiError::bad_request_coded(
            "space_slug_reserved",
            "slug `_root` is reserved for the system root space",
        ));
    }
    let mut chars = trimmed.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !first_ok || !rest_ok {
        return Err(ApiError::bad_request_coded(
            "space_slug_invalid",
            "slug must start with a lowercase letter or digit and contain only lowercase letters, digits, '-' or '_'",
        ));
    }
    Ok(trimmed)
}

/// Builds a clean URL-safe slug base from an arbitrary space name.
pub fn slugify_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(56));
    let mut last_dash = false;
    for ch in name.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            last_dash = false;
        } else if (lower == '-' || lower == '_' || ch.is_whitespace()) && !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 54 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() || trimmed == "_root" {
        "space".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Builds a deterministic collision-free slug by appending the first 6 hex chars of `space_id`.
pub fn suffixed_slug(base: &str, space_id: Uuid) -> String {
    let hex = space_id.simple().to_string();
    let suffix = hex.get(..6).unwrap_or("000000");
    let max_prefix = 64 - 1 - suffix.len();
    let prefix = base
        .get(..base.len().min(max_prefix))
        .unwrap_or("space")
        .trim_end_matches('-');
    let prefix = if prefix.is_empty() { "space" } else { prefix };
    format!("{prefix}-{suffix}")
}

/// Generates an uppercase alphanumeric backing project key from `space_id` (`SP` + 10 hex digits).
pub fn backing_project_key(space_id: Uuid) -> String {
    let hex = space_id.simple().to_string().to_ascii_uppercase();
    let suffix = hex.get(..10).unwrap_or("0000000000");
    format!("SP{suffix}")
}

/// Validates an icon identifier (`1..=64` chars, no control characters).
pub fn validate_icon(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return Err(ApiError::bad_request_coded(
            "space_icon_invalid",
            "icon must be between 1 and 64 visible characters",
        ));
    }
    Ok(trimmed.to_string())
}

/// Validates a region code (`1..=32` ASCII lowercase, digits, `-`, `_`).
pub fn validate_region_code(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 32
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(ApiError::bad_request_coded(
            "space_region_invalid",
            "region_code must be 1..=32 lowercase alphanumeric, '-' or '_' characters",
        ));
    }
    Ok(trimmed)
}

/// Validates an optional BCP-47-like locale string (`1..=16` ASCII letters, digits, `-`, `_`).
pub fn validate_locale(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 16
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(ApiError::bad_request_coded(
            "space_locale_invalid",
            "locale must be 1..=16 alphanumeric, '-' or '_' characters",
        ));
    }
    Ok(trimmed.to_string())
}

/// Validates a list of mount region codes (at least one entry; defaults to `["global"]`).
pub fn validate_regions(raw: &[String]) -> Result<Vec<String>, ApiError> {
    if raw.is_empty() {
        return Ok(vec!["global".to_string()]);
    }
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let valid = validate_region_code(item)?;
        if !out.contains(&valid) {
            out.push(valid);
        }
    }
    Ok(out)
}

/// Validates a list of mount locale codes (may be empty = all locales).
pub fn validate_locales(raw: &[String]) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let valid = validate_locale(item)?;
        if !out.contains(&valid) {
            out.push(valid);
        }
    }
    Ok(out)
}

/// Validates a JSON object field (`properties`, `config`, `metadata`).
pub fn validate_json_object(value: JsonValue, field_name: &str) -> Result<JsonValue, ApiError> {
    if !value.is_object() {
        return Err(ApiError::bad_request_coded(
            "json_object_required",
            format!("{field_name} must be a JSON object"),
        ));
    }
    Ok(value)
}

/// Validates a link `relation_type` (`1..=64` lowercase ASCII, digits, `_`, `-`, `.`, `:`).
pub fn validate_relation_type(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let mut chars = trimmed.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok = chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-' | '.' | ':'));
    if trimmed.is_empty() || trimmed.len() > 64 || !first_ok || !rest_ok {
        return Err(ApiError::bad_request_coded(
            "link_relation_type_invalid",
            "relation_type must be 1..=64 lowercase characters starting with a letter or digit",
        ));
    }
    Ok(trimmed)
}

/// Validates a link entity identifier (`1..=255` chars; UUID syntax when required by `kind`,
/// and strict `http`/`https`/`mailto` URL validation for `external` links).
pub fn validate_link_entity_id(kind: LinkEntityKind, raw: &str, field_name: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 255 || trimmed.chars().any(char::is_control) {
        return Err(ApiError::bad_request_coded(
            "link_entity_id_invalid",
            format!("{field_name} must be 1..=255 visible characters"),
        ));
    }
    if kind == LinkEntityKind::External {
        let parsed = url::Url::parse(trimmed).map_err(|_| {
            ApiError::bad_request_coded(
                "link_external_url_invalid",
                format!("{field_name} must be an absolute http, https, or mailto URL"),
            )
        })?;
        match parsed.scheme() {
            "http" | "https" => {
                if parsed.host_str().is_none_or(str::is_empty) {
                    return Err(ApiError::bad_request_coded(
                        "link_external_url_invalid",
                        format!("{field_name} must include a non-empty host"),
                    ));
                }
            }
            "mailto" => {
                if parsed.path().trim().is_empty() {
                    return Err(ApiError::bad_request_coded(
                        "link_external_url_invalid",
                        format!("{field_name} must be a valid mailto URL"),
                    ));
                }
            }
            _ => {
                return Err(ApiError::bad_request_coded(
                    "link_external_url_invalid",
                    format!("{field_name} must use the http, https, or mailto scheme"),
                ));
            }
        }
        return Ok(trimmed.to_string());
    }
    if kind.expects_uuid_id() {
        let parsed = Uuid::parse_str(trimmed).map_err(|_| {
            ApiError::bad_request_coded(
                "link_entity_id_invalid",
                format!("{field_name} must be a valid UUID for kind `{}`", kind.as_str()),
            )
        })?;
        return Ok(parsed.to_string());
    }
    Ok(trimmed.to_string())
}

/// Pure cycle and depth guard for moving a space subtree under a new parent.
///
/// Returns the depth delta (`new_depth - space_depth`) on success.
pub fn validate_move_target(
    space_id: Uuid,
    space_depth: i16,
    max_subtree_depth: i16,
    new_parent_path: &[Uuid],
    new_parent_depth: i16,
) -> Result<i16, ApiError> {
    if new_parent_path.contains(&space_id) {
        return Err(ApiError::bad_request_coded(
            "space_move_cycle",
            "cannot move a space into itself or one of its descendants",
        ));
    }
    let subtree_height = max_subtree_depth.saturating_sub(space_depth);
    let new_root_depth = new_parent_depth.saturating_add(1);
    let new_max_depth = new_root_depth.saturating_add(subtree_height);
    if new_max_depth > MAX_SPACE_DEPTH {
        return Err(ApiError::bad_request_coded(
            "space_depth_exceeded",
            format!("moving this space would exceed the maximum depth of {MAX_SPACE_DEPTH}"),
        ));
    }
    Ok(new_root_depth - space_depth)
}

/// Pure mirror of the SQL subtree path rewrite: replaces the ancestor prefix of `member_path`
/// before `moved_space_depth` with `new_parent_path`.
pub fn rewrite_subtree_path(
    new_parent_path: &[Uuid],
    member_path: &[Uuid],
    moved_space_depth: i16,
) -> Option<Vec<Uuid>> {
    let tail_start = usize::try_from(moved_space_depth).ok()?;
    let tail = member_path.get(tail_start..)?;
    let mut out = Vec::with_capacity(new_parent_path.len() + tail.len());
    out.extend_from_slice(new_parent_path);
    out.extend_from_slice(tail);
    Some(out)
}

// -----------------------------------------------------------------------------
// HTTP Request & Response DTOs
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ListSpacesQuery {
    pub region: Option<String>,
    pub locale: Option<String>,
    pub include_archived: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSpaceRequest {
    pub parent_id: Option<Uuid>,
    pub node_kind: Option<String>,
    pub slug: Option<String>,
    pub name: String,
    pub icon: Option<String>,
    pub inherit_acl: Option<bool>,
    pub region_code: Option<String>,
    pub default_locale: Option<String>,
    pub position: Option<i32>,
    pub properties: Option<JsonValue>,
    pub create_backing_project: Option<bool>,
    pub modules: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[allow(clippy::option_option)]
pub struct UpdateSpaceRequest {
    pub parent_id: Option<Uuid>,
    pub node_kind: Option<String>,
    pub slug: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub inherit_acl: Option<bool>,
    pub region_code: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub default_locale: Option<Option<String>>,
    pub position: Option<i32>,
    pub properties: Option<JsonValue>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub archived_at: Option<Option<Timestamp>>,
}

#[derive(Debug, Deserialize)]
pub struct CreateMountRequest {
    pub module_kind: String,
    pub target_id: Option<Uuid>,
    pub source_space_id: Option<Uuid>,
    pub mount_mode: Option<String>,
    pub position: Option<i32>,
    pub enabled: Option<bool>,
    pub regions: Option<Vec<String>>,
    pub locales: Option<Vec<String>>,
    pub config: Option<JsonValue>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateMountRequest {
    pub enabled: Option<bool>,
    pub position: Option<i32>,
    pub regions: Option<Vec<String>>,
    pub locales: Option<Vec<String>>,
    pub config: Option<JsonValue>,
}

#[derive(Debug, Deserialize)]
pub struct ApplyPresetRequest {
    pub preset: String,
    pub region_code: Option<String>,
    pub default_locale: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListSpaceLinksQuery {
    pub source_kind: Option<String>,
    pub source_id: Option<String>,
    pub target_kind: Option<String>,
    pub target_id: Option<String>,
    pub entity_kind: Option<String>,
    pub entity_id: Option<String>,
    pub space_id: Option<Uuid>,
    pub relation_type: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSpaceLinkRequest {
    pub source_kind: String,
    pub source_id: String,
    pub source_space_id: Option<Uuid>,
    pub target_kind: String,
    pub target_id: String,
    pub target_space_id: Option<Uuid>,
    pub relation_type: String,
    pub metadata: Option<JsonValue>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpaceResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub path: Vec<Uuid>,
    pub depth: i16,
    pub node_kind: String,
    pub slug: String,
    pub name: String,
    pub icon: String,
    pub inherit_acl: bool,
    pub is_system_root: bool,
    pub region_code: String,
    pub default_locale: Option<String>,
    pub position: i32,
    pub properties: JsonValue,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub archived_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MountResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub space_id: Uuid,
    pub module_kind: String,
    pub target_id: Option<Uuid>,
    pub mount_mode: String,
    pub position: i32,
    pub enabled: bool,
    pub regions: Vec<String>,
    pub locales: Vec<String>,
    pub config: JsonValue,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub source_kind: String,
    pub source_id: String,
    pub source_space_id: Option<Uuid>,
    pub target_kind: String,
    pub target_id: String,
    pub target_space_id: Option<Uuid>,
    pub relation_type: String,
    pub metadata: JsonValue,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct SpacesTreeResponse {
    pub spaces: Vec<SpaceResponse>,
    pub mounts: Vec<MountResponse>,
}

#[derive(Debug, Serialize)]
pub struct CreateSpaceResponse {
    pub space: SpaceResponse,
    pub mounts: Vec<MountResponse>,
}

#[derive(Debug, Serialize)]
pub struct ApplyPresetResponse {
    pub preset: String,
    pub spaces: Vec<SpaceResponse>,
    pub mounts: Vec<MountResponse>,
}

#[derive(Debug, Serialize)]
pub struct LinksListResponse {
    pub links: Vec<LinkResponse>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn node_kind_rejects_user_workspace_root() {
        assert_eq!(NodeKind::parse("workspace_root").unwrap(), NodeKind::WorkspaceRoot);
        assert!(NodeKind::parse_user_creatable("workspace_root").is_err());
        assert_eq!(NodeKind::parse_user_creatable("store").unwrap(), NodeKind::Store);
        assert!(NodeKind::parse("unknown").is_err());
    }

    #[test]
    fn slug_generation_and_validation() {
        assert_eq!(slugify_name("Orders & Fulfillment"), "orders-fulfillment");
        assert_eq!(slugify_name("   !!!   "), "space");
        assert!(validate_slug("_root").is_err());
        assert!(validate_slug("Bad Slug!").is_err());
        assert_eq!(validate_slug("Store-01_cn").unwrap(), "store-01_cn");

        let id = Uuid::parse_str("12345678-90ab-cdef-1234-567890abcdef").unwrap();
        assert_eq!(suffixed_slug("retail-store", id), "retail-store-123456");
        assert_eq!(backing_project_key(id), "SP1234567890");
    }

    #[test]
    fn move_cycle_and_depth_validation() {
        let root = Uuid::new_v4();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        // Moving A into itself or its descendant B must fail with cycle error.
        assert!(validate_move_target(a, 1, 2, &[root, a], 1).is_err());
        assert!(validate_move_target(a, 1, 2, &[root, a, b], 2).is_err());

        // Moving A (height 1) under C (depth 1) yields delta +1 and max depth 3 <= 16.
        assert_eq!(validate_move_target(a, 1, 2, &[root, c], 1).unwrap(), 1);

        // Exceeding depth 16 fails.
        assert!(validate_move_target(a, 1, 3, &[root, c], 14).is_err());
        // Exactly depth 16 succeeds (parent at 13 -> moved root at 14, deepest leaf at 16).
        assert_eq!(validate_move_target(a, 1, 3, &[root, c], 13).unwrap(), 13);
    }

    #[test]
    fn subtree_path_rewrite_matches_hierarchy() {
        let root = Uuid::new_v4();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();

        // Move A (depth 1, path [root, a]) under C (path [root, c])
        assert_eq!(
            rewrite_subtree_path(&[root, c], &[root, a], 1).unwrap(),
            vec![root, c, a]
        );
        assert_eq!(
            rewrite_subtree_path(&[root, c], &[root, a, b], 1).unwrap(),
            vec![root, c, a, b]
        );
        // Move A (now depth 2, path [root, c, a]) back under root (path [root])
        assert_eq!(
            rewrite_subtree_path(&[root], &[root, c, a, b], 2).unwrap(),
            vec![root, a, b]
        );
    }

    #[test]
    fn link_validation_enforces_uuid_except_external_and_proposal() {
        let id = Uuid::new_v4();
        assert_eq!(
            validate_link_entity_id(LinkEntityKind::WorkItem, &id.to_string(), "source_id").unwrap(),
            id.to_string()
        );
        assert!(validate_link_entity_id(LinkEntityKind::WorkItem, "not-a-uuid", "source_id").is_err());
        assert_eq!(
            validate_link_entity_id(LinkEntityKind::External, "https://example.com/order/1", "target_id").unwrap(),
            "https://example.com/order/1"
        );
        assert_eq!(
            validate_link_entity_id(LinkEntityKind::External, "http://example.com/path", "target_id").unwrap(),
            "http://example.com/path"
        );
        assert_eq!(
            validate_link_entity_id(LinkEntityKind::External, "mailto:ops@example.com", "target_id").unwrap(),
            "mailto:ops@example.com"
        );
        assert_eq!(
            validate_link_entity_id(LinkEntityKind::Proposal, "PROP-42", "target_id").unwrap(),
            "PROP-42"
        );

        // M4: Unsafe schemes, relative paths, and protocol-relative URLs must be rejected.
        for unsafe_url in [
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "blob:https://example.com/1234",
            "file:///etc/passwd",
            "vbscript:msgbox(1)",
            "/relative/path",
            "relative/path",
            "//evil.example.com/phish",
            "mailto:",
            "https://",
        ] {
            assert!(
                validate_link_entity_id(LinkEntityKind::External, unsafe_url, "target_id").is_err(),
                "expected `{unsafe_url}` to be rejected"
            );
        }
    }

    #[test]
    fn update_space_double_option_distinguishes_omitted_vs_null() {
        let omitted: UpdateSpaceRequest = serde_json::from_str(r#"{"name":"Store"}"#).unwrap();
        assert_eq!(omitted.default_locale, None);
        assert_eq!(omitted.archived_at, None);

        let cleared: UpdateSpaceRequest =
            serde_json::from_str(r#"{"default_locale":null,"archived_at":null}"#).unwrap();
        assert_eq!(cleared.default_locale, Some(None));
        assert_eq!(cleared.archived_at, Some(None));

        let set: UpdateSpaceRequest = serde_json::from_str(r#"{"default_locale":"zh-CN"}"#).unwrap();
        assert_eq!(set.default_locale, Some(Some("zh-CN".to_string())));
    }
}
