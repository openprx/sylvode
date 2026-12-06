import { apiClient, type ApiResult, type PaginatedData } from './client';
import { fetchWorkspaceMembersCached, invalidateWorkspaceMembersCache } from './workspaces';

export type WorkspaceMemberRole = 'owner' | 'admin' | 'member';

export interface WorkspaceMember {
	user_id: string;
	email: string;
	name: string;
	entity_type?: 'human' | 'bot' | string;
	agent_type?: string | null;
	role: WorkspaceMemberRole;
	joined_at: string;
}

export const membersApi = {
	list(
		workspaceId: string,
		options?: { force?: boolean }
	): Promise<ApiResult<PaginatedData<WorkspaceMember>>> {
		return fetchWorkspaceMembersCached<WorkspaceMember>(workspaceId, options);
	},

	async add(
		workspaceId: string,
		data: { user_id: string; role: Exclude<WorkspaceMemberRole, 'owner'> }
	): Promise<ApiResult<WorkspaceMember>> {
		const result = await apiClient.post<WorkspaceMember>(
			`/api/v1/workspaces/${workspaceId}/members`,
			data
		);
		if (result.code === 0) invalidateWorkspaceMembersCache(workspaceId);
		return result;
	},

	async remove(workspaceId: string, userId: string): Promise<ApiResult<null>> {
		const result = await apiClient.delete<null>(
			`/api/v1/workspaces/${workspaceId}/members/${userId}`
		);
		if (result.code === 0) invalidateWorkspaceMembersCache(workspaceId);
		return result;
	},

	async updateRole(
		workspaceId: string,
		userId: string,
		role: Exclude<WorkspaceMemberRole, 'owner'>
	): Promise<ApiResult<null>> {
		const result = await apiClient.patch<null>(
			`/api/v1/workspaces/${workspaceId}/members/${userId}`,
			{ role }
		);
		if (result.code === 0) invalidateWorkspaceMembersCache(workspaceId);
		return result;
	},

	searchUsers(
		workspaceId: string,
		params: { search?: string; limit?: number } = {}
	): Promise<ApiResult<PaginatedData<{ id: string; email: string; name: string }>>> {
		const query = new URLSearchParams();
		if (params.search?.trim()) query.set('search', params.search.trim());
		if (typeof params.limit === 'number') query.set('limit', String(params.limit));
		const suffix = query.toString() ? `?${query.toString()}` : '';
		return apiClient.get<PaginatedData<{ id: string; email: string; name: string }>>(
			`/api/v1/admin/users${suffix}`
		);
	}
};
