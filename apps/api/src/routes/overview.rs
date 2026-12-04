//! Aggregated overview endpoints for the personal home, workspace workbench, and project dashboard.

#![allow(clippy::items_after_statements, clippy::too_many_lines, clippy::similar_names)]

use std::collections::HashMap;

use axum::{
    Extension,
    extract::{Path, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{DbBackend, FromQueryResult, Statement};
use serde::Serialize;
use uuid::Uuid;

use crate::{error::ApiError, response::ApiResponse, routes::project::IssueCounts, services::issue_view::identifier};

// ---------------------------------------------------------------------------
// Shared response structs
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Clone)]
pub struct QuickProjectRef {
    pub id: Uuid,
    pub key: String,
    pub name: String,
    pub type_key: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct ActiveSprintSummary {
    pub id: Uuid,
    pub name: String,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub total_items: i64,
    pub done_items: i64,
}

#[derive(Debug, Serialize, Clone)]
pub struct MemberWorkload {
    pub user_id: Uuid,
    pub name: String,
    pub entity_type: String,
    pub in_progress: i64,
    pub todo: i64,
    pub done: i64,
    pub running_tasks: i64,
}

// ---------------------------------------------------------------------------
// 1. Personal home overview: GET /api/v1/my/overview
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Default)]
pub struct MyOverviewKpi {
    pub total_assigned: i64,
    pub open_total: i64,
    pub backlog: i64,
    pub todo: i64,
    pub in_progress: i64,
    pub done: i64,
    pub urgent_high: i64,
    pub overdue: i64,
    pub unread_notifications: i64,
    pub pending_approvals: i64,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceOverviewCard {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub role: String,
    pub created_at: String,
    pub updated_at: String,
    pub project_count: i64,
    pub member_count: i64,
    pub bot_count: i64,
    pub open_issues: i64,
    pub done_issues: i64,
    pub urgent_issues: i64,
    pub form_count: i64,
    pub record_count: i64,
    pub records_last_7d: i64,
    pub pending_drafts: i64,
    pub open_alerts: i64,
    pub last_activity_at: Option<String>,
    pub recent_projects: Vec<QuickProjectRef>,
}

#[derive(Debug, Serialize)]
pub struct MyOverviewResponse {
    pub kpi: MyOverviewKpi,
    pub workspaces: Vec<WorkspaceOverviewCard>,
}

/// `GET /api/v1/my/overview` — Personal home KPIs + per-workspace summary cards.
pub async fn get_my_overview(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    #[derive(Debug, FromQueryResult)]
    struct WorkspaceRow {
        id: Uuid,
        slug: String,
        name: String,
        role: String,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
    }

    let workspaces = WorkspaceRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT w.id, w.slug, w.name, wm.role, w.created_at, w.updated_at
            FROM workspaces w
            INNER JOIN workspace_members wm ON w.id = wm.workspace_id AND wm.user_id = $1
            ORDER BY w.updated_at DESC, w.created_at DESC
        ",
        vec![user_id.into()],
    ))
    .all(&state.db)
    .await?;

    let ws_ids: Vec<Uuid> = workspaces.iter().map(|w| w.id).collect();
    let admin_ws_ids: Vec<Uuid> = workspaces
        .iter()
        .filter(|w| matches!(w.role.as_str(), "owner" | "admin"))
        .map(|w| w.id)
        .collect();

    // Personal assigned issue KPIs across accessible workspaces
    #[derive(Debug, FromQueryResult)]
    struct MyKpiRow {
        total_assigned: i64,
        open_total: i64,
        backlog: i64,
        todo: i64,
        in_progress: i64,
        done: i64,
        urgent_high: i64,
        overdue: i64,
    }

    let kpi_row = if ws_ids.is_empty() {
        None
    } else {
        MyKpiRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                SELECT
                    COUNT(*)::bigint AS total_assigned,
                    COUNT(*) FILTER (WHERE wi.state <> 'done')::bigint AS open_total,
                    COUNT(*) FILTER (WHERE wi.state = 'backlog')::bigint AS backlog,
                    COUNT(*) FILTER (WHERE wi.state = 'todo')::bigint AS todo,
                    COUNT(*) FILTER (WHERE wi.state = 'in_progress')::bigint AS in_progress,
                    COUNT(*) FILTER (WHERE wi.state = 'done')::bigint AS done,
                    COUNT(*) FILTER (WHERE wi.state <> 'done' AND wi.priority IN ('urgent', 'high'))::bigint AS urgent_high,
                    COUNT(*) FILTER (WHERE wi.state <> 'done' AND wi.due_at IS NOT NULL AND wi.due_at < NOW())::bigint AS overdue
                FROM work_items wi
                INNER JOIN projects p ON wi.project_id = p.id
                WHERE wi.assignee_id = $1
                  AND p.workspace_id = ANY($2)
            ",
            vec![user_id.into(), ws_ids.clone().into()],
        ))
        .one(&state.db)
        .await?
    };

    #[derive(Debug, FromQueryResult)]
    struct CountRow {
        count: i64,
    }

    let unread_notifications = CountRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::bigint AS count FROM notifications WHERE user_id = $1 AND is_read = false",
        vec![user_id.into()],
    ))
    .one(&state.db)
    .await?
    .map_or(0, |r| r.count);

    let pending_approvals = if admin_ws_ids.is_empty() {
        0
    } else {
        CountRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT COUNT(*)::bigint AS count FROM artefact_drafts WHERE workspace_id = ANY($1) AND status = 'pending'",
            vec![admin_ws_ids.into()],
        ))
        .one(&state.db)
        .await?
        .map_or(0, |r| r.count)
    };

    let kpi = kpi_row.map_or_else(
        || MyOverviewKpi {
            unread_notifications,
            pending_approvals,
            ..MyOverviewKpi::default()
        },
        |row| MyOverviewKpi {
            total_assigned: row.total_assigned,
            open_total: row.open_total,
            backlog: row.backlog,
            todo: row.todo,
            in_progress: row.in_progress,
            done: row.done,
            urgent_high: row.urgent_high,
            overdue: row.overdue,
            unread_notifications,
            pending_approvals,
        },
    );

    if ws_ids.is_empty() {
        return Ok(ApiResponse::success(MyOverviewResponse {
            kpi,
            workspaces: Vec::new(),
        }));
    }

    // Per-workspace aggregated stats
    #[derive(Debug, FromQueryResult)]
    struct WsStatsRow {
        workspace_id: Uuid,
        project_count: i64,
        member_count: i64,
        bot_count: i64,
        open_issues: i64,
        done_issues: i64,
        urgent_issues: i64,
        form_count: i64,
        record_count: i64,
        records_last_7d: i64,
        pending_drafts: i64,
        open_alerts: i64,
        last_activity_at: Option<platform::timestamp::Timestamp>,
    }

    let stats_rows = WsStatsRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                w.id AS workspace_id,
                (SELECT COUNT(*)::bigint FROM projects p WHERE p.workspace_id = w.id) AS project_count,
                (SELECT COUNT(*)::bigint FROM workspace_members wm
                 INNER JOIN users u ON u.id = wm.user_id
                 WHERE wm.workspace_id = w.id AND COALESCE(u.entity_type, 'human') = 'human') AS member_count,
                (SELECT COUNT(*)::bigint FROM workspace_bots wb WHERE wb.workspace_id = w.id AND wb.is_active = true) AS bot_count,
                (SELECT COUNT(*)::bigint FROM work_items wi INNER JOIN projects p ON p.id = wi.project_id
                 WHERE p.workspace_id = w.id AND wi.state <> 'done') AS open_issues,
                (SELECT COUNT(*)::bigint FROM work_items wi INNER JOIN projects p ON p.id = wi.project_id
                 WHERE p.workspace_id = w.id AND wi.state = 'done') AS done_issues,
                (SELECT COUNT(*)::bigint FROM work_items wi INNER JOIN projects p ON p.id = wi.project_id
                 WHERE p.workspace_id = w.id AND wi.state <> 'done' AND wi.priority IN ('urgent', 'high')) AS urgent_issues,
                (SELECT COUNT(*)::bigint FROM project_forms pf WHERE pf.workspace_id = w.id) AS form_count,
                (SELECT COUNT(*)::bigint FROM form_records fr WHERE fr.workspace_id = w.id) AS record_count,
                (SELECT COUNT(*)::bigint FROM form_records fr WHERE fr.workspace_id = w.id AND fr.created_at >= NOW() - INTERVAL '7 days') AS records_last_7d,
                (SELECT COUNT(*)::bigint FROM artefact_drafts ad WHERE ad.workspace_id = w.id AND ad.status = 'pending') AS pending_drafts,
                (SELECT COUNT(*)::bigint FROM inbound_alerts ia INNER JOIN projects p ON p.id = ia.project_id
                 WHERE p.workspace_id = w.id AND ia.open = true) AS open_alerts,
                (SELECT MAX(ts) FROM (
                    SELECT MAX(wi.updated_at) AS ts FROM work_items wi INNER JOIN projects p ON p.id = wi.project_id WHERE p.workspace_id = w.id
                    UNION ALL
                    SELECT MAX(fr.updated_at) AS ts FROM form_records fr WHERE fr.workspace_id = w.id
                    UNION ALL
                    SELECT MAX(p.updated_at) AS ts FROM projects p WHERE p.workspace_id = w.id
                ) t) AS last_activity_at
            FROM workspaces w
            WHERE w.id = ANY($1)
        ",
        vec![ws_ids.clone().into()],
    ))
    .all(&state.db)
    .await?;

    let stats_map: HashMap<Uuid, WsStatsRow> = stats_rows.into_iter().map(|row| (row.workspace_id, row)).collect();

    // Top 3 recent projects per workspace
    #[derive(Debug, FromQueryResult)]
    struct RecentProjectRow {
        workspace_id: Uuid,
        id: Uuid,
        key: String,
        name: String,
        type_key: Option<String>,
    }

    let recent_rows = RecentProjectRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT workspace_id, id, key, name, type_key
            FROM (
                SELECT
                    p.workspace_id,
                    p.id,
                    p.key,
                    p.name,
                    p.type_key,
                    ROW_NUMBER() OVER (PARTITION BY p.workspace_id ORDER BY p.updated_at DESC, p.created_at DESC) AS rn
                FROM projects p
                WHERE p.workspace_id = ANY($1)
            ) ranked
            WHERE rn <= 3
            ORDER BY workspace_id, rn
        ",
        vec![ws_ids.into()],
    ))
    .all(&state.db)
    .await?;

    let mut recent_by_ws: HashMap<Uuid, Vec<QuickProjectRef>> = HashMap::new();
    for row in recent_rows {
        recent_by_ws.entry(row.workspace_id).or_default().push(QuickProjectRef {
            id: row.id,
            key: row.key,
            name: row.name,
            type_key: row.type_key.unwrap_or_else(|| "code_project".to_string()),
        });
    }

    let cards: Vec<WorkspaceOverviewCard> = workspaces
        .into_iter()
        .map(|ws| {
            let st = stats_map.get(&ws.id);
            let is_admin = matches!(ws.role.as_str(), "owner" | "admin");
            WorkspaceOverviewCard {
                id: ws.id,
                slug: ws.slug,
                name: ws.name,
                role: ws.role,
                created_at: ws.created_at.to_rfc3339(),
                updated_at: ws.updated_at.to_rfc3339(),
                project_count: st.map_or(0, |s| s.project_count),
                member_count: st.map_or(0, |s| s.member_count),
                bot_count: st.map_or(0, |s| s.bot_count),
                open_issues: st.map_or(0, |s| s.open_issues),
                done_issues: st.map_or(0, |s| s.done_issues),
                urgent_issues: st.map_or(0, |s| s.urgent_issues),
                form_count: st.map_or(0, |s| s.form_count),
                record_count: st.map_or(0, |s| s.record_count),
                records_last_7d: st.map_or(0, |s| s.records_last_7d),
                pending_drafts: if is_admin {
                    st.map_or(0, |s| s.pending_drafts)
                } else {
                    0
                },
                open_alerts: st.map_or(0, |s| s.open_alerts),
                last_activity_at: st
                    .and_then(|s| s.last_activity_at)
                    .map(platform::timestamp::Timestamp::to_rfc3339),
                recent_projects: recent_by_ws.remove(&ws.id).unwrap_or_default(),
            }
        })
        .collect();

    Ok(ApiResponse::success(MyOverviewResponse { kpi, workspaces: cards }))
}

