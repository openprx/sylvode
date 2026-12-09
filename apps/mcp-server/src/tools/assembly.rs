//! AI 1-Sentence Atomic App Assembly (`sv.assembly.v1`) MCP tools.
//!
//! - `assembly.propose`: validates a declarative `sv.assembly.v1` blueprint, runs zero-trust
//!   preflight, and creates a pending `app_assembly` draft in the bound workspace.
//! - `assembly.list`: lists pending, approved, or committed `app_assembly` drafts with their
//!   preflight summaries.
//! - `assembly.commit`: commits a proposed `app_assembly` draft atomically inside a single
//!   `WsMode::Fence` transaction (requires workspace admin and MRTR confirmation).

use crate::client::SylvodeClient;
use crate::protocol::{CallToolResult, ToolDefinition};
use serde::Deserialize;
use serde_json::{Value, json};

const UUID_PATTERN: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";
const NODE_KINDS: [&str; 5] = ["space", "store", "region", "asset", "app_space"];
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
const PAYMENT_PROVIDERS: [&str; 4] = ["stripe", "adyen", "wechat", "alipay"];
const ASSEMBLY_STATUSES: [&str; 6] = ["pending", "approved", "committed", "rejected", "cancelled", "all"];

fn pretty(value: &Value) -> CallToolResult {
    CallToolResult::success(serde_json::to_string_pretty(value).unwrap_or_default())
}

/// All 3 atomic app assembly tool definitions, in registry order.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![propose_assembly_tool(), list_assemblies_tool(), commit_assembly_tool()]
}

pub fn propose_assembly_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "assembly.propose".to_string(),
        description: "Validate an `sv.assembly.v1` declarative app blueprint, run zero-trust preflight \
(counts, public exposure, CEL validation, SHA-256 digest), and save a pending `app_assembly` draft in the bound workspace."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["blueprint"],
            "properties": {
                "blueprint": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["schema", "title", "summary", "region_code", "spaces"],
                    "description": "Declarative `sv.assembly.v1` blueprint describing spaces, mounts, forms, and links",
                    "properties": {
                        "schema": {
                            "type": "string",
                            "const": "sv.assembly.v1",
                            "description": "Must be 'sv.assembly.v1'"
                        },
                        "title": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 120,
                            "description": "Display title of the assembled application"
                        },
                        "summary": {
                            "type": "string",
                            "maxLength": 2000,
                            "description": "Concise human-readable summary of what this assembly creates"
                        },
                        "region_code": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 32,
                            "description": "Target region code, e.g. 'global', 'cn', 'eu'"
                        },
                        "default_locale": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 16,
                            "description": "Optional BCP-47 default locale, e.g. 'en', 'zh-CN'"
                        },
                        "payment_provider": {
                            "type": "string",
                            "enum": PAYMENT_PROVIDERS,
                            "description": "Optional requested payment provider hint"
                        },
                        "spaces": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 24,
                            "description": "Hierarchical spaces to create (1 to 24 spaces, max depth 16)",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["slug", "name", "node_kind"],
                                "properties": {
                                    "parent_slug": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64,
                                        "description": "Optional parent space slug within this blueprint"
                                    },
                                    "slug": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64,
                                        "description": "Unique lowercase slug for this space"
                                    },
                                    "name": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 120,
                                        "description": "Display name for this space"
                                    },
                                    "node_kind": {
                                        "type": "string",
                                        "enum": NODE_KINDS,
                                        "description": "Space node kind"
                                    },
                                    "icon": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64,
                                        "description": "Optional icon identifier"
                                    },
                                    "modules": {
                                        "type": "array",
                                        "items": {
                                            "type": "string",
                                            "enum": MODULE_KINDS
                                        },
                                        "description": "Modules to mount onto this space"
                                    }
                                }
                            }
                        },
                        "forms": {
                            "type": "array",
                            "maxItems": 64,
                            "description": "Universal forms (`sv.form.schema.v2`) to create inside the assembled spaces",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["space_slug", "key", "name", "fields"],
                                "properties": {
                                    "space_slug": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64,
                                        "description": "Slug of the blueprint space owning this form"
                                    },
                                    "key": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64,
                                        "description": "Unique form key within the space"
                                    },
                                    "name": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 120,
                                        "description": "Display name of the form"
                                    },
                                    "fields": {
                                        "type": "array",
                                        "items": { "type": "object" },
                                        "description": "Array of form field definitions"
                                    },
                                    "transitions": {
                                        "type": "array",
                                        "items": { "type": "object" },
                                        "description": "Optional state transition definitions with CEL guards"
                                    }
                                }
                            }
                        },
                        "links": {
                            "type": "array",
                            "maxItems": 128,
                            "description": "Typed links connecting assembled spaces",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["source_space_slug", "target_space_slug", "relation_type"],
                                "properties": {
                                    "source_space_slug": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64
                                    },
                                    "target_space_slug": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64
                                    },
                                    "relation_type": {
                                        "type": "string",
                                        "minLength": 1,
                                        "maxLength": 64
                                    }
                                }
                            }
                        }
                    }
                },
                "note": {
                    "type": "string",
                    "maxLength": 2000,
                    "description": "Optional note for the reviewing workspace administrator"
                }
            }
        }),
    }
}

