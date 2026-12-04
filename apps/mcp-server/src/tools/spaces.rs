//! Composable workspace spaces, mounted modules, presets and cross-entity links
//! (`sv_spaces`, `sv_mounts`, `sv_links`).
//!
//! Every tool acts in the workspace bound to the calling credential (`client.workspace()`), never
//! accepting an arbitrary `workspace_id` argument. Authorization (workspace admin for creating or
//! deleting spaces and applying presets, workspace membership and scoped-bot project access checks
//! for updates, mounts and links) is enforced by the API handlers in `apps/api/src/spaces/store.rs`.

use crate::client::{ListSpaceLinksQuery, ListSpacesQuery, SylvodeClient};
use crate::protocol::{CallToolResult, ToolDefinition};
use serde::Deserialize;
use serde_json::{Value, json};

const UUID_PATTERN: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";

const CREATABLE_NODE_KINDS: [&str; 5] = ["space", "store", "region", "asset", "app_space"];
const MODULE_KINDS: [&str; 12] = [
    "work_items",
    "board",
    "sprints",
    "forms",
    "form",
    "flow",
    "site",
    "installation",
    "governance",
    "layout",
    "alerts",
    "ai_runner",
];
const MOUNT_MODES: [&str; 3] = ["owned", "linked", "inherited"];
const LINK_ENTITY_KINDS: [&str; 10] = [
    "space",
    "work_item",
    "form",
    "form_record",
    "flow_page",
    "site",
    "proposal",
    "alert",
    "installation",
    "external",
];
const PRESET_KINDS: [&str; 5] = ["retail_store", "solo_shop", "factory_ops", "software_ai", "blank_diy"];

const MAX_LINKS_LIMIT: u64 = 200;

fn uuid_property(description: &str) -> Value {
    json!({
        "type": "string",
        "description": description,
        "pattern": UUID_PATTERN
    })
}

fn pretty(value: &Value) -> CallToolResult {
    CallToolResult::success(serde_json::to_string_pretty(value).unwrap_or_default())
}

/// All 11 composable substrate tool definitions, in registry order.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        list_spaces_tool(),
        create_space_tool(),
        update_space_tool(),
        delete_space_tool(),
        apply_preset_tool(),
        create_mount_tool(),
        update_mount_tool(),
        delete_mount_tool(),
        list_links_tool(),
        create_link_tool(),
        delete_link_tool(),
    ]
}

// -----------------------------------------------------------------------------
// spaces.*
// -----------------------------------------------------------------------------

pub fn list_spaces_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "spaces.list".to_string(),
        description: "List the composable spaces tree and mounted modules in the workspace bound to this token. \
Optionally filter mounts by region or locale, or include archived spaces."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "region": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 32,
                    "description": "Filter mounted modules by region code, e.g. 'global', 'cn', 'eu' (optional)"
                },
                "locale": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 16,
                    "description": "Filter mounted modules by BCP-47 locale, e.g. 'en', 'zh-CN' (optional)"
                },
                "include_archived": {
                    "type": "boolean",
                    "description": "Include archived spaces in the returned tree (optional, defaults to false)"
                }
            }
        }),
    }
}

#[derive(Debug, Deserialize)]
struct ListSpacesInput {
    region: Option<String>,
    locale: Option<String>,
    include_archived: Option<bool>,
}

