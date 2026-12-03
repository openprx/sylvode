//! `outputSchema` of the tools whose output Sylvode defines itself (JSON Schema 2020-12, modern era
//! only): the two entry tools that answer from the catalogue and the five task tools.
//!
//! The schemas name the stable top-level keys and leave the rest open (`additionalProperties: true`):
//! they pin what a client may rely on, not every field the API may add. Tools that pass an API
//! envelope through (`sylvode_read`, `sylvode_write`, the registry tools) have none: their shapes are
//! not specified here and a schema would drift from them.

use super::{entry, tasks};
use serde_json::{Value, json};

/// The tools that declare an `outputSchema`.
pub const OUTPUT_SCHEMA_TOOLS: [&str; 7] = [
    entry::OVERVIEW,
    entry::SEARCH,
    tasks::TASK_GET,
    tasks::TASK_ACK,
    tasks::TASK_PROGRESS,
    tasks::TASK_COMPLETE,
    tasks::TASK_FAIL,
];

fn object(properties: &Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": true
    })
}

/// The `outputSchema` of a tool, when it has one.
pub fn output_schema(tool: &str) -> Option<Value> {
    let schema = match tool {
        entry::OVERVIEW => object(
            &json!({
                "server": { "type": "string" },
                "version": { "type": "string" },
                "task_protocol": { "type": "integer" },
                "mode": { "type": "string" },
                "categories": { "type": "array", "items": { "type": "object" } },
                "how_to": { "type": "array", "items": { "type": "string" } },
                "task_procedure": { "type": "array", "items": { "type": "string" } },
                "policy_filtered_for_project": { "type": ["string", "null"] }
            }),
            &[
                "server",
                "version",
                "task_protocol",
                "mode",
                "categories",
                "how_to",
                "task_procedure",
            ],
        ),
        entry::SEARCH => object(
            &json!({
                "mode": { "type": "string" },
                "total_matches": { "type": "integer", "minimum": 0 },
                "returned": { "type": "integer", "minimum": 0 },
                "results": { "type": "array", "items": { "type": "object" } },
                "hint": { "type": "string" }
            }),
            &["mode", "total_matches", "returned", "results", "hint"],
        ),
        tasks::TASK_GET => object(
            &json!({
                "task_id": { "type": "string" },
                "attempt": { "type": "integer", "minimum": 1 },
                "status": { "type": "string" },
                "active": { "type": "boolean" },
                "project": { "type": "object" },
                "reply_policy": { "type": "object" }
            }),
            &["task_id", "attempt", "status"],
        ),
        tasks::TASK_ACK => object(
            &json!({ "task": { "type": "object" }, "proceed": { "type": "boolean" } }),
            &["task", "proceed"],
        ),
        tasks::TASK_PROGRESS => object(
            &json!({ "lease_expires_at": { "type": "string" }, "coalesced": { "type": "boolean" } }),
            &["lease_expires_at", "coalesced"],
        ),
        tasks::TASK_COMPLETE => object(
            &json!({
                "task": { "type": "object" },
                "reply": { "type": "object" },
                "already_completed": { "type": "boolean" }
            }),
            &["task"],
        ),
        tasks::TASK_FAIL => object(
            &json!({
                "task": { "type": "object" },
                "will_retry": { "type": "boolean" },
                "reply": { "type": "object" },
                "already_failed": { "type": "boolean" }
            }),
            &["task"],
        ),
        _ => return None,
    };
    Some(schema)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::schema_check;

    #[test]
    fn every_declared_tool_has_an_enforceable_schema_and_no_other_has_one() {
        for tool in OUTPUT_SCHEMA_TOOLS {
            let schema = output_schema(tool).expect("a schema");
            assert!(schema_check::unsupported(&schema).is_empty(), "{tool}");
            assert_eq!(schema["type"], "object");
        }
        for tool in crate::tools::get_all_tool_definitions() {
            assert_eq!(
                output_schema(&tool.name).is_some(),
                OUTPUT_SCHEMA_TOOLS.contains(&tool.name.as_str()),
                "{}",
                tool.name
            );
        }
    }

    #[test]
    fn the_catalogue_tools_output_conforms_to_its_schema() {
        let overview = entry::overview(None, None);
        assert!(schema_check::validate(&output_schema(entry::OVERVIEW).expect("schema"), &overview).is_ok());
        let found = entry::search(&json!({ "query": "work items" }), None).expect("search");
        assert!(schema_check::validate(&output_schema(entry::SEARCH).expect("schema"), &found).is_ok());
    }

    #[test]
    fn the_task_views_conform_and_a_mismatch_is_refused() {
        let view = json!({"task_id": "t", "attempt": 2, "status": "processing", "active": true, "project": {}, "reply_policy": {}});
        let get = output_schema(tasks::TASK_GET).expect("schema");
        assert!(schema_check::validate(&get, &view).is_ok());
        assert!(schema_check::validate(&get, &json!({"task_id": "t", "attempt": "2", "status": "x"})).is_err());
        let ack = output_schema(tasks::TASK_ACK).expect("schema");
        assert!(schema_check::validate(&ack, &json!({"task": view, "proceed": true})).is_ok());
        assert!(schema_check::validate(&ack, &json!({"task": view})).is_err());
        let complete = output_schema(tasks::TASK_COMPLETE).expect("schema");
        assert!(schema_check::validate(&complete, &json!({"already_completed": true, "task": view})).is_ok());
        let fail = output_schema(tasks::TASK_FAIL).expect("schema");
        assert!(schema_check::validate(&fail, &json!({"task": view, "will_retry": false, "reply": {}})).is_ok());
        let progress = output_schema(tasks::TASK_PROGRESS).expect("schema");
        assert!(
            schema_check::validate(
                &progress,
                &json!({"lease_expires_at": "2026-11-21T10:00:00+00:00", "coalesced": false})
            )
            .is_ok()
        );
    }
}
