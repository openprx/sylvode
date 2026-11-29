use crate::client::SylvodeClient;
use crate::protocol::{CallToolResult, ToolDefinition};
use serde::Deserialize;
use serde_json::json;

pub fn create_sprint_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "sprints.create".to_string(),
        description: "Create a sprint in a project".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "project_id": {
                    "type": "string",
                    "description": "UUID of the project",
                    "pattern": "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
                },
                "name": {
                    "type": "string",
                    "description": "Sprint name"
                },
                "start_date": {
                    "type": "string",
                    "description": "Start date (YYYY-MM-DD, optional)"
                },
                "end_date": {
                    "type": "string",
                    "description": "End date (YYYY-MM-DD, optional)"
                },
                "description": {
                    "type": "string",
                    "description": "Sprint description (optional)"
                },
                "add_work_item_id":{"type":"string","format":"uuid","description":"Work item to add to the new planned sprint"}
            },
            "required": ["project_id", "name"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct CreateSprintInput {
    project_id: String,
    name: String,
    start_date: Option<String>,
    end_date: Option<String>,
    description: Option<String>,
    add_work_item_id: Option<String>,
}

pub async fn create_sprint(client: &SylvodeClient, args: serde_json::Value) -> CallToolResult {
    let input: CreateSprintInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };

    let body = json!({
        "name": input.name,
        "start_date": input.start_date,
        "end_date": input.end_date,
        "description": input.description,
        "add_work_item_id": input.add_work_item_id
    });

    match client.create_sprint(&input.project_id, body).await {
        Ok(sprint) => {
            let json = serde_json::to_string_pretty(&sprint).unwrap_or_default();
            CallToolResult::success(json)
        }
        Err(e) => CallToolResult::error(e),
    }
}

pub fn list_sprints_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "sprints.list".to_string(),
        description: "List all sprints in a project".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "project_id": {
                    "type": "string",
                    "description": "UUID of the project",
                    "pattern": "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
                }
            },
            "required": ["project_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct ListSprintsInput {
    project_id: String,
}

pub async fn list_sprints(client: &SylvodeClient, args: serde_json::Value) -> CallToolResult {
    let input: ListSprintsInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };

    match client.list_sprints(&input.project_id).await {
        Ok(sprints) => {
            let json = serde_json::to_string_pretty(&sprints).unwrap_or_default();
            CallToolResult::success(json)
        }
        Err(e) => CallToolResult::error(e),
    }
}

pub fn update_sprint_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "sprints.update".to_string(),
        description: "Edit sprint fields or transition its status as a workspace owner or admin. Choose backlog or a target sprint for unfinished work on completion.".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "sprint_id": {
                    "type": "string",
                    "description": "UUID of the sprint",
                    "pattern": "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
                },
                "name": {
                    "type": "string",
                    "description": "Sprint name (optional)"
                },
                "description": {
                    "type": "string",
                    "description": "Sprint description (optional)"
                },
                "status": {
                    "type": "string",
                    "enum": ["planned", "active", "completed", "cancelled"],
                    "description": "Sprint status (optional)"
                },
                "unfinished":{"type":"object","properties":{"mode":{"type":"string","enum":["backlog","sprint"]},"target_sprint_id":{"type":"string","format":"uuid"}},"required":["mode"],"additionalProperties":false},
                "start_date": {
                    "type": "string",
                    "description": "Start date (YYYY-MM-DD, optional)"
                },
                "end_date": {
                    "type": "string",
                    "description": "End date (YYYY-MM-DD, optional)"
                }
            },
            "required": ["sprint_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct UpdateSprintInput {
    sprint_id: String,
    name: Option<String>,
    description: Option<String>,
    status: Option<String>,
    unfinished: Option<serde_json::Value>,
    start_date: Option<String>,
    end_date: Option<String>,
}

pub async fn update_sprint(client: &SylvodeClient, args: serde_json::Value) -> CallToolResult {
    let input: UpdateSprintInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };

    let mut body = serde_json::Map::new();
    if let Some(name) = input.name {
        body.insert("name".to_string(), json!(name));
    }
    if let Some(description) = input.description {
        body.insert("description".to_string(), json!(description));
    }
    if let Some(status) = input.status {
        body.insert("status".to_string(), json!(status));
    }
    if let Some(target) = input.unfinished {
        body.insert("unfinished".to_string(), json!(target));
    }
    if let Some(start) = input.start_date {
        body.insert("start_date".to_string(), json!(start));
    }
    if let Some(end) = input.end_date {
        body.insert("end_date".to_string(), json!(end));
    }

    match client
        .update_sprint(&input.sprint_id, serde_json::Value::Object(body))
        .await
    {
        Ok(sprint) => {
            let json = serde_json::to_string_pretty(&sprint).unwrap_or_default();
            CallToolResult::success(json)
        }
        Err(e) => CallToolResult::error(e),
    }
}

