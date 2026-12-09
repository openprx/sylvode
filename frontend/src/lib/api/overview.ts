import { apiClient, type ApiResult } from './client';
import type { IssueCounts } from './projects';

export interface QuickProjectRef {
	id: string;
	key: string;
	name: string;
	type_key: string;
}

export interface ActiveSprintSummary {
	id: string;
	name: string;
	start_date: string | null;
	end_date: string | null;
	total_items: number;
	done_items: number;
}

export interface MemberWorkload {
	user_id: string;
	name: string;
	entity_type: string;
	in_progress: number;
	todo: number;
	done: number;
	running_tasks: number;
}

// --- 1. Personal Home Overview ---

export interface MyOverviewKpi {
	total_assigned: number;
	open_total: number;
	backlog: number;
	todo: number;
	in_progress: number;
	done: number;
	urgent_high: number;
	overdue: number;
	unread_notifications: number;
	pending_approvals: number;
}

export interface WorkspaceOverviewCard {
	id: string;
	slug: string;
	name: string;
	role: 'owner' | 'admin' | 'member' | string;
	created_at: string;
	updated_at: string;
	project_count: number;
	member_count: number;
	bot_count: number;
	open_issues: number;
	done_issues: number;
	urgent_issues: number;
	form_count: number;
	record_count: number;
	records_last_7d: number;
	pending_drafts: number;
	open_alerts: number;
	last_activity_at: string | null;
	recent_projects: QuickProjectRef[];
}

export interface MyOverviewResponse {
	kpi: MyOverviewKpi;
	workspaces: WorkspaceOverviewCard[];
}

// --- 2. Workspace Workbench Overview ---

export interface WorkspaceOverviewSummary {
	id: string;
	slug: string;
	name: string;
	created_at: string;
	updated_at: string;
}

export interface WorkspaceOverviewKpi {
	project_total: number;
	code_projects: number;
	form_projects: number;
	issues_total: number;
	open_issues: number;
	done_issues: number;
	backlog: number;
	todo: number;
	in_progress: number;
	urgent_high: number;
	overdue: number;
	active_sprints: number;
	active_milestones: number;
	forms_total: number;
	records_total: number;
	records_last_7d: number;
	human_members: number;
	bot_members: number;
	running_ai_tasks: number;
	pending_drafts: number;
	open_alerts: number;
}

export interface WorkspaceProjectCard {
	id: string;
	workspace_id: string;
	key: string;
	name: string;
	description: string;
	type_key: string;
	created_at: string;
	updated_at: string;
	issue_counts: IssueCounts;
	urgent_issues: number;
	overdue_issues: number;
	active_sprint: ActiveSprintSummary | null;
	form_count: number;
	record_count: number;
	records_last_7d: number;
	site_count: number;
	published_site_count: number;
	connected_bots: number;
	running_ai_tasks: number;
	pending_drafts: number;
	open_alerts: number;
}

export interface WorkspaceOverviewResponse {
	workspace: WorkspaceOverviewSummary;
	role: 'owner' | 'admin' | 'member';
	flow_enabled: boolean;
	kpi: WorkspaceOverviewKpi;
	projects: WorkspaceProjectCard[];
	workload: MemberWorkload[];
}

// --- 3. Project Dashboard Overview ---

export interface ProjectDetailSummary {
	id: string;
	workspace_id: string;
	workspace_name: string;
	key: string;
	name: string;
	description: string;
	type_key: string;
	created_at: string;
	updated_at: string;
}

export interface ProjectIssueStats {
	total: number;
	open: number;
	backlog: number;
	todo: number;
	in_progress: number;
	done: number;
	by_state: Record<string, number>;
	by_priority: Record<string, number>;
	urgent_high: number;
	overdue: number;
	unassigned: number;
}

export interface TrendDayPoint {
	date: string;
	created: number;
	completed: number;
}

export interface FormSummaryItem {
	id: string;
	key: string;
	name: string;
	record_count: number;
	records_last_7d: number;
}

export interface SitesSummary {
	total: number;
	published: number;
}

export interface BotsSummary {
	connected: number;
	running_tasks: number;
}

export interface ProjectOverviewIssue {
	id: string;
	identifier: string;
	title: string;
	state: string;
	priority: string;
	assignee_id: string | null;
	assignee_name: string | null;
	due_at: string | null;
	updated_at: string;
	is_overdue: boolean;
}

export interface ProjectOverviewResponse {
	project: ProjectDetailSummary;
	role: 'owner' | 'admin' | 'member';
	issue_counts: ProjectIssueStats;
	active_sprint: ActiveSprintSummary | null;
	trend_14d: TrendDayPoint[];
	workload: MemberWorkload[];
	forms: FormSummaryItem[];
	forms_total: number;
	records_total: number;
	records_last_7d: number;
	sites: SitesSummary;
	bots: BotsSummary;
	pending_drafts: number;
	open_alerts: number;
	attention_issues: ProjectOverviewIssue[];
	recent_issues: ProjectOverviewIssue[];
}

export const overviewApi = {
	getMyOverview(): Promise<ApiResult<MyOverviewResponse>> {
		return apiClient.get<MyOverviewResponse>('/api/v1/my/overview');
	},

	getWorkspaceOverview(workspaceId: string): Promise<ApiResult<WorkspaceOverviewResponse>> {
		return apiClient.get<WorkspaceOverviewResponse>(
			`/api/v1/workspaces/${encodeURIComponent(workspaceId)}/overview`
		);
	},

	getProjectOverview(projectId: string): Promise<ApiResult<ProjectOverviewResponse>> {
		return apiClient.get<ProjectOverviewResponse>(
			`/api/v1/projects/${encodeURIComponent(projectId)}/overview`
		);
	}
};