#[derive(Debug, Deserialize)]
struct ProposeAssemblyInput {
    blueprint: Value,
    note: Option<String>,
}

pub async fn propose_assembly(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: ProposeAssemblyInput = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    body.insert("blueprint".to_string(), input.blueprint);
    if let Some(note) = input.note {
        body.insert("note".to_string(), json!(note));
    }
    match client.propose_assembly(Value::Object(body)).await {
        Ok(resp) => pretty(&resp),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn list_assemblies_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "assembly.list".to_string(),
        description: "List proposed, approved, or committed `sv.assembly.v1` app assembly drafts and their preflight summaries in the bound workspace."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "status": {
                    "type": "string",
                    "enum": ASSEMBLY_STATUSES,
                    "description": "Optional status filter (defaults to pending, approved, and committed)"
                }
            }
        }),
    }
}

#[derive(Debug, Deserialize)]
struct ListAssembliesInput {
    status: Option<String>,
}

pub async fn list_assemblies(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: ListAssembliesInput = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    match client.list_assemblies(input.status.as_deref()).await {
        Ok(resp) => pretty(&resp),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn commit_assembly_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "assembly.commit".to_string(),
        description: "Atomically commit a pending or approved `sv.assembly.v1` app assembly draft in a single database transaction (creates all spaces, backing projects, mounts, forms, and links). Requires workspace administrator permission and confirmation."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["draft_id"],
            "properties": {
                "draft_id": {
                    "type": "string",
                    "pattern": UUID_PATTERN,
                    "description": "UUID of the `app_assembly` draft to commit"
                },
                "digest": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "Optional SHA-256 preflight digest to verify against the stored blueprint before committing"
                },
                "comment": {
                    "type": "string",
                    "maxLength": 2000,
                    "description": "Optional commit review comment"
                }
            }
        }),
    }
}

#[derive(Debug, Deserialize)]
struct CommitAssemblyInput {
    draft_id: String,
    digest: Option<String>,
    comment: Option<String>,
}

pub async fn commit_assembly(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: CommitAssemblyInput = match serde_json::from_value(args) {
        Ok(v) => v,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let mut body = serde_json::Map::new();
    if let Some(digest) = input.digest {
        body.insert("digest".to_string(), json!(digest));
    }
    if let Some(comment) = input.comment {
        body.insert("comment".to_string(), json!(comment));
    }
    match client.commit_assembly(&input.draft_id, Value::Object(body)).await {
        Ok(resp) => pretty(&resp),
        Err(e) => CallToolResult::error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::catalog::{self, CONFIRM_TOOLS};

    #[test]
    fn assembly_tools_are_registered_and_commit_requires_confirmation() {
        let defs = tool_definitions();
        assert_eq!(defs.len(), 3);
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["assembly.propose", "assembly.list", "assembly.commit"]);
        assert!(CONFIRM_TOOLS.contains(&"assembly.commit"));
        assert!(!CONFIRM_TOOLS.contains(&"assembly.propose"));
        assert!(!CONFIRM_TOOLS.contains(&"assembly.list"));
        assert_eq!(
            catalog::meta("assembly.list").map(|m| m.access),
            Some(catalog::Access::Read)
        );
        assert_eq!(
            catalog::meta("assembly.propose").map(|m| m.access),
            Some(catalog::Access::Write)
        );
        assert_eq!(
            catalog::meta("assembly.commit").map(|m| m.access),
            Some(catalog::Access::Write)
        );
    }
}
