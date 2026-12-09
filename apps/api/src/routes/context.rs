use axum::{
    Extension,
    extract::{Path, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use crate::{error::ApiError, middleware::bot_auth::BotAuthContext, response::ApiResponse};

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ProjectContextProject {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub key: String,
    pub name: String,
    pub description: String,
    pub type_key: String,
    pub type_settings: Value,
    pub workflow_id: Option<Uuid>,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ProjectContextType {
    pub key: String,
    pub name: String,
    pub description: String,
    pub domain: String,
    pub enabled_capabilities: Value,
    pub field_schema: Value,
    pub artifact_schema: Value,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ProjectContextResource {
    pub id: Uuid,
    pub project_id: Uuid,
    pub kind: String,
    pub name: String,
    pub locator: Value,
    pub permission_policy: Value,
    pub sync_status: String,
    pub created_at: platform::timestamp::Timestamp,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ProjectContextGovernance {
    pub project_id: Uuid,
    pub review_required: bool,
    pub auto_review_days: i32,
    pub review_reminder_days: i32,
    pub audit_report_cron: String,
    pub trust_update_mode: String,
    pub config: Value,
    pub updated_at: platform::timestamp::Timestamp,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ProjectContextWorkflow {
    pub id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub name: String,
    pub description: String,
    pub is_system_default: bool,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ProjectContextWorkflowState {
    pub id: Uuid,
    pub workflow_id: Uuid,
    pub key: String,
    pub display_name: String,
    pub category: String,
    pub position: i32,
    pub color: Option<String>,
    pub is_initial: bool,
    pub is_terminal: bool,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct ProjectContextDecision {
    pub id: String,
    pub proposal_id: String,
    pub result: String,
    pub approval_rate: Option<f64>,
    pub total_votes: i32,
    pub decided_at: platform::timestamp::Timestamp,
}

pub async fn get_project_context(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let project = load_project(&state, project_id).await?;
    ensure_project_context_access(&state, &claims, bot.as_ref().map(|b| &b.0), &project).await?;
    let project_type = load_project_type(&state, &project.type_key).await?;
    let resources = load_resources(&state, project_id).await?;
    let governance = load_governance(&state, project_id).await?;
    let workflow = load_workflow(&state, project_id).await?;
    let agent_policy = build_agent_policy(&project, project_type.as_ref(), governance.as_ref());

    let mut context = json!({
        "project": project,
        "project_type": project_type,
        "resources": resources,
        "governance": governance,
        "workflow": workflow,
        "agent_policy": agent_policy,
    });
    // Decisions are workspace-wide (a decision has no project of its own), so a connected
    // application, whose grant may cover only some projects, gets none: no scope of the first
    // release covers decisions, and the field is left out rather than sent empty, which would
    // read as "no decisions".
    //
    // The executions (one per bot connection) are left out for the same callers: they name a directory on the
    // runner's machine, which no connected application has a use for, and an absent key (unlike
    // empty array) does not read as "this project has no connections".
    if crate::oauth::delegated::current().is_none()
        && let Some(object) = context.as_object_mut()
    {
        let decisions = load_recent_decisions(&state.db, project.workspace_id).await?;
        object.insert("recent_decisions".to_owned(), json!(decisions));
        let executions =
            crate::services::execution_settings::list_for_project(&state.db, project_id, &project.key).await?;
        object.insert("executions".to_owned(), json!(executions));
    }
    Ok(ApiResponse::success(context))
}

pub async fn get_project_governance_context(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let project = load_project(&state, project_id).await?;
    ensure_project_context_access(&state, &claims, bot.as_ref().map(|b| &b.0), &project).await?;
    let governance = load_governance(&state, project_id).await?;
    let workflow = load_workflow(&state, project_id).await?;
    let mut context = json!({
        "project_id": project_id,
        "governance": governance,
        "workflow": workflow,
    });
    // Same rule as the project context: workspace-wide decisions are not shown to a connected
    // application.
    if crate::oauth::delegated::current().is_none()
        && let Some(object) = context.as_object_mut()
    {
        let decisions = load_recent_decisions(&state.db, project.workspace_id).await?;
        object.insert("recent_decisions".to_owned(), json!(decisions));
    }
    Ok(ApiResponse::success(context))
}

pub async fn get_project_agent_policy(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(project_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let project = load_project(&state, project_id).await?;
    ensure_project_context_access(&state, &claims, bot.as_ref().map(|b| &b.0), &project).await?;
    let project_type = load_project_type(&state, &project.type_key).await?;
    let governance = load_governance(&state, project_id).await?;
    let policy = build_agent_policy(&project, project_type.as_ref(), governance.as_ref());

    Ok(ApiResponse::success(policy))
}

async fn load_project(state: &AppState, project_id: Uuid) -> Result<ProjectContextProject, ApiError> {
    ProjectContextProject::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, key, name, COALESCE(description, '') AS description,
                   COALESCE(type_key, 'code_project') AS type_key,
                   COALESCE(type_settings, '{}'::jsonb) AS type_settings,
                   workflow_id, created_at, updated_at
            FROM projects
            WHERE id = $1
        ",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("project not found".to_string()))
}

async fn load_project_type(state: &AppState, type_key: &str) -> Result<Option<ProjectContextType>, ApiError> {
    ProjectContextType::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT key, name, description, domain, enabled_capabilities,
                   field_schema, artifact_schema
            FROM project_types
            WHERE key = $1
        ",
        vec![type_key.to_string().into()],
    ))
    .one(&state.db)
    .await
    .map_err(ApiError::from)
}

async fn load_resources(state: &AppState, project_id: Uuid) -> Result<Vec<ProjectContextResource>, ApiError> {
    ProjectContextResource::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, project_id, kind, name, locator, permission_policy,
                   sync_status, created_at, updated_at
            FROM project_resources
            WHERE project_id = $1
            ORDER BY created_at DESC
        ",
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await
    .map_err(ApiError::from)
}

async fn load_governance(state: &AppState, project_id: Uuid) -> Result<Option<ProjectContextGovernance>, ApiError> {
    ProjectContextGovernance::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT project_id, review_required, auto_review_days, review_reminder_days,
                   audit_report_cron, trust_update_mode, config, updated_at
            FROM governance_configs
            WHERE project_id = $1
        ",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await
    .map_err(ApiError::from)
}

async fn load_workflow(state: &AppState, project_id: Uuid) -> Result<Value, ApiError> {
    let workflow = ProjectContextWorkflow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT w.id, w.workspace_id, w.name, COALESCE(w.description, '') AS description,
                   w.is_system_default
            FROM projects p
            INNER JOIN workflows w
                ON w.id = COALESCE(p.workflow_id, (SELECT id FROM workflows WHERE is_system_default = true ORDER BY created_at LIMIT 1))
            WHERE p.id = $1
            LIMIT 1
        ",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?;

    let Some(workflow) = workflow else {
        return Ok(json!(null));
    };

    let states = ProjectContextWorkflowState::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workflow_id, key, display_name, category, position,
                   color, is_initial, is_terminal
            FROM workflow_states
            WHERE workflow_id = $1
            ORDER BY position ASC
        ",
        vec![workflow.id.into()],
    ))
    .all(&state.db)
    .await?;

    Ok(json!({
        "workflow": workflow,
        "states": states,
    }))
}

/// Recent governance decisions **of one workspace**.
///
/// `decisions` has no tenant column of its own, so the tenant can only be reached through
/// `proposal_id -> proposals.workspace_id` (the column migration 0050 added). The join is an
/// `INNER JOIN` and the predicate is an equality, so a decision whose proposal is unattributed
/// (`workspace_id IS NULL`) is excluded as well: an unattributed proposal belongs to no tenant,
/// so no tenant may read its decision.
pub(crate) async fn load_recent_decisions(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
) -> Result<Vec<ProjectContextDecision>, ApiError> {
    ProjectContextDecision::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT d.id, d.proposal_id, d.result::text AS result, d.approval_rate,
                   d.total_votes, d.decided_at
            FROM decisions d
            INNER JOIN proposals p ON p.id = d.proposal_id
            WHERE p.workspace_id = $1
            ORDER BY d.decided_at DESC
            LIMIT 10
        ",
        vec![workspace_id.into()],
    ))
    .all(db)
    .await
    .map_err(ApiError::from)
}

async fn ensure_project_context_access(
    state: &AppState,
    claims: &JwtClaims,
    bot: Option<&BotAuthContext>,
    project: &ProjectContextProject,
) -> Result<(), ApiError> {
    if let Some(bot) = bot {
        if bot.workspace_id != project.workspace_id {
            return Err(ApiError::Forbidden("bot not authorized for this project".to_string()));
        }
        return Ok(());
    }

    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;
    let has_access = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
            vec![project.workspace_id.into(), user_id.into()],
        ))
        .await?
        .is_some();
    if !has_access {
        return Err(ApiError::Forbidden("project access denied".to_string()));
    }
    Ok(())
}

fn build_agent_policy(
    project: &ProjectContextProject,
    project_type: Option<&ProjectContextType>,
    governance: Option<&ProjectContextGovernance>,
) -> Value {
    let capabilities = project_type.map_or_else(|| json!([]), |item| item.enabled_capabilities.clone());
    let high_risk_requires_review = governance.is_none_or(|item| item.review_required);

    json!({
        "project_id": project.id,
        "project_type": project.type_key,
        "capabilities": capabilities,
        "action_classes": {
            "read_only": { "mode": "direct" },
            "comment_result": { "mode": "direct" },
            "low_risk_mutation": { "mode": "direct_with_audit" },
            "high_risk_mutation": {
                "mode": if high_risk_requires_review { "proposal_or_check_result" } else { "direct_with_audit" }
            },
            "external_side_effect": { "mode": "explicit_api_policy_required" },
            "financial_legal_compliance": { "mode": "proposal_vote_required" }
        },
        "mcp": {
            "workspace_scope_required": true,
            "project_context_required": true,
            "tool_registry": build_mcp_tool_registry(&capabilities)
        }
    })
}

/// The work-item tools in the project registry are enabled together.
pub(crate) fn enables_work_item_tools(capabilities: &Value) -> bool {
    capabilities.as_array().is_some_and(|values| {
        values
            .iter()
            .any(|value| matches!(value.as_str(), Some("issues" | "board")))
    })
}

fn build_mcp_tool_registry(capabilities: &Value) -> Value {
    let capability_set = capability_set(capabilities);
    let mut groups: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();

    groups.insert(
        "core",
        tool_set(&[
            "projects.list",
            "projects.get",
            "project_types.list",
            "project_types.get",
            "context.get_project",
            "context.get_governance",
            "context.get_agent_policy",
            "release.readiness.get",
            "members.list",
            "search.all",
        ]),
    );

    if enables_work_item_tools(capabilities) {
        groups.insert(
            "work_items",
            tool_set(&[
                "work_items.list",
                "work_items.get",
                "work_items.get_by_identifier",
                "work_items.create",
                "work_items.update",
                "milestones.set_items",
                "work_items.delete",
                "work_items.search",
                "work_items.add_sprint",
                "work_items.remove_sprint",
                "work_items.add_label",
                "work_items.add_labels",
                "work_items.remove_label",
                "work_items.list_labels",
                "comments.list",
                "comments.create",
                "comments.delete",
                "labels.list",
                "labels.list_by_project",
                "labels.create",
                "labels.update",
                "labels.delete",
                "files.upload",
            ]),
        );
    }

    if capability_set.contains("sprints") || capability_set.contains("milestones") {
        groups.insert(
            "planning",
            tool_set(&[
                "sprints.list",
                "sprints.create",
                "sprints.update",
                "sprints.delete",
                "sprints.stats",
            ]),
        );
    }

    if capability_set.contains("governance")
        || capability_set.contains("approval")
        || capability_set.contains("corrective_action")
        || capability_set.contains("inspection")
    {
        groups.insert(
            "governance",
            tool_set(&[
                "proposals.list",
                "proposals.get",
                "proposals.create",
                "proposals.create_from_result",
                "check_results.create",
                "release.readiness.get",
                "context.get_governance",
                "context.get_agent_policy",
            ]),
        );
    }

    if capability_set.contains("code_context") {
        groups.insert(
            "code",
            tool_set(&["code.task_context.get", "code.change_proposal.create"]),
        );
    }

    if capability_set.contains("documents") || capability_set.contains("approval") {
        groups.insert(
            "documents",
            tool_set(&["documents.extract_summary", "documents.review_risk", "approval.request"]),
        );
    }

    if capability_set.contains("inspection") || capability_set.contains("corrective_action") {
        groups.insert(
            "operations",
            tool_set(&["inspection.report", "corrective_action.propose"]),
        );
    }

    if capability_set.contains("mcp") {
        groups.insert(
            "mcp_execution",
            tool_set(&[
                "context.get_project",
                "context.get_governance",
                "context.get_agent_policy",
                "check_results.create",
                "release.readiness.get",
            ]),
        );
    }

    if capability_set.contains("forms") {
        groups.insert(
            "forms",
            tool_set(&[
                "forms.list",
                "forms.get",
                "forms.create",
                "forms.update_schema",
                "forms.duplicate",
                "forms.schema_summary",
                "forms.field_usage",
                "forms.field_dependencies",
                "form_schema_versions.list",
                "form_schema_versions.get",
                "form_permissions.get",
                "form_permissions.update",
                "form_views.list",
                "form_attachments.list",
                "form_attachments.create",
                "form_attachments.archive",
                "form_attachments.restore",
                "form_records.list",
                "form_records.export",
                "form_records.import_preview",
                "form_records.import_commit",
                "form_records.get",
                "form_records.create",
                "form_records.update",
                "form_records.transition",
                "form_records.link",
                "form_records.relation_targets",
                "form_records.children",
                "form_records.child_create",
                "form_records.child_update",
                "form_records.child_archive",
                "form_records.child_restore",
                "form_records.aggregate",
                "events.tail",
                "forms.validate_schema",
                "forms.validate_rules",
                "forms.create_schema_draft",
                "layouts.validate",
                "layouts.create_draft",
            ]),
        );
    }

    if capability_set.contains("plugins") {
        groups.insert(
            "plugins",
            tool_set(&[
                "plugins.list",
                "plugins.get",
                "plugins.install",
                "plugins.invoke",
                "plugin_invocations.list",
                "packages.upload",
            ]),
        );
    }

    if capability_set.contains("code_context")
        || capability_set.contains("documents")
        || capability_set.contains("attachments")
        || capability_set.contains("inspection")
        || capability_set.contains("corrective_action")
    {
        groups.insert("resources", tool_set(&["files.upload"]));
    }

    // The task protocol is never a policy choice: a policy that hid it would leave a task the
    // bot cannot acknowledge, complete or fail.
    groups.insert(
        "tasks",
        tool_set(&[
            "sylvode_task_get",
            "sylvode_task_ack",
            "sylvode_task_progress",
            "sylvode_task_complete",
            "sylvode_task_fail",
        ]),
    );

    let enabled_tools = groups
        .values()
        .flat_map(|tools| tools.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();

    let groups_json = groups
        .into_iter()
        .map(|(group, tools)| (group, tools.into_iter().map(str::to_string).collect::<Vec<_>>()))
        .collect::<BTreeMap<_, _>>();
    json!({
        "source": "project_type_capabilities",
        "groups": groups_json,
        "enabled_tools": enabled_tools,
    })
}

fn capability_set(capabilities: &Value) -> BTreeSet<&str> {
    capabilities
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn tool_set(tools: &[&'static str]) -> BTreeSet<&'static str> {
    tools.iter().copied().collect()
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::tenant_fixture::{count, seed_decision, seed_proposal, seed_tenant};
    use super::{build_mcp_tool_registry, load_recent_decisions};
    use crate::scratch_or_skip;
    use serde_json::json;

    fn enabled_tools(registry: &serde_json::Value) -> Vec<String> {
        registry["enabled_tools"]
            .as_array()
            .expect("enabled_tools should be an array")
            .iter()
            .map(|value| value.as_str().expect("tool name should be a string").to_string())
            .collect()
    }

    #[test]
    fn mcp_tool_registry_enables_tools_from_project_capabilities() {
        let registry = build_mcp_tool_registry(&json!([
            "issues",
            "sprints",
            "mcp",
            "governance",
            "code_context",
            "forms",
            "plugins"
        ]));
        let tools = enabled_tools(&registry);

        assert!(tools.contains(&"context.get_project".to_string()));
        assert!(tools.contains(&"release.readiness.get".to_string()));
        assert!(tools.contains(&"work_items.create".to_string()));
        assert!(tools.contains(&"sprints.create".to_string()));
        assert!(tools.contains(&"proposals.create".to_string()));
        assert!(tools.contains(&"proposals.create_from_result".to_string()));
        assert!(tools.contains(&"check_results.create".to_string()));
        assert!(tools.contains(&"files.upload".to_string()));
        for parked in [
            "project_resources.list",
            "project_resources.create",
            "project_resources.update",
            "project_resources.delete",
            "code.resources.list",
            "code.directory.get",
        ] {
            assert!(!tools.contains(&parked.to_string()), "{parked} is parked");
        }
        assert!(tools.contains(&"forms.duplicate".to_string()));
        assert!(tools.contains(&"forms.schema_summary".to_string()));
        assert!(tools.contains(&"form_schema_versions.list".to_string()));
        assert!(tools.contains(&"form_schema_versions.get".to_string()));
        assert!(tools.contains(&"form_permissions.get".to_string()));
        assert!(tools.contains(&"form_attachments.create".to_string()));
        assert!(tools.contains(&"form_records.export".to_string()));
        assert!(tools.contains(&"form_records.import_preview".to_string()));
        assert!(tools.contains(&"form_records.import_commit".to_string()));
        assert!(tools.contains(&"form_records.relation_targets".to_string()));
        assert!(tools.contains(&"form_records.children".to_string()));
        assert!(tools.contains(&"form_records.child_create".to_string()));
        assert!(tools.contains(&"form_records.child_update".to_string()));
        assert!(tools.contains(&"form_records.child_archive".to_string()));
        assert!(tools.contains(&"form_records.child_restore".to_string()));
        assert!(tools.contains(&"form_records.transition".to_string()));
        assert!(tools.contains(&"plugins.install".to_string()));
        assert!(tools.contains(&"plugins.invoke".to_string()));
    }

    /// The `tasks` group is added for every project type, whatever its capabilities.
    #[test]
    fn the_tasks_group_is_present_for_every_capability_set() {
        // Groups are sorted sets.
        let task_tools = [
            "sylvode_task_ack",
            "sylvode_task_complete",
            "sylvode_task_fail",
            "sylvode_task_get",
            "sylvode_task_progress",
        ];
        for capabilities in [
            json!([]),
            json!(["mcp"]),
            json!(["issues"]),
            json!(["code_context"]),
            json!(["documents", "forms"]),
            json!(["inspection", "corrective_action"]),
            json!([
                "issues",
                "sprints",
                "mcp",
                "governance",
                "code_context",
                "forms",
                "plugins"
            ]),
        ] {
            let registry = build_mcp_tool_registry(&capabilities);
            assert_eq!(registry["groups"]["tasks"], json!(task_tools), "{capabilities}");
            let tools = enabled_tools(&registry);
            for tool in task_tools {
                assert!(tools.contains(&tool.to_string()), "{tool} for {capabilities}");
            }
        }
    }

    #[test]
    fn mcp_tool_registry_hides_disabled_capability_tools() {
        let registry = build_mcp_tool_registry(&json!(["issues", "mcp"]));
        let tools = enabled_tools(&registry);

        assert!(tools.contains(&"work_items.list".to_string()));
        assert!(!tools.iter().any(|tool| tool.starts_with("invocations.")));
        assert!(!tools.contains(&"sprints.create".to_string()));
        assert!(!tools.contains(&"proposals.create".to_string()));
    }

    /// The tool names the MCP server's catalogue knows, written by `sylvode-skillgen` (and checked
    /// by `--check`). Every name the agent policy can enable must be one of them, so a policy can
    /// never name a tool the server does not have.
    #[test]
    fn every_tool_the_policy_registry_names_is_in_the_catalogue_fixture() {
        let fixture: Vec<String> = serde_json::from_str(include_str!("../../tests/fixtures/mcp-tool-names.json"))
            .expect("the fixture is a JSON array of names");
        assert!(fixture.len() > 100, "the fixture looks empty");
        let every_capability = json!([
            "issues",
            "board",
            "sprints",
            "milestones",
            "governance",
            "approval",
            "corrective_action",
            "inspection",
            "code_context",
            "documents",
            "attachments",
            "forms",
            "plugins",
            "mcp"
        ]);
        for capabilities in [json!([]), every_capability] {
            let registry = build_mcp_tool_registry(&capabilities);
            for name in enabled_tools(&registry) {
                assert!(
                    fixture.contains(&name),
                    "{name} is in the policy registry but not in the catalogue"
                );
            }
        }
    }

    /// The `resources` group outlives the parked project-resource tools: for projects without
    /// issues or board it is the only source of `files.upload`, and it holds nothing else.
    #[test]
    fn the_resources_group_holds_only_files_upload() {
        let registry = build_mcp_tool_registry(&json!(["code_context", "mcp"]));
        assert_eq!(registry["groups"]["resources"], json!(["files.upload"]));
        assert!(registry["groups"].get("work_items").is_none());
        let tools = enabled_tools(&registry);
        assert!(tools.contains(&"files.upload".to_string()));
        assert!(tools.contains(&"code.task_context.get".to_string()));
    }

    /// V2. `GET /projects/{id}/context` exposes `recent_decisions`, and the query behind it used
    /// to be `SELECT ... FROM decisions ORDER BY decided_at DESC LIMIT 10` with no tenant
    /// predicate at all, so any authenticated member of any workspace read the whole instance's
    /// ten most recent governance decisions — including the `proposal_id` that turns V1 from
    /// "guess a UUID" into an enumeration.
    #[tokio::test]
    async fn recent_decisions_never_leave_the_asking_workspace() {
        let scratch = scratch_or_skip!("v2_recent_decisions");
        let a = seed_tenant(&scratch.db, "a").await;
        let b = seed_tenant(&scratch.db, "b").await;

        let mine = seed_proposal(&scratch.db, Some(a.workspace_id), a.member_id).await;
        let theirs = seed_proposal(&scratch.db, Some(b.workspace_id), b.member_id).await;
        // The shape `check_result::create_proposal_from_result` still writes: no workspace at all.
        let orphan = seed_proposal(&scratch.db, None, b.member_id).await;

        seed_decision(&scratch.db, &mine).await;
        seed_decision(&scratch.db, &theirs).await;
        seed_decision(&scratch.db, &orphan).await;

        let seen = load_recent_decisions(&scratch.db, a.workspace_id)
            .await
            .expect("recent decisions load for a workspace the caller belongs to");

        let proposal_ids: Vec<&str> = seen.iter().map(|row| row.proposal_id.as_str()).collect();
        assert_eq!(
            proposal_ids,
            vec![mine.as_str()],
            "a workspace must see its own decision and nothing else, got {proposal_ids:?}"
        );

        // All three decisions really are in the database, so the assertion above is the predicate
        // working rather than an empty table.
        assert_eq!(
            count(&scratch.db, "SELECT COUNT(*)::bigint AS count FROM decisions", vec![]).await,
            3
        );

        scratch.drop_self().await;
    }

    async fn context_body(
        db: &sea_orm::DatabaseConnection,
        user: uuid::Uuid,
        bot: Option<crate::middleware::bot_auth::BotAuthContext>,
        project: uuid::Uuid,
    ) -> serde_json::Value {
        use axum::response::IntoResponse;
        let response = super::get_project_context(
            axum::extract::State(super::tenant_fixture::state_for(db.clone())),
            axum::Extension(super::tenant_fixture::claims_for(user)),
            bot.map(axum::Extension),
            axum::extract::Path(project),
        )
        .await
        .unwrap_or_else(|err| panic!("the context loads: {err:?}"))
        .into_response();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the body reads");
        serde_json::from_slice(&bytes).expect("the body is JSON")
    }

    /// The executions (one per bot connection) name a directory on the runner's machine: people and
    /// bots get them (an empty array without a connection), a connected application gets no
    /// `executions` key at all.
    #[tokio::test]
    async fn the_context_carries_the_executions_except_for_connected_applications() {
        use super::tenant_fixture::{bot_context_for, exec, seed_bot_user, seed_connection, seed_connection_on};
        use crate::middleware::bot_auth::EventSurface;
        use crate::oauth::delegated::{DelegatedAuthContext, with_context};
        use crate::oauth::scopes::{ProjectScope, ScopeSet, TokenResource};

        let scratch = scratch_or_skip!("context_execution");
        let db = &scratch.db;
        let tenant = seed_tenant(db, "cx").await;
        let bot = seed_bot_user(db, &tenant).await;
        let second = seed_bot_user(db, &tenant).await;

        let without = context_body(db, tenant.member_id, None, tenant.project_id).await;
        assert_eq!(
            without["data"]["executions"],
            serde_json::json!([]),
            "a project without connections reports an empty list: {without}"
        );

        seed_connection(db, &tenant, tenant.project_id, bot, true, "/work/a").await;
        seed_connection_on(db, &tenant, tenant.project_id, second, false, "/work/b", "headless").await;
        for (id, name) in [(bot, "Alpha"), (second, "Bravo")] {
            exec(
                db,
                "UPDATE workspace_bots SET name = $2 WHERE id = $1",
                vec![id.into(), name.to_string().into()],
            )
            .await;
        }
        let expected = serde_json::json!([
            {"bot_id": bot, "bot_name": "Alpha", "enabled": true, "channel": "tmux", "cli": "claude",
             "working_directory": "/work/a", "session_name": "Pcx-claude"},
            {"bot_id": second, "bot_name": "Bravo", "enabled": false, "channel": "headless", "cli": "claude",
             "working_directory": "/work/b", "session_name": null},
        ]);
        let person = context_body(db, tenant.member_id, None, tenant.project_id).await;
        assert_eq!(person["data"]["executions"], expected);
        let bot_view = context_body(
            db,
            bot,
            Some(bot_context_for(bot, tenant.workspace_id, &["read"])),
            tenant.project_id,
        )
        .await;
        assert_eq!(bot_view["data"]["executions"], expected);

        let delegated = DelegatedAuthContext {
            grant_id: uuid::Uuid::new_v4(),
            token_id: uuid::Uuid::new_v4(),
            client_id: std::sync::Arc::from("ramflux"),
            user_id: tenant.member_id,
            workspace_id: tenant.workspace_id,
            scopes: ScopeSet::all(),
            projects: ProjectScope::All,
            resource: TokenResource::Api,
            surface: EventSurface::Rest,
            tool_name: None,
            request_id: uuid::Uuid::new_v4(),
        };
        let connected = with_context(delegated, context_body(db, tenant.member_id, None, tenant.project_id)).await;
        assert!(
            connected["data"].get("executions").is_none(),
            "a connected application gets no executions key: {connected}"
        );
        assert!(
            !connected.to_string().contains("/work/a"),
            "the working directory does not leak: {connected}"
        );
        scratch.drop_self().await;
    }
}

/// Shared scratch-database fixture for the cross-tenant scoping regression tests.
///
/// Every test in this group needs the same thing: a throwaway database with the real migrations
/// applied, and two fully separate tenants in it, so a helper can be called with tenant A's
/// identity and tenant B's resource id. It lives here rather than in a file of its own so the six
/// sibling route modules can share one copy instead of each growing its own.
#[cfg(test)]
pub mod tenant_fixture {
    use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DbBackend, FromQueryResult, Statement};
    use uuid::Uuid;

    pub const TEST_DATABASE_URL_ENV: &str = "SYLVODE_TEST_DATABASE_URL";

    pub struct Scratch {
        pub db: DatabaseConnection,
        name: String,
        admin_url: String,
    }

    impl Scratch {
        pub async fn drop_self(self) {
            let Self { db, name, admin_url } = self;
            drop(db);
            let Ok(admin) = Database::connect(&admin_url).await else {
                return;
            };
            let _ = admin
                .execute_unprepared(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))
                .await;
        }
    }

    /// A scratch database with every migration applied, or `None` when the test database is not
    /// configured. Callers must report the skip themselves so a skipped run is visible.
    pub async fn scratch(label: &str) -> Option<Scratch> {
        scratch_before(label, None).await
    }

    /// Stop before the named migration to exercise an upgrade with historical data.
    pub async fn scratch_before(label: &str, stop_before: Option<&str>) -> Option<Scratch> {
        let admin_url = std::env::var(TEST_DATABASE_URL_ENV).ok()?;
        let admin = Database::connect(&admin_url)
            .await
            .unwrap_or_else(|err| panic!("{TEST_DATABASE_URL_ENV} is set but unusable: {err}"));

        let name = format!("sylvode_tenant_{label}");
        let quoted = format!("\"{name}\"");
        admin
            .execute_unprepared(&format!("DROP DATABASE IF EXISTS {quoted} WITH (FORCE)"))
            .await
            .unwrap_or_else(|err| panic!("could not reset scratch database {name}: {err}"));
        admin
            .execute_unprepared(&format!("CREATE DATABASE {quoted}"))
            .await
            .unwrap_or_else(|err| panic!("could not create scratch database {name}: {err}"));

        let (prefix, _) = admin_url.rsplit_once('/')?;
        let url = format!("{prefix}/{name}");
        let db = Database::connect(&url)
            .await
            .unwrap_or_else(|err| panic!("could not connect to scratch database {name}: {err}"));

        migrate(&db, stop_before).await;

        Some(Scratch { db, name, admin_url })
    }

    async fn migrate(db: &DatabaseConnection, stop_before: Option<&str>) {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations");
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .expect("migrations directory is readable")
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
            .collect();
        files.sort();
        assert!(!files.is_empty(), "no migration file was found in {dir}");
        let stop_before = stop_before.map(|name| std::path::Path::new(dir).join(name));
        for path in files {
            if stop_before.as_ref().is_some_and(|limit| &path >= limit) {
                break;
            }
            let sql = std::fs::read_to_string(&path).expect("a migration file is readable");
            db.execute_unprepared(&sql)
                .await
                .unwrap_or_else(|err| panic!("applying {} failed: {err}", path.display()));
        }
    }

    /// Announces a skip on stdout so a "passed" line with no work behind it is still visible.
    #[macro_export]
    macro_rules! scratch_or_skip {
        ($label:expr) => {
            $crate::scratch_or_skip!($label, None)
        };
        ($label:expr, $stop_before:expr) => {
            match $crate::routes::context::tenant_fixture::scratch_before($label, $stop_before).await {
                Some(scratch) => scratch,
                None => {
                    eprintln!(
                        "SKIPPED (no database): set {} to run this test",
                        $crate::routes::context::tenant_fixture::TEST_DATABASE_URL_ENV
                    );
                    return;
                }
            }
        };
    }

    pub async fn exec(db: &impl ConnectionTrait, sql: &str, values: Vec<sea_orm::Value>) {
        db.execute(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
            .await
            .unwrap_or_else(|err| panic!("setup statement failed: {err}"));
    }

    /// One tenant: a workspace, a plain member of it, and a project inside it.
    #[allow(clippy::struct_field_names, reason = "every field really is an id")]
    pub struct Tenant {
        pub workspace_id: Uuid,
        pub member_id: Uuid,
        pub project_id: Uuid,
    }

    pub async fn seed_tenant(db: &impl ConnectionTrait, tag: &str) -> Tenant {
        let workspace_id = Uuid::new_v4();
        let member_id = Uuid::new_v4();
        let project_id = Uuid::new_v4();

        exec(
            db,
            "INSERT INTO users (id, email, password_hash, name, role, is_active) \
             VALUES ($1, $2, '!', 'tenant test', 'user', true)",
            vec![member_id.into(), format!("{member_id}@tenant.test").into()],
        )
        .await;
        exec(
            db,
            "INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, $3, $4)",
            vec![
                workspace_id.into(),
                format!("ws-{workspace_id}").into(),
                format!("tenant {tag}").into(),
                member_id.into(),
            ],
        )
        .await;
        exec(
            db,
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
            vec![workspace_id.into(), member_id.into()],
        )
        .await;
        exec(
            db,
            "INSERT INTO projects (id, workspace_id, key, name, created_by) VALUES ($1, $2, $3, $4, $5)",
            vec![
                project_id.into(),
                workspace_id.into(),
                format!("P{tag}").into(),
                format!("project {tag}").into(),
                member_id.into(),
            ],
        )
        .await;

        Tenant {
            workspace_id,
            member_id,
            project_id,
        }
    }

    pub async fn seed_work_item(db: &impl ConnectionTrait, tenant: &Tenant, title: &str) -> Uuid {
        let issue_id = Uuid::new_v4();
        exec(
            db,
            "INSERT INTO work_items (id, project_id, title, state, created_by) VALUES ($1, $2, $3, 'todo', $4)",
            vec![
                issue_id.into(),
                tenant.project_id.into(),
                title.to_string().into(),
                tenant.member_id.into(),
            ],
        )
        .await;
        issue_id
    }

    pub async fn seed_label(db: &impl ConnectionTrait, tenant: &Tenant, name: &str) -> Uuid {
        let label_id = Uuid::new_v4();
        exec(
            db,
            "INSERT INTO labels (id, workspace_id, name) VALUES ($1, $2, $3)",
            vec![label_id.into(), tenant.workspace_id.into(), name.to_string().into()],
        )
        .await;
        label_id
    }

    /// A proposal owned by `workspace_id`, or an unattributed one when that is `None` — the shape
    /// `check_result::create_proposal_from_result` still writes.
    pub async fn seed_proposal(db: &impl ConnectionTrait, workspace_id: Option<Uuid>, author: Uuid) -> String {
        let proposal_id = format!("PROP-{}", Uuid::new_v4());
        exec(
            db,
            "INSERT INTO proposals (id, title, proposal_type, status, author_id, author_type, content, workspace_id) \
             VALUES ($1, 'secret proposal', 'feature', 'draft', $2, 'human', 'secret body', $3)",
            vec![
                proposal_id.clone().into(),
                author.to_string().into(),
                workspace_id.into(),
            ],
        )
        .await;
        proposal_id
    }

    pub async fn seed_decision(db: &impl ConnectionTrait, proposal_id: &str) -> String {
        let decision_id = format!("DEC-{}", Uuid::new_v4());
        exec(
            db,
            "INSERT INTO decisions (id, proposal_id, result, approval_rate, total_votes) \
             VALUES ($1, $2, 'approved', 1.0, 3)",
            vec![decision_id.clone().into(), proposal_id.to_string().into()],
        )
        .await;
        decision_id
    }

    /// A bot user that is a member of `tenant`'s workspace, the identity shape `bot::create`
    /// produces (`entity_type = 'bot'`) without the token row.
    pub async fn seed_bot_user(db: &impl ConnectionTrait, tenant: &Tenant) -> Uuid {
        let bot_id = Uuid::new_v4();
        exec(
            db,
            "INSERT INTO users (id, email, password_hash, name, role, is_active, entity_type) \
             VALUES ($1, $2, '!', 'tenant bot', 'user', true, 'bot')",
            vec![bot_id.into(), format!("{bot_id}@bot.test").into()],
        )
        .await;
        exec(
            db,
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
            vec![tenant.workspace_id.into(), bot_id.into()],
        )
        .await;
        // The bot's access row, as every created bot has one: an unlimited (workspace-wide) bot.
        exec(
            db,
            "INSERT INTO workspace_bots (id, workspace_id, name, token_hash, token_prefix) \
             VALUES ($1, $2, 'tenant bot', replace($1::text, '-', '') || replace($1::text, '-', ''), 'svb_test') \
             ON CONFLICT (id) DO NOTHING",
            vec![bot_id.into(), tenant.workspace_id.into()],
        )
        .await;
        bot_id
    }

    /// The shared rows of a connected bot (token row, managed webhook, `bot_runners`) for a bot
    /// user of `tenant`, written once per bot.
    pub async fn seed_bot_runner(db: &impl ConnectionTrait, tenant: &Tenant, bot_id: Uuid) {
        exec(
            db,
            "INSERT INTO workspace_bots (id, workspace_id, name, token_hash, token_prefix) \
             VALUES ($1, $2, 'tenant bot', replace($1::text, '-', '') || replace($1::text, '-', ''), 'svb_test') \
             ON CONFLICT (id) DO NOTHING",
            vec![bot_id.into(), tenant.workspace_id.into()],
        )
        .await;
        let hook = Uuid::new_v4();
        exec(
            db,
            "INSERT INTO webhooks (id, workspace_id, name, url, secret, events, created_by) \
             SELECT $1, $2, 'runner', 'https://93.184.216.34:9090/webhook', 'secret', '{}', $3 \
             WHERE NOT EXISTS (SELECT 1 FROM bot_runners WHERE bot_id = $4)",
            vec![
                hook.into(),
                tenant.workspace_id.into(),
                tenant.member_id.into(),
                bot_id.into(),
            ],
        )
        .await;
        exec(
            db,
            "INSERT INTO bot_runners (bot_id, workspace_id, webhook_id, runner_url) \
             SELECT $1, $2, $3, 'https://93.184.216.34:9090' \
             WHERE NOT EXISTS (SELECT 1 FROM bot_runners WHERE bot_id = $1)",
            vec![bot_id.into(), tenant.workspace_id.into(), hook.into()],
        )
        .await;
    }

    /// A connection of `bot_id` to `project_id`, tmux and claude, in `working_directory`.
    pub async fn seed_connection(
        db: &impl ConnectionTrait,
        tenant: &Tenant,
        project_id: Uuid,
        bot_id: Uuid,
        enabled: bool,
        working_directory: &str,
    ) {
        seed_connection_on(db, tenant, project_id, bot_id, enabled, working_directory, "tmux").await;
    }

    /// [`seed_connection`] on `channel` (`tmux` or `headless`).
    pub async fn seed_connection_on(
        db: &impl ConnectionTrait,
        tenant: &Tenant,
        project_id: Uuid,
        bot_id: Uuid,
        enabled: bool,
        working_directory: &str,
        channel: &str,
    ) {
        seed_bot_runner(db, tenant, bot_id).await;
        exec(
            db,
            "INSERT INTO project_bot_connections (project_id, bot_id, enabled, working_directory, channel) \
             VALUES ($1, $2, $3, $4, $5)",
            vec![
                project_id.into(),
                bot_id.into(),
                enabled.into(),
                working_directory.to_string().into(),
                channel.to_string().into(),
            ],
        )
        .await;
    }

    /// A person who belongs to `tenant`'s workspace with `role` (`owner`, `admin` or `member`).
    pub async fn seed_member(db: &impl ConnectionTrait, tenant: &Tenant, role: &str) -> Uuid {
        let user_id = Uuid::new_v4();
        exec(
            db,
            "INSERT INTO users (id, email, password_hash, name, role, is_active) \
             VALUES ($1, $2, '!', 'tenant person', 'user', true)",
            vec![user_id.into(), format!("{user_id}@tenant.test").into()],
        )
        .await;
        exec(
            db,
            "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ($1, $2, $3)",
            vec![tenant.workspace_id.into(), user_id.into(), role.to_string().into()],
        )
        .await;
        user_id
    }

    /// The claims a request of `user` carries.
    pub fn claims_for(user: Uuid) -> platform::auth::JwtClaims {
        platform::auth::JwtClaims {
            sub: user.to_string(),
            email: format!("{user}@tenant.test"),
            token_type: platform::auth::TokenType::Access,
            iat: 0,
            exp: 4_102_444_800,
            sv: 0,
            sid: Some(uuid::Uuid::new_v4().to_string()),
        }
    }

    /// The context the bot middleware attaches for `bot`, with the given permissions.
    pub fn bot_context_for(
        bot: Uuid,
        workspace_id: Uuid,
        permissions: &[&str],
    ) -> crate::middleware::bot_auth::BotAuthContext {
        crate::middleware::bot_auth::BotAuthContext {
            bot_id: bot,
            workspace_id,
            permissions: permissions.iter().map(|p| (*p).to_string()).collect(),
            surface: crate::middleware::bot_auth::EventSurface::Rest,
            tool_name: None,
            request_id: Uuid::new_v4(),
        }
    }

    /// An application state over `db` for calling handlers directly.
    pub fn state_for(db: DatabaseConnection) -> platform::app::AppState {
        use platform::config::{AppConfig, Secret};
        platform::app::AppState {
            cfg: AppConfig {
                app_name: "tenant-fixture-test".to_string(),
                bind_addr: "127.0.0.1:0".to_string(),
                database_url: Secret::new("postgres://unused/unused"),
                jwt_secret: Secret::new("tenant-fixture-test-secret"),
                jwt_access_ttl_seconds: 900,
                jwt_refresh_ttl_seconds: 3600,
                allow_insecure_cookies: false,
                collab_allowed_origins: Vec::new(),
            },
            db,
            flow_permission_cache: platform::app::FlowPermissionCacheSlot::default(),
        }
    }

    #[derive(Debug, FromQueryResult)]
    struct CountRow {
        count: i64,
    }

    pub async fn count(db: &impl ConnectionTrait, sql: &str, values: Vec<sea_orm::Value>) -> i64 {
        CountRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
            .one(db)
            .await
            .expect("count query runs")
            .map_or(0, |row| row.count)
    }
}