pub async fn list_spaces(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: ListSpacesInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let query = ListSpacesQuery {
        region: input.region.as_deref(),
        locale: input.locale.as_deref(),
        include_archived: input.include_archived,
    };
    match client.list_spaces(&query).await {
        Ok(tree) => pretty(&tree),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn create_space_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "spaces.create".to_string(),
        description: "Create a composable space in the bound workspace, optionally with a backing project and initial \
mounted modules. Requires workspace admin permission."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 120,
                    "description": "Display name of the space (1 to 120 characters)"
                },
                "parent_id": uuid_property("Parent space UUID (optional; defaults to workspace root)"),
                "node_kind": {
                    "type": "string",
                    "enum": CREATABLE_NODE_KINDS,
                    "description": "Node kind (optional; defaults to 'space')"
                },
                "slug": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "URL-safe lowercase slug (optional; generated from name when omitted)"
                },
                "icon": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "Icon identifier (optional)"
                },
                "inherit_acl": {
                    "type": "boolean",
                    "description": "Whether the space inherits parent ACL rules (optional)"
                },
                "region_code": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 32,
                    "description": "Primary region code, e.g. 'global' or 'cn' (optional)"
                },
                "default_locale": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 16,
                    "description": "Default BCP-47 locale, e.g. 'en' or 'zh-CN' (optional)"
                },
                "position": {
                    "type": "integer",
                    "description": "Sort position among sibling spaces (optional)"
                },
                "properties": {
                    "type": "object",
                    "description": "Arbitrary JSON object metadata for the space (optional)"
                },
                "create_backing_project": {
                    "type": "boolean",
                    "description": "Create and link a backing project for project-scoped modules (optional)"
                },
                "modules": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": MODULE_KINDS
                    },
                    "description": "Initial module kinds to mount onto the new space (optional)"
                }
            },
            "required": ["name"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct CreateSpaceInput {
    name: String,
    parent_id: Option<String>,
    node_kind: Option<String>,
    slug: Option<String>,
    icon: Option<String>,
    inherit_acl: Option<bool>,
    region_code: Option<String>,
    default_locale: Option<String>,
    position: Option<i32>,
    properties: Option<Value>,
    create_backing_project: Option<bool>,
    modules: Option<Vec<String>>,
}

pub async fn create_space(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: CreateSpaceInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    body.insert("name".to_string(), json!(input.name));
    if let Some(v) = input.parent_id {
        body.insert("parent_id".to_string(), json!(v));
    }
    if let Some(v) = input.node_kind {
        body.insert("node_kind".to_string(), json!(v));
    }
    if let Some(v) = input.slug {
        body.insert("slug".to_string(), json!(v));
    }
    if let Some(v) = input.icon {
        body.insert("icon".to_string(), json!(v));
    }
    if let Some(v) = input.inherit_acl {
        body.insert("inherit_acl".to_string(), json!(v));
    }
    if let Some(v) = input.region_code {
        body.insert("region_code".to_string(), json!(v));
    }
    if let Some(v) = input.default_locale {
        body.insert("default_locale".to_string(), json!(v));
    }
    if let Some(v) = input.position {
        body.insert("position".to_string(), json!(v));
    }
    if let Some(v) = input.properties {
        body.insert("properties".to_string(), v);
    }
    if let Some(v) = input.create_backing_project {
        body.insert("create_backing_project".to_string(), json!(v));
    }
    if let Some(v) = input.modules {
        body.insert("modules".to_string(), json!(v));
    }
    match client.create_space(Value::Object(body)).await {
        Ok(created) => pretty(&created),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn update_space_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "spaces.update".to_string(),
        description: "Update a composable space: rename, move under another parent, change node kind, slug, icon, \
region, default locale, position, properties, or archive/restore it. Send only the fields to change."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "space_id": uuid_property("UUID of the space to update"),
                "parent_id": uuid_property("New parent space UUID to move this subtree under (optional)"),
                "node_kind": {
                    "type": "string",
                    "enum": CREATABLE_NODE_KINDS,
                    "description": "New node kind (optional)"
                },
                "slug": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "New URL-safe slug (optional)"
                },
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 120,
                    "description": "New display name (optional)"
                },
                "icon": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "New icon identifier (optional)"
                },
                "inherit_acl": {
                    "type": "boolean",
                    "description": "Whether the space inherits parent ACL rules (optional)"
                },
                "region_code": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 32,
                    "description": "New region code (optional)"
                },
                "default_locale": {
                    "type": ["string", "null"],
                    "description": "New default BCP-47 locale, or null to clear (optional)"
                },
                "position": {
                    "type": "integer",
                    "description": "New sort position among siblings (optional)"
                },
                "properties": {
                    "type": "object",
                    "description": "Replacement JSON object metadata (optional)"
                },
                "archived_at": {
                    "type": ["string", "null"],
                    "description": "RFC 3339 timestamp to archive the space, or null to restore (optional)"
                }
            },
            "required": ["space_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct UpdateSpaceInput {
    space_id: String,
    parent_id: Option<String>,
    node_kind: Option<String>,
    slug: Option<String>,
    name: Option<String>,
    icon: Option<String>,
    inherit_acl: Option<bool>,
    region_code: Option<String>,
    default_locale: Option<String>,
    position: Option<i32>,
    properties: Option<Value>,
    archived_at: Option<String>,
}

