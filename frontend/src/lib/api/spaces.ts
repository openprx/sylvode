import { apiClient, type ApiResult } from './client';

export type NodeKind = 'workspace_root' | 'space' | 'store' | 'region' | 'asset' | 'app_space';
export type UserNodeKind = Exclude<NodeKind, 'workspace_root'>;

export type ModuleKind =
	| 'work_items'
	| 'board'
	| 'sprints'
	| 'forms'
	| 'form'
	| 'flow'
	| 'site'
	| 'installation'
	| 'governance'
	| 'layout'
	| 'alerts'
	| 'ai_runner';

export type MountMode = 'owned' | 'linked' | 'inherited';

export type LinkEntityKind =
	| 'space'
	| 'work_item'
	| 'form'
	| 'form_record'
	| 'flow_page'
	| 'site'
	| 'proposal'
	| 'alert'
	| 'installation'
	| 'external';

export type PresetKind = 'retail_store' | 'solo_shop' | 'factory_ops' | 'software_ai' | 'blank_diy';

export interface SpaceResponse {
	id: string;
	workspace_id: string;
	parent_id: string | null;
	path: string[];
	depth: number;
	node_kind: NodeKind;
	slug: string;
	name: string;
	icon: string;
	inherit_acl: boolean;
	is_system_root: boolean;
	region_code: string;
	default_locale: string | null;
	position: number;
	properties: Record<string, unknown>;
	created_at: string;
	updated_at: string;
	archived_at: string | null;
}

export interface MountResponse {
	id: string;
	workspace_id: string;
	space_id: string;
	module_kind: ModuleKind;
	target_id: string | null;
	mount_mode: MountMode;
	position: number;
	enabled: boolean;
	regions: string[];
	locales: string[];
	config: Record<string, unknown>;
	created_at: string;
	updated_at: string;
}

export interface LinkResponse {
	id: string;
	workspace_id: string;
	source_kind: LinkEntityKind;
	source_id: string;
	source_space_id: string | null;
	target_kind: LinkEntityKind;
	target_id: string;
	target_space_id: string | null;
	relation_type: string;
	metadata: Record<string, unknown>;
	created_by: string | null;
	created_at: string;
}

export interface SpacesTreeResponse {
	spaces: SpaceResponse[];
	mounts: MountResponse[];
}

export interface CreateSpaceResponse {
	space: SpaceResponse;
	mounts: MountResponse[];
}

export interface ApplyPresetResponse {
	preset: PresetKind;
	spaces: SpaceResponse[];
	mounts: MountResponse[];
}

export interface LinksListResponse {
	links: LinkResponse[];
}

export interface DeleteSpaceResponse {
	deleted: boolean;
	id: string;
	deleted_space_ids: string[];
}

export interface DeleteMountResponse {
	deleted: boolean;
	id: string;
}

export interface DeleteLinkResponse {
	deleted: boolean;
	id: string;
}

export interface ListSpacesQuery {
	region?: string;
	locale?: string;
	include_archived?: boolean;
}

export interface CreateSpaceRequest {
	parent_id?: string;
	node_kind?: UserNodeKind;
	slug?: string;
	name: string;
	icon?: string;
	inherit_acl?: boolean;
	region_code?: string;
	default_locale?: string;
	position?: number;
	properties?: Record<string, unknown>;
	create_backing_project?: boolean;
	modules?: ModuleKind[];
}

export interface UpdateSpaceRequest {
	parent_id?: string;
	node_kind?: UserNodeKind;
	slug?: string;
	name?: string;
	icon?: string;
	inherit_acl?: boolean;
	region_code?: string;
	default_locale?: string | null;
	position?: number;
	properties?: Record<string, unknown>;
	archived_at?: string | null;
}

export interface ApplyPresetRequest {
	preset: PresetKind;
	region_code?: string;
	default_locale?: string;
}

export interface CreateMountRequest {
	module_kind: ModuleKind;
	target_id?: string;
	source_space_id?: string;
	mount_mode?: MountMode;
	position?: number;
	enabled?: boolean;
	regions?: string[];
	locales?: string[];
	config?: Record<string, unknown>;
}

export interface UpdateMountRequest {
	enabled?: boolean;
	position?: number;
	regions?: string[];
	locales?: string[];
	config?: Record<string, unknown>;
}

export interface ListSpaceLinksQuery {
	source_kind?: LinkEntityKind;
	source_id?: string;
	target_kind?: LinkEntityKind;
	target_id?: string;
	entity_kind?: LinkEntityKind;
	entity_id?: string;
	space_id?: string;
	relation_type?: string;
	limit?: number;
}

export interface CreateSpaceLinkRequest {
	source_kind: LinkEntityKind;
	source_id: string;
	source_space_id?: string;
	target_kind: LinkEntityKind;
	target_id: string;
	target_space_id?: string;
	relation_type: string;
	metadata?: Record<string, unknown>;
}

export interface SpaceConflictRef {
	id: string;
	name: string;
	slug: string;
}

