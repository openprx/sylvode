import { apiClient, type ApiResult, type PaginatedData } from './client';
import { createKeyedApiCache } from './cache';

const LABELS_TTL_MS = 60_000;
const labelsListCache = createKeyedApiCache<PaginatedData<Label>>(LABELS_TTL_MS);

export interface Label {
	id: string;
	workspace_id: string;
	name: string;
	/** `#rrggbb`, lower-case. */
	color: string;
	description: string;
	created_at: string;
}

export const labelsApi = {
	list(
		workspaceId: string,
		options?: { force?: boolean }
	): Promise<ApiResult<PaginatedData<Label>>> {
		return labelsListCache.get(
			workspaceId,
			() => apiClient.get<PaginatedData<Label>>(`/api/v1/workspaces/${workspaceId}/labels`),
			options
		);
	},

	async create(
		workspaceId: string,
		data: { name: string; color: string }
	): Promise<ApiResult<Label>> {
		const result = await apiClient.post<Label>(`/api/v1/workspaces/${workspaceId}/labels`, data);
		if (result.code === 0) labelsListCache.invalidate(workspaceId);
		return result;
	},

	addToIssue(issueId: string, labelId: string): Promise<ApiResult<null>> {
		return apiClient.post<null>(`/api/v1/issues/${issueId}/labels/${labelId}`, {});
	},

	listForIssue(issueId: string): Promise<ApiResult<PaginatedData<Label>>> {
		return apiClient.get<PaginatedData<Label>>(`/api/v1/issues/${issueId}/labels`);
	},

	removeFromIssue(issueId: string, labelId: string): Promise<ApiResult<null>> {
		return apiClient.delete<null>(`/api/v1/issues/${issueId}/labels/${labelId}`);
	}
};