pub async fn update_space(client: &SylvodeClient, args: Value) -> CallToolResult {
    let default_locale_given = args.get("default_locale").is_some();
    let archived_at_given = args.get("archived_at").is_some();
    let input: UpdateSpaceInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    if let Some(v) = input.parent_id {
        body.insert("parent_id".to_string(), json!(v));
    }
    if let Some(v) = input.node_kind {
        body.insert("node_kind".to_string(), json!(v));
    }
    if let Some(v) = input.slug {
        body.insert("slug".to_string(), json!(v));
    }
    if let Some(v) = input.name {
        body.insert("name".to_string(), json!(v));
    }
    if let Some(v) = input.icon {
        body.insert("icon".to_string(), json!(v));
    }
    if let Some(v) = input.inherit_acl {
        body.insert("inherit_acl".to_string(), json!(v));
    }
    if let Some(v) = input.region_code {
        body.insert("region_code".to_string(), json!(v));
    }
    if default_locale_given {
        let value = match input.default_locale.as_deref() {
            None | Some("") => Value::Null,
            Some(locale) => json!(locale),
        };
        body.insert("default_locale".to_string(), value);
    }
    if let Some(v) = input.position {
        body.insert("position".to_string(), json!(v));
    }
    if let Some(v) = input.properties {
        body.insert("properties".to_string(), v);
    }
    if archived_at_given {
        let value = match input.archived_at.as_deref() {
            None | Some("") => Value::Null,
            Some(ts) => json!(ts),
        };
        body.insert("archived_at".to_string(), value);
    }
    if body.is_empty() {
        return CallToolResult::error(
            "Invalid input: supply at least one field to update (name, parent_id, node_kind, slug, icon, inherit_acl, region_code, default_locale, position, properties, or archived_at)",
        );
    }
    match client.update_space(&input.space_id, Value::Object(body)).await {
        Ok(updated) => pretty(&updated),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn delete_space_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "spaces.delete".to_string(),
        description:
            "Delete a composable space (and its mounts) in the bound workspace. Cannot delete the system root \
space. Requires workspace admin permission."
                .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "space_id": uuid_property("UUID of the space to delete")
            },
            "required": ["space_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct DeleteSpaceInput {
    space_id: String,
}

pub async fn delete_space(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: DeleteSpaceInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    match client.delete_space(&input.space_id).await {
        Ok(result) => pretty(&result),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn apply_preset_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "spaces.apply_preset".to_string(),
        description: "Scaffold a workspace with a built-in composable spaces preset (retail_store, solo_shop, \
factory_ops, software_ai, or blank_diy). Requires workspace admin permission."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "preset": {
                    "type": "string",
                    "enum": PRESET_KINDS,
                    "description": "Built-in composable workspace preset identifier"
                },
                "region_code": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 32,
                    "description": "Primary region code for scaffolded spaces and mounts (optional)"
                },
                "default_locale": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 16,
                    "description": "Default BCP-47 locale for scaffolded spaces (optional)"
                }
            },
            "required": ["preset"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct ApplyPresetInput {
    preset: String,
    region_code: Option<String>,
    default_locale: Option<String>,
}

pub async fn apply_preset(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: ApplyPresetInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    body.insert("preset".to_string(), json!(input.preset));
    if let Some(v) = input.region_code {
        body.insert("region_code".to_string(), json!(v));
    }
    if let Some(v) = input.default_locale {
        body.insert("default_locale".to_string(), json!(v));
    }
    match client.apply_space_preset(Value::Object(body)).await {
        Ok(applied) => pretty(&applied),
        Err(e) => CallToolResult::error(e),
    }
}

// -----------------------------------------------------------------------------
// mounts.*
// -----------------------------------------------------------------------------

pub fn create_mount_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "mounts.create".to_string(),
        description: "Mount a module (work_items, board, sprints, forms, form, flow, site, installation, governance, \
layout, alerts, or ai_runner) onto a composable space."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "space_id": uuid_property("UUID of the target space"),
                "module_kind": {
                    "type": "string",
                    "enum": MODULE_KINDS,
                    "description": "Module kind to mount onto the space"
                },
                "target_id": uuid_property("Optional backing target resource UUID (e.g. project, form, site, or installation UUID)"),
                "source_space_id": uuid_property("Optional source space UUID when linking or inheriting a mount"),
                "mount_mode": {
                    "type": "string",
                    "enum": MOUNT_MODES,
                    "description": "Mount ownership mode: owned, linked, or inherited (optional; defaults to owned)"
                },
                "position": {
                    "type": "integer",
                    "description": "Sort position within the space navigation (optional)"
                },
                "enabled": {
                    "type": "boolean",
                    "description": "Whether the mount is enabled (optional; defaults to true)"
                },
                "regions": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "description": "Region codes where this mount is visible (optional; defaults to ['global'])"
                },
                "locales": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1, "maxLength": 16 },
                    "description": "BCP-47 locales where this mount is visible; empty means all locales (optional)"
                },
                "config": {
                    "type": "object",
                    "description": "Module-specific JSON object configuration (optional)"
                }
            },
            "required": ["space_id", "module_kind"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct CreateMountInput {
    space_id: String,
    module_kind: String,
    target_id: Option<String>,
    source_space_id: Option<String>,
    mount_mode: Option<String>,
    position: Option<i32>,
    enabled: Option<bool>,
    regions: Option<Vec<String>>,
    locales: Option<Vec<String>>,
    config: Option<Value>,
}

pub async fn create_mount(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: CreateMountInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    body.insert("module_kind".to_string(), json!(input.module_kind));
    if let Some(v) = input.target_id {
        body.insert("target_id".to_string(), json!(v));
    }
    if let Some(v) = input.source_space_id {
        body.insert("source_space_id".to_string(), json!(v));
    }
    if let Some(v) = input.mount_mode {
        body.insert("mount_mode".to_string(), json!(v));
    }
    if let Some(v) = input.position {
        body.insert("position".to_string(), json!(v));
    }
    if let Some(v) = input.enabled {
        body.insert("enabled".to_string(), json!(v));
    }
    if let Some(v) = input.regions {
        body.insert("regions".to_string(), json!(v));
    }
    if let Some(v) = input.locales {
        body.insert("locales".to_string(), json!(v));
    }
    if let Some(v) = input.config {
        body.insert("config".to_string(), v);
    }
    match client.create_mount(&input.space_id, Value::Object(body)).await {
        Ok(created) => pretty(&created),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn update_mount_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "mounts.update".to_string(),
        description: "Update a module mount on a composable space: toggle enabled, reorder position, update visible \
regions/locales, or replace its JSON config. Send only the fields to change."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "space_id": uuid_property("UUID of the space owning the mount"),
                "mount_id": uuid_property("UUID of the mount to update"),
                "enabled": {
                    "type": "boolean",
                    "description": "Enable or disable the mount (optional)"
                },
                "position": {
                    "type": "integer",
                    "description": "New sort position within the space (optional)"
                },
                "regions": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1, "maxLength": 32 },
                    "description": "Replacement list of region codes (optional)"
                },
                "locales": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1, "maxLength": 16 },
                    "description": "Replacement list of BCP-47 locales (optional)"
                },
                "config": {
                    "type": "object",
                    "description": "Replacement JSON object configuration (optional)"
                }
            },
            "required": ["space_id", "mount_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct UpdateMountInput {
    space_id: String,
    mount_id: String,
    enabled: Option<bool>,
    position: Option<i32>,
    regions: Option<Vec<String>>,
    locales: Option<Vec<String>>,
    config: Option<Value>,
}