// ---------------------------------------------------------------------------
// 2. Workspace workbench overview: GET /api/v1/workspaces/{id}/overview
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct WorkspaceOverviewSummary {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, Default)]
pub struct WorkspaceOverviewKpi {
    pub project_total: i64,
    pub code_projects: i64,
    pub form_projects: i64,
    pub issues_total: i64,
    pub open_issues: i64,
    pub done_issues: i64,
    pub backlog: i64,
    pub todo: i64,
    pub in_progress: i64,
    pub urgent_high: i64,
    pub overdue: i64,
    pub active_sprints: i64,
    pub active_milestones: i64,
    pub forms_total: i64,
    pub records_total: i64,
    pub records_last_7d: i64,
    pub human_members: i64,
    pub bot_members: i64,
    pub running_ai_tasks: i64,
    pub pending_drafts: i64,
    pub open_alerts: i64,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceProjectCard {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub key: String,
    pub name: String,
    pub description: String,
    pub type_key: String,
    pub created_at: String,
    pub updated_at: String,
    pub issue_counts: IssueCounts,
    pub urgent_issues: i64,
    pub overdue_issues: i64,
    pub active_sprint: Option<ActiveSprintSummary>,
    pub form_count: i64,
    pub record_count: i64,
    pub records_last_7d: i64,
    pub site_count: i64,
    pub published_site_count: i64,
    pub connected_bots: i64,
    pub running_ai_tasks: i64,
    pub pending_drafts: i64,
    pub open_alerts: i64,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceOverviewResponse {
    pub workspace: WorkspaceOverviewSummary,
    pub role: String,
    pub flow_enabled: bool,
    pub kpi: WorkspaceOverviewKpi,
    pub projects: Vec<WorkspaceProjectCard>,
    pub workload: Vec<MemberWorkload>,
}

/// `GET /api/v1/workspaces/{id}/overview` — Unified workspace workbench metrics, project matrix & workload.
pub async fn get_workspace_overview(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(workspace_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    #[derive(Debug, FromQueryResult)]
    struct WsRow {
        id: Uuid,
        slug: String,
        name: String,
        role: String,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
    }

    let ws = WsRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT w.id, w.slug, w.name, wm.role, w.created_at, w.updated_at
            FROM workspaces w
            INNER JOIN workspace_members wm ON w.id = wm.workspace_id AND wm.user_id = $2
            WHERE w.id = $1
        ",
        vec![workspace_id.into(), user_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("workspace not found".to_string()))?;

    let is_admin = matches!(ws.role.as_str(), "owner" | "admin");

    #[derive(Debug, FromQueryResult)]
    struct BoolRow {
        flag: bool,
    }

    let flow_enabled = BoolRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT flow_enabled AS flag FROM flow_workspace_settings WHERE workspace_id = $1",
        vec![workspace_id.into()],
    ))
    .one(&state.db)
    .await?
    .is_some_and(|r| r.flag);

    // Projects in workspace
    #[derive(Debug, FromQueryResult)]
    struct ProjectRow {
        id: Uuid,
        workspace_id: Uuid,
        key: String,
        name: String,
        description: String,
        type_key: Option<String>,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
    }

    let projects = ProjectRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT id, workspace_id, key, name, description, type_key, created_at, updated_at
            FROM projects
            WHERE workspace_id = $1
            ORDER BY updated_at DESC, created_at DESC
        ",
        vec![workspace_id.into()],
    ))
    .all(&state.db)
    .await?;

    let project_ids: Vec<Uuid> = projects.iter().map(|p| p.id).collect();

    // Workspace-level counts (members, bots, milestones, drafts)
    #[derive(Debug, FromQueryResult)]
    struct WsExtraRow {
        human_members: i64,
        bot_members: i64,
        active_milestones: i64,
        pending_drafts: i64,
    }

    let extra = WsExtraRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                (SELECT COUNT(*)::bigint FROM workspace_members wm
                 INNER JOIN users u ON u.id = wm.user_id
                 WHERE wm.workspace_id = $1 AND COALESCE(u.entity_type, 'human') = 'human') AS human_members,
                (SELECT COUNT(*)::bigint FROM workspace_bots wb WHERE wb.workspace_id = $1 AND wb.is_active = true) AS bot_members,
                (SELECT COUNT(*)::bigint FROM milestones m WHERE m.workspace_id = $1 AND m.status = 'open') AS active_milestones,
                (SELECT COUNT(*)::bigint FROM artefact_drafts ad WHERE ad.workspace_id = $1 AND ad.status = 'pending') AS pending_drafts
        ",
        vec![workspace_id.into()],
    ))
    .one(&state.db)
    .await?;

    let mut issue_counts_by_project: HashMap<Uuid, IssueCounts> = HashMap::new();
    let mut urgent_by_project: HashMap<Uuid, i64> = HashMap::new();
    let mut overdue_by_project: HashMap<Uuid, i64> = HashMap::new();
    let mut active_sprint_by_project: HashMap<Uuid, ActiveSprintSummary> = HashMap::new();
    let mut project_aux: HashMap<Uuid, ProjectAuxRow> = HashMap::new();

    #[derive(Debug, FromQueryResult)]
    struct ProjectAuxRow {
        project_id: Uuid,
        form_count: i64,
        record_count: i64,
        records_last_7d: i64,
        site_count: i64,
        published_site_count: i64,
        connected_bots: i64,
        running_ai_tasks: i64,
        pending_drafts: i64,
        open_alerts: i64,
    }

    if !project_ids.is_empty() {
        #[derive(Debug, FromQueryResult)]
        struct IssueStateRow {
            project_id: Uuid,
            state: String,
            count: i64,
            urgent_high: i64,
            overdue: i64,
        }

        let issue_rows = IssueStateRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                SELECT
                    project_id,
                    state,
                    COUNT(*)::bigint AS count,
                    COUNT(*) FILTER (WHERE state <> 'done' AND priority IN ('urgent', 'high'))::bigint AS urgent_high,
                    COUNT(*) FILTER (WHERE state <> 'done' AND due_at IS NOT NULL AND due_at < NOW())::bigint AS overdue
                FROM work_items
                WHERE project_id = ANY($1)
                GROUP BY project_id, state
            ",
            vec![project_ids.clone().into()],
        ))
        .all(&state.db)
        .await?;

        for row in issue_rows {
            let entry = issue_counts_by_project.entry(row.project_id).or_default();
            *entry.by_state.entry(row.state).or_insert(0) += row.count;
            entry.total += row.count;
            *urgent_by_project.entry(row.project_id).or_insert(0) += row.urgent_high;
            *overdue_by_project.entry(row.project_id).or_insert(0) += row.overdue;
        }

        // Active sprints per project
        #[derive(Debug, FromQueryResult)]
        struct ActiveSprintRow {
            project_id: Uuid,
            id: Uuid,
            name: String,
            start_date: Option<String>,
            end_date: Option<String>,
            total_items: i64,
            done_items: i64,
        }

        let sprint_rows = ActiveSprintRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                SELECT
                    s.project_id,
                    s.id,
                    s.name,
                    s.start_date::text AS start_date,
                    s.end_date::text AS end_date,
                    COUNT(si.id)::bigint AS total_items,
                    COUNT(si.id) FILTER (WHERE wi.state = 'done')::bigint AS done_items
                FROM sprints s
                LEFT JOIN sprint_items si ON si.sprint_id = s.id AND si.removed_at IS NULL
                LEFT JOIN work_items wi ON wi.id = si.work_item_id
                WHERE s.project_id = ANY($1) AND s.status = 'active'
                GROUP BY s.project_id, s.id, s.name, s.start_date, s.end_date, s.created_at
                ORDER BY s.created_at DESC
            ",
            vec![project_ids.clone().into()],
        ))
        .all(&state.db)
        .await?;

        for row in sprint_rows {
            active_sprint_by_project
                .entry(row.project_id)
                .or_insert_with(|| ActiveSprintSummary {
                    id: row.id,
                    name: row.name,
                    start_date: row.start_date,
                    end_date: row.end_date,
                    total_items: row.total_items,
                    done_items: row.done_items,
                });
        }

        let aux_rows = ProjectAuxRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r"
                SELECT
                    p.id AS project_id,
                    (SELECT COUNT(*)::bigint FROM project_forms pf WHERE pf.project_id = p.id) AS form_count,
                    (SELECT COUNT(*)::bigint FROM form_records fr WHERE fr.project_id = p.id) AS record_count,
                    (SELECT COUNT(*)::bigint FROM form_records fr WHERE fr.project_id = p.id AND fr.created_at >= NOW() - INTERVAL '7 days') AS records_last_7d,
                    (SELECT COUNT(*)::bigint FROM sites st WHERE st.project_id = p.id) AS site_count,
                    (SELECT COUNT(*)::bigint FROM sites st WHERE st.project_id = p.id AND st.status = 'published') AS published_site_count,
                    (SELECT COUNT(*)::bigint FROM project_bot_connections pbc WHERE pbc.project_id = p.id AND pbc.enabled = true) AS connected_bots,
                    (SELECT COUNT(*)::bigint FROM ai_tasks at WHERE at.project_id = p.id AND at.status IN ('pending', 'running', 'in_progress')) AS running_ai_tasks,
                    (SELECT COUNT(*)::bigint FROM artefact_drafts ad WHERE ad.project_id = p.id AND ad.status = 'pending') AS pending_drafts,
                    (SELECT COUNT(*)::bigint FROM inbound_alerts ia WHERE ia.project_id = p.id AND ia.open = true) AS open_alerts
                FROM projects p
                WHERE p.id = ANY($1)
            ",
            vec![project_ids.clone().into()],
        ))
        .all(&state.db)
        .await?;

        for row in aux_rows {
            project_aux.insert(row.project_id, row);
        }
    }

    // Workload across workspace
    let workload = if project_ids.is_empty() {
        Vec::new()
    } else {
        fetch_workload(&state, &project_ids, 8).await?
    };

    // Assemble project cards and aggregate workspace KPIs
    let mut kpi = WorkspaceOverviewKpi {
        human_members: extra.as_ref().map_or(0, |e| e.human_members),
        bot_members: extra.as_ref().map_or(0, |e| e.bot_members),
        active_milestones: extra.as_ref().map_or(0, |e| e.active_milestones),
        pending_drafts: if is_admin {
            extra.as_ref().map_or(0, |e| e.pending_drafts)
        } else {
            0
        },
        ..WorkspaceOverviewKpi::default()
    };

    let mut project_cards = Vec::with_capacity(projects.len());
    for p in projects {
        let type_key = p.type_key.unwrap_or_else(|| "code_project".to_string());
        kpi.project_total += 1;
        if type_key == "custom_form" {
            kpi.form_projects += 1;
        } else {
            kpi.code_projects += 1;
        }

        let counts = issue_counts_by_project.remove(&p.id).unwrap_or_default();
        let backlog = counts.by_state.get("backlog").copied().unwrap_or(0);
        let todo = counts.by_state.get("todo").copied().unwrap_or(0);
        let in_progress = counts.by_state.get("in_progress").copied().unwrap_or(0);
        let done = counts.by_state.get("done").copied().unwrap_or(0);
        let open = counts.total.saturating_sub(done);
        let urgent = urgent_by_project.get(&p.id).copied().unwrap_or(0);
        let overdue = overdue_by_project.get(&p.id).copied().unwrap_or(0);

        kpi.issues_total += counts.total;
        kpi.open_issues += open;
        kpi.done_issues += done;
        kpi.backlog += backlog;
        kpi.todo += todo;
        kpi.in_progress += in_progress;
        kpi.urgent_high += urgent;
        kpi.overdue += overdue;

        let active_sprint = active_sprint_by_project.remove(&p.id);
        if active_sprint.is_some() {
            kpi.active_sprints += 1;
        }

        let aux = project_aux.remove(&p.id);
        let form_count = aux.as_ref().map_or(0, |a| a.form_count);
        let record_count = aux.as_ref().map_or(0, |a| a.record_count);
        let records_last_7d = aux.as_ref().map_or(0, |a| a.records_last_7d);
        let site_count = aux.as_ref().map_or(0, |a| a.site_count);
        let published_site_count = aux.as_ref().map_or(0, |a| a.published_site_count);
        let connected_bots = aux.as_ref().map_or(0, |a| a.connected_bots);
        let running_ai_tasks = aux.as_ref().map_or(0, |a| a.running_ai_tasks);
        let pending_drafts = if is_admin {
            aux.as_ref().map_or(0, |a| a.pending_drafts)
        } else {
            0
        };
        let open_alerts = aux.as_ref().map_or(0, |a| a.open_alerts);

        kpi.forms_total += form_count;
        kpi.records_total += record_count;
        kpi.records_last_7d += records_last_7d;
        kpi.running_ai_tasks += running_ai_tasks;
        kpi.open_alerts += open_alerts;

        project_cards.push(WorkspaceProjectCard {
            id: p.id,
            workspace_id: p.workspace_id,
            key: p.key,
            name: p.name,
            description: p.description,
            type_key,
            created_at: p.created_at.to_rfc3339(),
            updated_at: p.updated_at.to_rfc3339(),
            issue_counts: counts,
            urgent_issues: urgent,
            overdue_issues: overdue,
            active_sprint,
            form_count,
            record_count,
            records_last_7d,
            site_count,
            published_site_count,
            connected_bots,
            running_ai_tasks,
            pending_drafts,
            open_alerts,
        });
    }

    Ok(ApiResponse::success(WorkspaceOverviewResponse {
        workspace: WorkspaceOverviewSummary {
            id: ws.id,
            slug: ws.slug,
            name: ws.name,
            created_at: ws.created_at.to_rfc3339(),
            updated_at: ws.updated_at.to_rfc3339(),
        },
        role: ws.role,
        flow_enabled,
        kpi,
        projects: project_cards,
        workload,
    }))
}

