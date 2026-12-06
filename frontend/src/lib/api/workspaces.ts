import { apiClient, type ApiResult, type PaginatedData } from './client';
import { createKeyedApiCache } from './cache';

export interface Workspace {
	id: string;
	slug: string;
	name: string;
	description?: string;
	created_at: string;
	updated_at: string;
}

export interface WorkspaceMember {
	/** Existing authenticated member-list response, not a global directory. */
	email?: string;
	name?: string;
	entity_type?: string;
	agent_type?: string | null;
	user_id: string;
	workspace_id: string;
	role: 'owner' | 'admin' | 'member';
	joined_at: string;
}

const WORKSPACE_LIST_TTL_MS = 15_000;
const WORKSPACE_MEMBERS_TTL_MS = 60_000;

const workspaceMembersCache =
	createKeyedApiCache<PaginatedData<WorkspaceMember>>(WORKSPACE_MEMBERS_TTL_MS);

/** Invalidates the shared workspace members cache for a workspace (or all workspaces if omitted). */
export function invalidateWorkspaceMembersCache(workspaceId?: string): void {
	if (workspaceId) workspaceMembersCache.invalidate(workspaceId);
	else workspaceMembersCache.clear();
}

/** Shared cached member-list read used by both `workspacesApi.getMembers` and `membersApi.list`. */
export function fetchWorkspaceMembersCached<T = WorkspaceMember>(
	workspaceId: string,
	options?: { force?: boolean }
): Promise<ApiResult<PaginatedData<T>>> {
	return workspaceMembersCache.get(
		workspaceId,
		() =>
			apiClient.get<PaginatedData<WorkspaceMember>>(`/api/v1/workspaces/${workspaceId}/members`),
		options
	) as unknown as Promise<ApiResult<PaginatedData<T>>>;
}

interface CachedWorkspaceList {
	epoch: number;
	expiresAt: number;
	result: ApiResult<PaginatedData<Workspace>>;
}

let cachedList: CachedWorkspaceList | null = null;
let listInFlight: {
	epoch: number;
	promise: Promise<ApiResult<PaginatedData<Workspace>>>;
} | null = null;

/** Clears cached and in-flight workspace list reads (called on workspace mutations and tests). */
export function clearWorkspacesListCache(): void {
	cachedList = null;
	listInFlight = null;
}

/** Synchronous peek at the unexpired cached workspace list for the current auth epoch, if any. */
export function peekCachedWorkspaces(): Workspace[] | null {
	const epoch = apiClient.getAuthSessionEpoch();
	if (cachedList && cachedList.epoch === epoch && Date.now() < cachedList.expiresAt) {
		return cachedList.result.data?.items ?? [];
	}
	return null;
}

export const workspacesApi = {
	list(options?: { force?: boolean }): Promise<ApiResult<PaginatedData<Workspace>>> {
		const epoch = apiClient.getAuthSessionEpoch();
		const force = options?.force === true;
		if (!force && cachedList && cachedList.epoch === epoch && Date.now() < cachedList.expiresAt) {
			return Promise.resolve(cachedList.result);
		}
		if (!force && listInFlight && listInFlight.epoch === epoch) {
			return listInFlight.promise;
		}
		const promise = apiClient
			.get<PaginatedData<Workspace>>('/api/v1/workspaces')
			.then((result) => {
				if (result.code === 0 && result.data && apiClient.isAuthSessionEpoch(epoch)) {
					cachedList = {
						epoch,
						expiresAt: Date.now() + WORKSPACE_LIST_TTL_MS,
						result
					};
				}
				return result;
			})
			.finally(() => {
				if (listInFlight?.promise === promise) listInFlight = null;
			});
		listInFlight = { epoch, promise };
		return promise;
	},

	get(workspaceId: string): Promise<ApiResult<Workspace>> {
		return apiClient.get<Workspace>(`/api/v1/workspaces/${workspaceId}`);
	},

	async create(data: {
		slug: string;
		name: string;
		description?: string;
	}): Promise<ApiResult<Workspace>> {
		const result = await apiClient.post<Workspace>('/api/v1/workspaces', data);
		if (result.code === 0) clearWorkspacesListCache();
		return result;
	},

	async update(
		workspaceId: string,
		data: { name?: string; description?: string }
	): Promise<ApiResult<Workspace>> {
		const result = await apiClient.put<Workspace>(`/api/v1/workspaces/${workspaceId}`, data);
		if (result.code === 0) clearWorkspacesListCache();
		return result;
	},

	async delete(workspaceId: string): Promise<ApiResult<null>> {
		const result = await apiClient.delete<null>(`/api/v1/workspaces/${workspaceId}`);
		if (result.code === 0) clearWorkspacesListCache();
		return result;
	},

	getMembers(
		workspaceId: string,
		options?: { force?: boolean }
	): Promise<ApiResult<PaginatedData<WorkspaceMember>>> {
		return fetchWorkspaceMembersCached(workspaceId, options);
	}
};