pub async fn update_mount(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: UpdateMountInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    if let Some(v) = input.enabled {
        body.insert("enabled".to_string(), json!(v));
    }
    if let Some(v) = input.position {
        body.insert("position".to_string(), json!(v));
    }
    if let Some(v) = input.regions {
        body.insert("regions".to_string(), json!(v));
    }
    if let Some(v) = input.locales {
        body.insert("locales".to_string(), json!(v));
    }
    if let Some(v) = input.config {
        body.insert("config".to_string(), v);
    }
    if body.is_empty() {
        return CallToolResult::error(
            "Invalid input: supply at least one field to update (enabled, position, regions, locales, or config)",
        );
    }
    match client
        .update_mount(&input.space_id, &input.mount_id, Value::Object(body))
        .await
    {
        Ok(updated) => pretty(&updated),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn delete_mount_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "mounts.delete".to_string(),
        description: "Delete a module mount from a composable space. The underlying module data is not deleted."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "space_id": uuid_property("UUID of the space owning the mount"),
                "mount_id": uuid_property("UUID of the mount to delete")
            },
            "required": ["space_id", "mount_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct DeleteMountInput {
    space_id: String,
    mount_id: String,
}

pub async fn delete_mount(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: DeleteMountInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    match client.delete_mount(&input.space_id, &input.mount_id).await {
        Ok(result) => pretty(&result),
        Err(e) => CallToolResult::error(e),
    }
}

// -----------------------------------------------------------------------------
// links.*
// -----------------------------------------------------------------------------

pub fn list_links_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "links.list".to_string(),
        description: "List cross-entity links in the bound workspace with optional filters by source, target, either \
endpoint (entity_kind/entity_id), space_id, relation_type, and limit."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "source_kind": {
                    "type": "string",
                    "enum": LINK_ENTITY_KINDS,
                    "description": "Filter by source entity kind (optional)"
                },
                "source_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 255,
                    "description": "Filter by source entity identifier (optional)"
                },
                "target_kind": {
                    "type": "string",
                    "enum": LINK_ENTITY_KINDS,
                    "description": "Filter by target entity kind (optional)"
                },
                "target_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 255,
                    "description": "Filter by target entity identifier (optional)"
                },
                "entity_kind": {
                    "type": "string",
                    "enum": LINK_ENTITY_KINDS,
                    "description": "Filter where either source or target has this entity kind (optional)"
                },
                "entity_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 255,
                    "description": "Filter where either source or target has this entity identifier (optional)"
                },
                "space_id": uuid_property("Filter links associated with this space UUID (optional)"),
                "relation_type": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "Filter by relation type, e.g. 'blocks', 'fulfills', 'references' (optional)"
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_LINKS_LIMIT,
                    "description": "Maximum number of links to return (optional, 1 to 200)"
                }
            }
        }),
    }
}