// ---------------------------------------------------------------------------
// 3. Project dashboard overview: GET /api/v1/projects/{id}/overview
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ProjectDetailSummary {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub workspace_name: String,
    pub key: String,
    pub name: String,
    pub description: String,
    pub type_key: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize, Default)]
pub struct ProjectIssueStats {
    pub total: i64,
    pub open: i64,
    pub backlog: i64,
    pub todo: i64,
    pub in_progress: i64,
    pub done: i64,
    pub by_state: HashMap<String, i64>,
    pub by_priority: HashMap<String, i64>,
    pub urgent_high: i64,
    pub overdue: i64,
    pub unassigned: i64,
}

#[derive(Debug, Serialize)]
pub struct TrendDayPoint {
    pub date: String,
    pub created: i64,
    pub completed: i64,
}

#[derive(Debug, Serialize)]
pub struct FormSummaryItem {
    pub id: Uuid,
    pub key: String,
    pub name: String,
    pub record_count: i64,
    pub records_last_7d: i64,
}

#[derive(Debug, Serialize)]
pub struct SitesSummary {
    pub total: i64,
    pub published: i64,
}

#[derive(Debug, Serialize)]
pub struct BotsSummary {
    pub connected: i64,
    pub running_tasks: i64,
}

#[derive(Debug, Serialize)]
pub struct ProjectOverviewIssue {
    pub id: Uuid,
    pub identifier: String,
    pub title: String,
    pub state: String,
    pub priority: String,
    pub assignee_id: Option<Uuid>,
    pub assignee_name: Option<String>,
    pub due_at: Option<String>,
    pub updated_at: String,
    pub is_overdue: bool,
}