/**
 * Extracts `referencing_spaces` from a 409 conflict payload (`space_resources_linked` or
 * `mount_target_linked`). Returns an empty array when absent or malformed.
 */
export function extractReferencingSpaces(details: unknown): SpaceConflictRef[] {
	if (!details || typeof details !== 'object' || Array.isArray(details)) return [];
	const raw = (details as Record<string, unknown>).referencing_spaces;
	if (!Array.isArray(raw)) return [];
	const out: SpaceConflictRef[] = [];
	for (const entry of raw) {
		if (!entry || typeof entry !== 'object' || Array.isArray(entry)) continue;
		const item = entry as Record<string, unknown>;
		if (typeof item.id === 'string' && typeof item.name === 'string') {
			out.push({
				id: item.id,
				name: item.name,
				slug: typeof item.slug === 'string' ? item.slug : ''
			});
		}
	}
	return out;
}

const enc = encodeURIComponent;

function buildQuery(params?: Record<string, string | number | boolean | undefined>): string {
	if (!params) return '';
	const search = new URLSearchParams();
	for (const [key, value] of Object.entries(params)) {
		if (value === undefined || value === '') continue;
		search.set(key, String(value));
	}
	const qs = search.toString();
	return qs ? `?${qs}` : '';
}

export function listSpaces(
	workspaceId: string,
	params?: ListSpacesQuery
): Promise<ApiResult<SpacesTreeResponse>> {
	const qs = buildQuery({
		region: params?.region,
		locale: params?.locale,
		include_archived: params?.include_archived
	});
	return apiClient.get<SpacesTreeResponse>(`/api/v1/workspaces/${enc(workspaceId)}/spaces${qs}`);
}

export function createSpace(
	workspaceId: string,
	body: CreateSpaceRequest
): Promise<ApiResult<CreateSpaceResponse>> {
	return apiClient.post<CreateSpaceResponse>(`/api/v1/workspaces/${enc(workspaceId)}/spaces`, body);
}

export function applySpacePreset(
	workspaceId: string,
	body: ApplyPresetRequest
): Promise<ApiResult<ApplyPresetResponse>> {
	return apiClient.post<ApplyPresetResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/spaces/apply-preset`,
		body
	);
}

export function updateSpace(
	workspaceId: string,
	spaceId: string,
	body: UpdateSpaceRequest
): Promise<ApiResult<SpaceResponse>> {
	return apiClient.patch<SpaceResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/spaces/${enc(spaceId)}`,
		body
	);
}

export function deleteSpace(
	workspaceId: string,
	spaceId: string
): Promise<ApiResult<DeleteSpaceResponse>> {
	return apiClient.delete<DeleteSpaceResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/spaces/${enc(spaceId)}`
	);
}

export function createMount(
	workspaceId: string,
	spaceId: string,
	body: CreateMountRequest
): Promise<ApiResult<MountResponse>> {
	return apiClient.post<MountResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/spaces/${enc(spaceId)}/mounts`,
		body
	);
}

export function updateMount(
	workspaceId: string,
	spaceId: string,
	mountId: string,
	body: UpdateMountRequest
): Promise<ApiResult<MountResponse>> {
	return apiClient.patch<MountResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/spaces/${enc(spaceId)}/mounts/${enc(mountId)}`,
		body
	);
}

export function deleteMount(
	workspaceId: string,
	spaceId: string,
	mountId: string
): Promise<ApiResult<DeleteMountResponse>> {
	return apiClient.delete<DeleteMountResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/spaces/${enc(spaceId)}/mounts/${enc(mountId)}`
	);
}

export function listLinks(
	workspaceId: string,
	params?: ListSpaceLinksQuery
): Promise<ApiResult<LinksListResponse>> {
	const qs = buildQuery({
		source_kind: params?.source_kind,
		source_id: params?.source_id,
		target_kind: params?.target_kind,
		target_id: params?.target_id,
		entity_kind: params?.entity_kind,
		entity_id: params?.entity_id,
		space_id: params?.space_id,
		relation_type: params?.relation_type,
		limit: params?.limit
	});
	return apiClient.get<LinksListResponse>(`/api/v1/workspaces/${enc(workspaceId)}/links${qs}`);
}

export function createLink(
	workspaceId: string,
	body: CreateSpaceLinkRequest
): Promise<ApiResult<LinkResponse>> {
	return apiClient.post<LinkResponse>(`/api/v1/workspaces/${enc(workspaceId)}/links`, body);
}

export function deleteLink(
	workspaceId: string,
	linkId: string
): Promise<ApiResult<DeleteLinkResponse>> {
	return apiClient.delete<DeleteLinkResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/links/${enc(linkId)}`
	);
}

export const spacesApi = {
	listSpaces,
	createSpace,
	applySpacePreset,
	updateSpace,
	deleteSpace,
	createMount,
	updateMount,
	deleteMount,
	listLinks,
	createLink,
	deleteLink
};