#[derive(Debug, Deserialize)]
struct ListLinksInput {
    source_kind: Option<String>,
    source_id: Option<String>,
    target_kind: Option<String>,
    target_id: Option<String>,
    entity_kind: Option<String>,
    entity_id: Option<String>,
    space_id: Option<String>,
    relation_type: Option<String>,
    limit: Option<u64>,
}

pub async fn list_links(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: ListLinksInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let query = ListSpaceLinksQuery {
        source_kind: input.source_kind.as_deref(),
        source_id: input.source_id.as_deref(),
        target_kind: input.target_kind.as_deref(),
        target_id: input.target_id.as_deref(),
        entity_kind: input.entity_kind.as_deref(),
        entity_id: input.entity_id.as_deref(),
        space_id: input.space_id.as_deref(),
        relation_type: input.relation_type.as_deref(),
        limit: input.limit,
    };
    match client.list_space_links(&query).await {
        Ok(links) => pretty(&links),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn create_link_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "links.create".to_string(),
        description: "Create a typed cross-entity link in the bound workspace (connecting spaces, work items, forms, \
form records, Flow pages, sites, proposals, alerts, installations, or external references)."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "source_kind": {
                    "type": "string",
                    "enum": LINK_ENTITY_KINDS,
                    "description": "Kind of the source entity"
                },
                "source_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 255,
                    "description": "Identifier of the source entity (UUID except for external or proposal)"
                },
                "source_space_id": uuid_property("Optional space UUID associated with the source entity"),
                "target_kind": {
                    "type": "string",
                    "enum": LINK_ENTITY_KINDS,
                    "description": "Kind of the target entity"
                },
                "target_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 255,
                    "description": "Identifier of the target entity (UUID except for external or proposal)"
                },
                "target_space_id": uuid_property("Optional space UUID associated with the target entity"),
                "relation_type": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "description": "Lowercase relation type (e.g. 'related_to', 'fulfills', 'blocks', 'references')"
                },
                "metadata": {
                    "type": "object",
                    "description": "Optional JSON object metadata attached to the link"
                }
            },
            "required": ["source_kind", "source_id", "target_kind", "target_id", "relation_type"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct CreateLinkInput {
    source_kind: String,
    source_id: String,
    source_space_id: Option<String>,
    target_kind: String,
    target_id: String,
    target_space_id: Option<String>,
    relation_type: String,
    metadata: Option<Value>,
}

pub async fn create_link(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: CreateLinkInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    body.insert("source_kind".to_string(), json!(input.source_kind));
    body.insert("source_id".to_string(), json!(input.source_id));
    if let Some(v) = input.source_space_id {
        body.insert("source_space_id".to_string(), json!(v));
    }
    body.insert("target_kind".to_string(), json!(input.target_kind));
    body.insert("target_id".to_string(), json!(input.target_id));
    if let Some(v) = input.target_space_id {
        body.insert("target_space_id".to_string(), json!(v));
    }
    body.insert("relation_type".to_string(), json!(input.relation_type));
    if let Some(v) = input.metadata {
        body.insert("metadata".to_string(), v);
    }
    match client.create_space_link(Value::Object(body)).await {
        Ok(created) => pretty(&created),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn delete_link_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "links.delete".to_string(),
        description: "Delete a cross-entity link in the bound workspace by link_id.".to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "link_id": uuid_property("UUID of the link to delete")
            },
            "required": ["link_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct DeleteLinkInput {
    link_id: String,
}

pub async fn delete_link(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: DeleteLinkInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    match client.delete_space_link(&input.link_id).await {
        Ok(result) => pretty(&result),
        Err(e) => CallToolResult::error(e),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::server::McpServer;
    use crate::tools::catalog::{self, CONFIRM_TOOLS};
    use crate::tools::entry;
    use crate::tools::test_support::{Api, Policy, UUID};
    use platform::config::McpToolMode;

    const UUID_2: &str = "22222222-2222-4222-8222-222222222222";

    #[tokio::test]
    async fn spaces_mounts_and_links_dispatch_to_exact_rest_routes() {
        let api = Api::spawn(Policy::Permissive).await.expect("api");
        let server = McpServer::new(api.client().expect("client"), McpToolMode::Full);

        // 1. spaces.list
        let res = server
            .call_tool(
                "spaces.list",
                json!({"region": "cn", "locale": "zh-CN", "include_archived": true}),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/api/v1/workspaces/workspace-1/spaces");
        assert_eq!(req.query, "region=cn&locale=zh-CN&include_archived=true");

        // 2. spaces.create
        api.clear();
        let res = server
            .call_tool(
                "spaces.create",
                json!({"name": "Flagship Store", "node_kind": "store", "region_code": "cn", "modules": ["forms", "site"]}),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/v1/workspaces/workspace-1/spaces");
        assert_eq!(
            req.body,
            json!({"name": "Flagship Store", "node_kind": "store", "region_code": "cn", "modules": ["forms", "site"]})
        );

        // 3. spaces.update (including double-option null forwarding)
        api.clear();
        let res = server
            .call_tool(
                "spaces.update",
                json!({"space_id": UUID, "name": "Renamed", "default_locale": null, "archived_at": null}),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "PATCH");
        assert_eq!(req.path, format!("/api/v1/workspaces/workspace-1/spaces/{UUID}"));
        assert_eq!(
            req.body,
            json!({"name": "Renamed", "default_locale": null, "archived_at": null})
        );

        // 4. spaces.delete
        api.clear();
        let res = server.call_tool("spaces.delete", json!({"space_id": UUID})).await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "DELETE");
        assert_eq!(req.path, format!("/api/v1/workspaces/workspace-1/spaces/{UUID}"));

        // 5. spaces.apply_preset
        api.clear();
        let res = server
            .call_tool(
                "spaces.apply_preset",
                json!({"preset": "retail_store", "region_code": "global", "default_locale": "en"}),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/v1/workspaces/workspace-1/spaces/apply-preset");
        assert_eq!(
            req.body,
            json!({"preset": "retail_store", "region_code": "global", "default_locale": "en"})
        );

        // 6. mounts.create
        api.clear();
        let res = server
            .call_tool(
                "mounts.create",
                json!({"space_id": UUID, "module_kind": "forms", "mount_mode": "owned", "regions": ["global", "cn"]}),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, format!("/api/v1/workspaces/workspace-1/spaces/{UUID}/mounts"));
        assert_eq!(
            req.body,
            json!({"module_kind": "forms", "mount_mode": "owned", "regions": ["global", "cn"]})
        );

        // 7. mounts.update
        api.clear();
        let res = server
            .call_tool(
                "mounts.update",
                json!({"space_id": UUID, "mount_id": UUID_2, "enabled": false, "position": 3}),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "PATCH");
        assert_eq!(
            req.path,
            format!("/api/v1/workspaces/workspace-1/spaces/{UUID}/mounts/{UUID_2}")
        );
        assert_eq!(req.body, json!({"enabled": false, "position": 3}));

        // 8. mounts.delete
        api.clear();
        let res = server
            .call_tool("mounts.delete", json!({"space_id": UUID, "mount_id": UUID_2}))
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "DELETE");
        assert_eq!(
            req.path,
            format!("/api/v1/workspaces/workspace-1/spaces/{UUID}/mounts/{UUID_2}")
        );

        // 9. links.list
        api.clear();
        let res = server
            .call_tool(
                "links.list",
                json!({"entity_kind": "space", "entity_id": UUID, "relation_type": "fulfills", "limit": 25}),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/api/v1/workspaces/workspace-1/links");
        assert_eq!(
            req.query,
            format!("entity_kind=space&entity_id={UUID}&relation_type=fulfills&limit=25")
        );

        // 10. links.create
        api.clear();
        let res = server
            .call_tool(
                "links.create",
                json!({
                    "source_kind": "space",
                    "source_id": UUID,
                    "target_kind": "external",
                    "target_id": "https://example.com/order/1",
                    "relation_type": "references",
                    "metadata": {"note": "order"}
                }),
            )
            .await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/v1/workspaces/workspace-1/links");
        assert_eq!(
            req.body,
            json!({
                "source_kind": "space",
                "source_id": UUID,
                "target_kind": "external",
                "target_id": "https://example.com/order/1",
                "relation_type": "references",
                "metadata": {"note": "order"}
            })
        );

        // 11. links.delete
        api.clear();
        let res = server.call_tool("links.delete", json!({"link_id": UUID})).await;
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let req = api.seen().pop().expect("request");
        assert_eq!(req.method, "DELETE");
        assert_eq!(req.path, format!("/api/v1/workspaces/workspace-1/links/{UUID}"));
    }

    #[tokio::test]
    async fn empty_updates_and_invalid_schemas_are_refused_locally() {
        let api = Api::spawn(Policy::Permissive).await.expect("api");
        let server = McpServer::new(api.client().expect("client"), McpToolMode::Full);

        for (tool, args) in [
            ("spaces.update", json!({"space_id": UUID})),
            ("mounts.update", json!({"space_id": UUID, "mount_id": UUID_2})),
            ("spaces.create", json!({"name": "X", "node_kind": "workspace_root"})),
            ("spaces.apply_preset", json!({"preset": "unknown_preset"})),
            ("mounts.create", json!({"space_id": UUID, "module_kind": "invalid"})),
            (
                "links.create",
                json!({
                    "source_kind": "bogus",
                    "source_id": UUID,
                    "target_kind": "space",
                    "target_id": UUID_2,
                    "relation_type": "relates"
                }),
            ),
            ("spaces.list", json!({"undeclared": 1})),
        ] {
            api.clear();
            let res = server.call_tool(tool, args).await;
            assert_eq!(res.is_error, Some(true), "{tool} should refuse invalid args");
            assert!(api.seen().is_empty(), "{tool} must not hit API on invalid args");
        }
    }

    #[test]
    fn destructive_composable_tools_carry_confirmation_metadata_and_are_searchable() {
        for destructive in ["spaces.delete", "mounts.delete", "links.delete"] {
            assert!(
                CONFIRM_TOOLS.contains(&destructive),
                "{destructive} must require confirm"
            );
        }
        let annotated = catalog::annotate(tool_definitions());
        for tool in &annotated {
            let is_destructive = matches!(tool.name.as_str(), "spaces.delete" | "mounts.delete" | "links.delete");
            assert_eq!(
                tool.annotations
                    .as_ref()
                    .and_then(|a| a.get("destructiveHint"))
                    .and_then(Value::as_bool)
                    == Some(true),
                is_destructive,
                "{}",
                tool.name
            );
            let search = entry::search(&json!({"query": tool.name, "limit": 3}), None).expect("search");
            assert_eq!(search["results"][0]["name"], json!(tool.name));
        }
    }
}