#[derive(Debug, Serialize)]
pub struct ProjectOverviewResponse {
    pub project: ProjectDetailSummary,
    pub role: String,
    pub issue_counts: ProjectIssueStats,
    pub active_sprint: Option<ActiveSprintSummary>,
    pub trend_14d: Vec<TrendDayPoint>,
    pub workload: Vec<MemberWorkload>,
    pub forms: Vec<FormSummaryItem>,
    pub forms_total: i64,
    pub records_total: i64,
    pub records_last_7d: i64,
    pub sites: SitesSummary,
    pub bots: BotsSummary,
    pub pending_drafts: i64,
    pub open_alerts: i64,
    pub attention_issues: Vec<ProjectOverviewIssue>,
    pub recent_issues: Vec<ProjectOverviewIssue>,
}

/// `GET /api/v1/projects/{id}/overview` — Complete project dashboard metrics, 14-day trend, workload & assets.
pub async fn get_project_overview(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path(project_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid user id".to_string()))?;

    #[derive(Debug, FromQueryResult)]
    struct ProjectRow {
        id: Uuid,
        workspace_id: Uuid,
        workspace_name: String,
        role: String,
        key: String,
        name: String,
        description: String,
        type_key: Option<String>,
        created_at: platform::timestamp::Timestamp,
        updated_at: platform::timestamp::Timestamp,
    }

    let proj = ProjectRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                p.id,
                p.workspace_id,
                w.name AS workspace_name,
                wm.role,
                p.key,
                p.name,
                p.description,
                p.type_key,
                p.created_at,
                p.updated_at
            FROM projects p
            INNER JOIN workspaces w ON w.id = p.workspace_id
            INNER JOIN workspace_members wm ON wm.workspace_id = p.workspace_id AND wm.user_id = $2
            WHERE p.id = $1
        ",
        vec![project_id.into(), user_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("project not found".to_string()))?;

    let is_admin = matches!(proj.role.as_str(), "owner" | "admin");
    let project_key = proj.key.clone();

    // 1. State counts + overdue/unassigned
    #[derive(Debug, FromQueryResult)]
    struct StateRow {
        state: String,
        count: i64,
        urgent_high: i64,
        overdue: i64,
        unassigned: i64,
    }

    let state_rows = StateRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                state,
                COUNT(*)::bigint AS count,
                COUNT(*) FILTER (WHERE state <> 'done' AND priority IN ('urgent', 'high'))::bigint AS urgent_high,
                COUNT(*) FILTER (WHERE state <> 'done' AND due_at IS NOT NULL AND due_at < NOW())::bigint AS overdue,
                COUNT(*) FILTER (WHERE state <> 'done' AND assignee_id IS NULL)::bigint AS unassigned
            FROM work_items
            WHERE project_id = $1
            GROUP BY state
        ",
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await?;

    let mut issue_counts = ProjectIssueStats::default();
    for row in state_rows {
        issue_counts.total += row.count;
        issue_counts.urgent_high += row.urgent_high;
        issue_counts.overdue += row.overdue;
        issue_counts.unassigned += row.unassigned;
        *issue_counts.by_state.entry(row.state).or_insert(0) += row.count;
    }
    issue_counts.backlog = issue_counts.by_state.get("backlog").copied().unwrap_or(0);
    issue_counts.todo = issue_counts.by_state.get("todo").copied().unwrap_or(0);
    issue_counts.in_progress = issue_counts.by_state.get("in_progress").copied().unwrap_or(0);
    issue_counts.done = issue_counts.by_state.get("done").copied().unwrap_or(0);
    issue_counts.open = issue_counts.total.saturating_sub(issue_counts.done);

    // 2. Open priority distribution
    #[derive(Debug, FromQueryResult)]
    struct PriorityRow {
        priority: String,
        count: i64,
    }

    let priority_rows = PriorityRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT priority, COUNT(*)::bigint AS count
            FROM work_items
            WHERE project_id = $1 AND state <> 'done'
            GROUP BY priority
        ",
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await?;

    for row in priority_rows {
        issue_counts.by_priority.insert(row.priority, row.count);
    }

    // 3. Active sprint
    #[derive(Debug, FromQueryResult)]
    struct SprintRow {
        id: Uuid,
        name: String,
        start_date: Option<String>,
        end_date: Option<String>,
        total_items: i64,
        done_items: i64,
    }

    let active_sprint = SprintRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                s.id,
                s.name,
                s.start_date::text AS start_date,
                s.end_date::text AS end_date,
                COUNT(si.id)::bigint AS total_items,
                COUNT(si.id) FILTER (WHERE wi.state = 'done')::bigint AS done_items
            FROM sprints s
            LEFT JOIN sprint_items si ON si.sprint_id = s.id AND si.removed_at IS NULL
            LEFT JOIN work_items wi ON wi.id = si.work_item_id
            WHERE s.project_id = $1 AND s.status = 'active'
            GROUP BY s.id, s.name, s.start_date, s.end_date, s.created_at
            ORDER BY s.created_at DESC
            LIMIT 1
        ",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?
    .map(|row| ActiveSprintSummary {
        id: row.id,
        name: row.name,
        start_date: row.start_date,
        end_date: row.end_date,
        total_items: row.total_items,
        done_items: row.done_items,
    });

    // 4. 14-day created vs completed trend
    #[derive(Debug, FromQueryResult)]
    struct TrendRow {
        day: String,
        created: i64,
        completed: i64,
    }

    let trend_rows = TrendRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            WITH days AS (
                SELECT generate_series(
                    (CURRENT_DATE - INTERVAL '13 days')::date,
                    CURRENT_DATE::date,
                    INTERVAL '1 day'
                )::date AS d
            ),
            created_by_day AS (
                SELECT created_at::date AS d, COUNT(*)::bigint AS cnt
                FROM work_items
                WHERE project_id = $1 AND created_at >= (CURRENT_DATE - INTERVAL '13 days')
                GROUP BY 1
            ),
            completed_by_day AS (
                SELECT updated_at::date AS d, COUNT(*)::bigint AS cnt
                FROM work_items
                WHERE project_id = $1 AND state = 'done' AND updated_at >= (CURRENT_DATE - INTERVAL '13 days')
                GROUP BY 1
            )
            SELECT
                to_char(days.d, 'YYYY-MM-DD') AS day,
                COALESCE(c.cnt, 0)::bigint AS created,
                COALESCE(f.cnt, 0)::bigint AS completed
            FROM days
            LEFT JOIN created_by_day c ON c.d = days.d
            LEFT JOIN completed_by_day f ON f.d = days.d
            ORDER BY days.d ASC
        ",
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await?;

    let trend_14d: Vec<TrendDayPoint> = trend_rows
        .into_iter()
        .map(|row| TrendDayPoint {
            date: row.day,
            created: row.created,
            completed: row.completed,
        })
        .collect();

    // 5. Member & bot workload
    let workload = fetch_workload(&state, &[project_id], 8).await?;

    // 6. Forms & records summary
    #[derive(Debug, FromQueryResult)]
    struct FormRow {
        id: Uuid,
        key: String,
        name: String,
        record_count: i64,
        records_last_7d: i64,
    }

    let form_rows = FormRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                pf.id,
                pf.key,
                pf.name,
                COUNT(fr.id)::bigint AS record_count,
                COUNT(fr.id) FILTER (WHERE fr.created_at >= NOW() - INTERVAL '7 days')::bigint AS records_last_7d
            FROM project_forms pf
            LEFT JOIN form_records fr ON fr.form_id = pf.id
            WHERE pf.project_id = $1
            GROUP BY pf.id, pf.key, pf.name, pf.updated_at
            ORDER BY record_count DESC, pf.updated_at DESC
            LIMIT 12
        ",
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await?;

    let forms: Vec<FormSummaryItem> = form_rows
        .into_iter()
        .map(|r| FormSummaryItem {
            id: r.id,
            key: r.key,
            name: r.name,
            record_count: r.record_count,
            records_last_7d: r.records_last_7d,
        })
        .collect();

    #[derive(Debug, FromQueryResult)]
    struct AuxSummaryRow {
        forms_total: i64,
        records_total: i64,
        records_last_7d: i64,
        sites_total: i64,
        sites_published: i64,
        bots_connected: i64,
        bots_running: i64,
        pending_drafts: i64,
        open_alerts: i64,
    }

    let aux = AuxSummaryRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                (SELECT COUNT(*)::bigint FROM project_forms WHERE project_id = $1) AS forms_total,
                (SELECT COUNT(*)::bigint FROM form_records WHERE project_id = $1) AS records_total,
                (SELECT COUNT(*)::bigint FROM form_records WHERE project_id = $1 AND created_at >= NOW() - INTERVAL '7 days') AS records_last_7d,
                (SELECT COUNT(*)::bigint FROM sites WHERE project_id = $1) AS sites_total,
                (SELECT COUNT(*)::bigint FROM sites WHERE project_id = $1 AND status = 'published') AS sites_published,
                (SELECT COUNT(*)::bigint FROM project_bot_connections WHERE project_id = $1 AND enabled = true) AS bots_connected,
                (SELECT COUNT(*)::bigint FROM ai_tasks WHERE project_id = $1 AND status IN ('pending', 'running', 'in_progress')) AS bots_running,
                (SELECT COUNT(*)::bigint FROM artefact_drafts WHERE project_id = $1 AND status = 'pending') AS pending_drafts,
                (SELECT COUNT(*)::bigint FROM inbound_alerts WHERE project_id = $1 AND open = true) AS open_alerts
        ",
        vec![project_id.into()],
    ))
    .one(&state.db)
    .await?;

    // 7. Attention & recent issues
    #[derive(Debug, FromQueryResult)]
    struct OverviewIssueRow {
        id: Uuid,
        sequence_number: i32,
        title: String,
        state: String,
        priority: String,
        assignee_id: Option<Uuid>,
        assignee_name: Option<String>,
        due_at: Option<platform::timestamp::Timestamp>,
        updated_at: platform::timestamp::Timestamp,
        is_overdue: bool,
    }

    let attention_rows = OverviewIssueRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                wi.id,
                wi.sequence_number,
                wi.title,
                wi.state,
                wi.priority,
                wi.assignee_id,
                COALESCE(NULLIF(BTRIM(u.name), ''), u.email) AS assignee_name,
                wi.due_at,
                wi.updated_at,
                (wi.due_at IS NOT NULL AND wi.due_at < NOW()) AS is_overdue
            FROM work_items wi
            LEFT JOIN users u ON u.id = wi.assignee_id
            WHERE wi.project_id = $1
              AND wi.state <> 'done'
              AND (
                  wi.priority IN ('urgent', 'high')
                  OR (wi.due_at IS NOT NULL AND wi.due_at < NOW())
                  OR wi.assignee_id IS NULL
              )
            ORDER BY
                (wi.due_at IS NOT NULL AND wi.due_at < NOW()) DESC,
                CASE wi.priority WHEN 'urgent' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 ELSE 3 END ASC,
                wi.updated_at DESC
            LIMIT 8
        ",
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await?;

    let recent_rows = OverviewIssueRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            SELECT
                wi.id,
                wi.sequence_number,
                wi.title,
                wi.state,
                wi.priority,
                wi.assignee_id,
                COALESCE(NULLIF(BTRIM(u.name), ''), u.email) AS assignee_name,
                wi.due_at,
                wi.updated_at,
                (wi.state <> 'done' AND wi.due_at IS NOT NULL AND wi.due_at < NOW()) AS is_overdue
            FROM work_items wi
            LEFT JOIN users u ON u.id = wi.assignee_id
            WHERE wi.project_id = $1
            ORDER BY wi.updated_at DESC
            LIMIT 10
        ",
        vec![project_id.into()],
    ))
    .all(&state.db)
    .await?;

    let map_issue = |row: OverviewIssueRow| ProjectOverviewIssue {
        id: row.id,
        identifier: identifier(&project_key, row.sequence_number),
        title: row.title,
        state: row.state,
        priority: row.priority,
        assignee_id: row.assignee_id,
        assignee_name: row.assignee_name,
        due_at: row.due_at.map(platform::timestamp::Timestamp::to_rfc3339),
        updated_at: row.updated_at.to_rfc3339(),
        is_overdue: row.is_overdue,
    };

    Ok(ApiResponse::success(ProjectOverviewResponse {
        project: ProjectDetailSummary {
            id: proj.id,
            workspace_id: proj.workspace_id,
            workspace_name: proj.workspace_name,
            key: proj.key,
            name: proj.name,
            description: proj.description,
            type_key: proj.type_key.unwrap_or_else(|| "code_project".to_string()),
            created_at: proj.created_at.to_rfc3339(),
            updated_at: proj.updated_at.to_rfc3339(),
        },
        role: proj.role,
        issue_counts,
        active_sprint,
        trend_14d,
        workload,
        forms,
        forms_total: aux.as_ref().map_or(0, |a| a.forms_total),
        records_total: aux.as_ref().map_or(0, |a| a.records_total),
        records_last_7d: aux.as_ref().map_or(0, |a| a.records_last_7d),
        sites: SitesSummary {
            total: aux.as_ref().map_or(0, |a| a.sites_total),
            published: aux.as_ref().map_or(0, |a| a.sites_published),
        },
        bots: BotsSummary {
            connected: aux.as_ref().map_or(0, |a| a.bots_connected),
            running_tasks: aux.as_ref().map_or(0, |a| a.bots_running),
        },
        pending_drafts: if is_admin {
            aux.as_ref().map_or(0, |a| a.pending_drafts)
        } else {
            0
        },
        open_alerts: aux.as_ref().map_or(0, |a| a.open_alerts),
        attention_issues: attention_rows.into_iter().map(map_issue).collect(),
        recent_issues: recent_rows.into_iter().map(map_issue).collect(),
    }))
}

