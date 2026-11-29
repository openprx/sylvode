//! Project policy checks for resource-addressed tools.
use super::{McpServer, OwnerLookup, identifier_argument, required_owner_argument};
use serde_json::Value;

impl McpServer {
    /// Reads the owning project of an id addressed call back from the API.
    pub(super) async fn resolve_owning_project(
        &self,
        tool_name: &str,
        lookup: OwnerLookup,
        args: &Value,
    ) -> Result<String, String> {
        match lookup {
            OwnerLookup::FlowObject => {
                // `resolve_policy_project_id` never reaches here: `FlowObject`'s owner is
                // optional (a Flow object may belong to no project) and is resolved by its
                // own match arm through `resolve_flow_object_owner`, not through this
                // mandatory-owner path. This arm exists only so the match stays exhaustive
                // over every `OwnerLookup` variant instead of silently falling into the `_`
                // arm below and calling the wrong endpoint if a future refactor ever did
                // route it here.
                Err(format!(
                    "Tool '{tool_name}' is refused: FlowObject ownership must be resolved through \
                     resolve_flow_object_owner, not resolve_owning_project"
                ))
            }
            OwnerLookup::FlowConversion => Err(format!(
                "Tool '{tool_name}' is refused: FlowConversion ownership must be resolved through its source lookup"
            )),
            OwnerLookup::AiTask => self.resolve_ai_task_owner(tool_name, args).await,
            OwnerLookup::FormData => self.resolve_form_data_owner(tool_name, args).await,
            OwnerLookup::WorkItemIdentifier => {
                let identifier = identifier_argument(args)?.ok_or_else(|| {
                    format!("Tool '{tool_name}' carries no identifier, so the owning project cannot be resolved")
                })?;
                let cache_key = format!("identifier:{}", identifier.to_ascii_lowercase());
                let description = format!("work item {identifier}");
                if let Some(owner) = self.cached_project_id(&cache_key).await {
                    return Ok(owner.project_id);
                }
                let response = self
                    .client
                    .get_work_item_by_identifier(&identifier)
                    .await
                    .map_err(|error| format!("Failed to resolve owning project for {description}: {error}"))?;
                self.store_owner(cache_key, &description, &response)
                    .await
                    .map(|owner| owner.project_id)
            }
            _ => {
                let id = required_owner_argument(tool_name, lookup, args)?;
                let (prefix, kind) = match lookup {
                    OwnerLookup::WorkItem => ("work_item", "work item"),
                    OwnerLookup::Plugin => ("plugin", "plugin"),
                    OwnerLookup::Sprint => ("sprint", "sprint"),
                    OwnerLookup::Comment => ("comment", "comment"),
                    _ => ("check_result", "check result"),
                };
                let cache_key = format!("{prefix}:{id}");
                let description = format!("{kind} {id}");
                if let Some(owner) = self.cached_project_id(&cache_key).await {
                    return Ok(owner.project_id);
                }
                let response = match lookup {
                    OwnerLookup::WorkItem => self.client.get_work_item(&id).await,
                    OwnerLookup::Plugin => self.client.get_plugin(&id).await,
                    OwnerLookup::Sprint => self.client.get_sprint(&id).await,
                    OwnerLookup::Comment => self.client.get_comment(&id).await,
                    _ => self.client.get_check_result(&id).await,
                }
                .map_err(|error| format!("Failed to resolve owning project for {description}: {error}"))?;
                self.store_owner(cache_key, &description, &response)
                    .await
                    .map(|owner| owner.project_id)
            }
        }
    }
}