pub fn delete_sprint_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "sprints.delete".to_string(),
        description: "Delete a planned sprint with no membership or carry history".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "sprint_id": {
                    "type": "string",
                    "description": "UUID of the sprint",
                    "pattern": "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
                }
            },
            "required": ["sprint_id"]
        }),
    }
}

#[derive(Debug, Deserialize)]
struct DeleteSprintInput {
    sprint_id: String,
}

pub async fn handle_delete_sprint(client: &SylvodeClient, args: serde_json::Value) -> CallToolResult {
    let input: DeleteSprintInput = match serde_json::from_value(args) {
        Ok(i) => i,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };

    match client.delete_sprint(&input.sprint_id).await {
        Ok(_) => CallToolResult::success("Sprint deleted"),
        Err(e) => CallToolResult::error(e),
    }
}

pub fn sprint_stats_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "sprints.stats".into(),
        description: "Read sprint scope, progress, health and daily burndown".into(),
        input_schema: json!({"type":"object","properties":{"sprint_id":{"type":"string","format":"uuid"}},"required":["sprint_id"]}),
    }
}

pub async fn sprint_stats(client: &SylvodeClient, args: serde_json::Value) -> CallToolResult {
    let input: DeleteSprintInput = match serde_json::from_value(args) {
        Ok(input) => input,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    tool_result(
        client
            .get(&format!(
                "/api/v1/sprints/{}/stats",
                crate::client::encode_query_component(&input.sprint_id)
            ))
            .await,
    )
}

pub fn membership_tool(add: bool) -> ToolDefinition {
    let (name, description) = if add {
        ("work_items.add_sprint", "Add a work item to a planned or active sprint")
    } else {
        (
            "work_items.remove_sprint",
            "Remove a work item from a sprint and keep its history",
        )
    };
    ToolDefinition {
        annotations: None,
        name: name.into(),
        description: description.into(),
        input_schema: json!({"type":"object","properties":{
        "work_item_id":{"type":"string","format":"uuid"},"sprint_id":{"type":"string","format":"uuid"}},"required":["work_item_id","sprint_id"]}),
    }
}

#[derive(Deserialize)]
struct MembershipInput {
    work_item_id: String,
    sprint_id: String,
}
pub async fn membership(client: &SylvodeClient, args: serde_json::Value, add: bool) -> CallToolResult {
    let input: MembershipInput = match serde_json::from_value(args) {
        Ok(input) => input,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    let path = format!(
        "/api/v1/work-items/{}/sprints",
        crate::client::encode_query_component(&input.work_item_id)
    );
    tool_result(if add {
        client.post(&path, &json!({"sprint_id":input.sprint_id})).await
    } else {
        client
            .delete(&format!(
                "{path}/{}",
                crate::client::encode_query_component(&input.sprint_id)
            ))
            .await
    })
}
fn tool_result(result: Result<serde_json::Value, String>) -> CallToolResult {
    match result {
        Ok(data) => CallToolResult::success(data.to_string()),
        Err(e) => CallToolResult::error(e),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::update_sprint;
    use crate::tools::test_support::{Api, Policy, UUID};
    use serde_json::json;

    #[tokio::test]
    async fn update_sends_description_and_rollover() {
        let api = Api::spawn(Policy::Permissive).await.expect("stand-in api");
        let client = api.client().expect("client");
        let result = update_sprint(
            &client,
            json!({ "sprint_id": UUID, "status": "completed", "unfinished": {"mode":"sprint","target_sprint_id":UUID}, "description": "d" }),
        )
        .await;
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let body = api
            .seen()
            .into_iter()
            .rev()
            .find(|seen| seen.method == "PUT")
            .expect("an update was sent")
            .body;
        assert_eq!(
            body,
            json!({ "status": "completed", "unfinished": {"mode":"sprint","target_sprint_id":UUID}, "description": "d" })
        );
    }

    #[test]
    fn quick_create_can_include_a_work_item() {
        let tool = super::create_sprint_tool();
        assert_eq!(
            tool.input_schema["properties"]["add_work_item_id"]["format"],
            json!("uuid")
        );
    }
}