async fn fetch_workload(state: &AppState, project_ids: &[Uuid], limit: i64) -> Result<Vec<MemberWorkload>, ApiError> {
    #[derive(Debug, FromQueryResult)]
    struct WorkloadRow {
        user_id: Uuid,
        name: String,
        entity_type: String,
        in_progress: i64,
        todo: i64,
        done: i64,
        running_tasks: i64,
    }

    let rows = WorkloadRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"
            WITH issue_load AS (
                SELECT
                    assignee_id AS user_id,
                    COUNT(*) FILTER (WHERE state = 'in_progress')::bigint AS in_progress,
                    COUNT(*) FILTER (WHERE state IN ('todo', 'backlog'))::bigint AS todo,
                    COUNT(*) FILTER (WHERE state = 'done')::bigint AS done
                FROM work_items
                WHERE project_id = ANY($1) AND assignee_id IS NOT NULL
                GROUP BY assignee_id
            ),
            task_load AS (
                SELECT
                    ai_participant_id AS user_id,
                    COUNT(*) FILTER (WHERE status IN ('pending', 'running', 'in_progress'))::bigint AS running_tasks
                FROM ai_tasks
                WHERE project_id = ANY($1)
                GROUP BY ai_participant_id
            ),
            combined AS (
                SELECT
                    COALESCE(il.user_id, tl.user_id) AS user_id,
                    COALESCE(il.in_progress, 0)::bigint AS in_progress,
                    COALESCE(il.todo, 0)::bigint AS todo,
                    COALESCE(il.done, 0)::bigint AS done,
                    COALESCE(tl.running_tasks, 0)::bigint AS running_tasks
                FROM issue_load il
                FULL OUTER JOIN task_load tl ON tl.user_id = il.user_id
            )
            SELECT
                c.user_id,
                COALESCE(NULLIF(BTRIM(u.name), ''), u.email) AS name,
                COALESCE(u.entity_type, 'human') AS entity_type,
                c.in_progress,
                c.todo,
                c.done,
                c.running_tasks
            FROM combined c
            INNER JOIN users u ON u.id = c.user_id
            ORDER BY (c.in_progress + c.running_tasks) DESC, c.todo DESC, c.done DESC
            LIMIT $2
        ",
        vec![project_ids.to_vec().into(), limit.into()],
    ))
    .all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| MemberWorkload {
            user_id: row.user_id,
            name: row.name,
            entity_type: row.entity_type,
            in_progress: row.in_progress,
            todo: row.todo,
            done: row.done,
            running_tasks: row.running_tasks,
        })
        .collect())
}
