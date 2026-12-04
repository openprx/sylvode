import type {
	LinkEntityKind,
	ModuleKind,
	MountMode,
	MountResponse,
	NodeKind,
	PresetKind,
	SpaceResponse,
	UserNodeKind
} from '#lib/api/spaces.js';

/** Matches `apps/api/src/spaces/types.rs::MAX_SPACE_DEPTH`. */
export const MAX_SPACE_DEPTH = 16;

export interface SpaceTreeNode {
	space: SpaceResponse;
	mounts: MountResponse[];
	children: SpaceTreeNode[];
}

export interface BuiltSpaceTree {
	/** Hidden `is_system_root` space when present in the payload. */
	systemRoot: SpaceResponse | null;
	/** Direct mounts attached to `systemRoot` (0-project / solo-app mode). */
	rootMounts: MountResponse[];
	/** Top-level user spaces (direct children of `systemRoot` or unparented roots). */
	roots: SpaceTreeNode[];
	/** Fast lookup map of every non-root (plus `systemRoot`) node by space ID. */
	byId: Map<string, SpaceTreeNode>;
	/** All visible non-archived spaces ordered for tree display. */
	flatSpaces: SpaceResponse[];
}

export interface BuildSpaceTreeOptions {
	/** Optional client-side region filter (`global` spaces/mounts always stay visible). */
	region?: string | null;
}

function compareSpaces(a: SpaceResponse, b: SpaceResponse): number {
	if (a.position !== b.position) return a.position - b.position;
	if (a.created_at !== b.created_at) return a.created_at.localeCompare(b.created_at);
	return a.id.localeCompare(b.id);
}

function compareMounts(a: MountResponse, b: MountResponse): number {
	if (a.position !== b.position) return a.position - b.position;
	if (a.created_at !== b.created_at) return a.created_at.localeCompare(b.created_at);
	return a.id.localeCompare(b.id);
}

function normalizeRegion(region?: string | null): string | null {
	const cleaned = region?.trim().toLowerCase() ?? '';
	return cleaned && cleaned !== 'all' ? cleaned : null;
}

function mountMatchesRegion(mount: MountResponse, region: string): boolean {
	if (mount.regions.length === 0) return true;
	return mount.regions.some((code) => {
		const lower = code.toLowerCase();
		return lower === 'global' || lower === region;
	});
}

function spaceMatchesRegion(space: SpaceResponse, region: string): boolean {
	if (space.is_system_root) return true;
	const lower = space.region_code.toLowerCase();
	return lower === 'global' || lower === region;
}

/**
 * Builds a nested, position-ordered tree from flat `sv_spaces` and `sv_mounts` arrays.
 *
 * - Keeps the hidden `is_system_root` node separated into `systemRoot` + `rootMounts` so
 *   0-project / solo-app mounts can be rendered directly without forcing an extra nesting level.
 * - When `options.region` is provided, retains matching spaces and their ancestor chain so the
 *   tree remains structurally connected, and filters mounts to matching/global regions.
 */
export function buildSpaceTree(
	spaces: readonly SpaceResponse[],
	mounts: readonly MountResponse[],
	options?: BuildSpaceTreeOptions
): BuiltSpaceTree {
	const region = normalizeRegion(options?.region);

	const systemRoot = spaces.find((space) => space.is_system_root) ?? null;

	let visibleSpaces: SpaceResponse[];
	if (!region) {
		visibleSpaces = [...spaces];
	} else {
		const byRawId = new Map(spaces.map((space) => [space.id, space]));
		const keepIds = new Set<string>();
		for (const space of spaces) {
			if (spaceMatchesRegion(space, region)) {
				keepIds.add(space.id);
				for (const ancestorId of space.path) {
					if (byRawId.has(ancestorId)) keepIds.add(ancestorId);
				}
				let parentId = space.parent_id;
				while (parentId && byRawId.has(parentId) && !keepIds.has(parentId)) {
					keepIds.add(parentId);
					parentId = byRawId.get(parentId)?.parent_id ?? null;
				}
			}
		}
		visibleSpaces = spaces.filter((space) => keepIds.has(space.id));
	}

	const mountsBySpace = new Map<string, MountResponse[]>();
	for (const mount of mounts) {
		if (region && !mountMatchesRegion(mount, region)) continue;
		const list = mountsBySpace.get(mount.space_id);
		if (list) list.push(mount);
		else mountsBySpace.set(mount.space_id, [mount]);
	}
	for (const list of mountsBySpace.values()) {
		list.sort(compareMounts);
	}

	const byId = new Map<string, SpaceTreeNode>();
	for (const space of visibleSpaces) {
		byId.set(space.id, {
			space,
			mounts: mountsBySpace.get(space.id) ?? [],
			children: []
		});
	}

	const roots: SpaceTreeNode[] = [];
	const rootId = systemRoot?.id ?? null;

	for (const space of visibleSpaces) {
		if (space.is_system_root) continue;
		const node = byId.get(space.id);
		if (!node) continue;

		const parentNode =
			space.parent_id && space.parent_id !== rootId ? byId.get(space.parent_id) : undefined;
		if (parentNode && parentNode.space.id !== space.id) {
			parentNode.children.push(node);
		} else {
			roots.push(node);
		}
	}

	const sortChildren = (nodes: SpaceTreeNode[]) => {
		nodes.sort((a, b) => compareSpaces(a.space, b.space));
		for (const node of nodes) {
			sortChildren(node.children);
		}
	};
	sortChildren(roots);

	const flatSpaces: SpaceResponse[] = [];
	const collectFlat = (nodes: readonly SpaceTreeNode[]) => {
		for (const node of nodes) {
			flatSpaces.push(node.space);
			collectFlat(node.children);
		}
	};
	collectFlat(roots);

	const rootMounts = systemRoot ? (mountsBySpace.get(systemRoot.id) ?? []) : [];

	return {
		systemRoot,
		rootMounts,
		roots,
		byId,
		flatSpaces
	};
}

/**
 * Returns the clickable breadcrumb chain from top-level space down to `spaceId`, excluding the
 * hidden `is_system_root`.
 */
export function getSpaceBreadcrumb(
	spaceId: string,
	byId: ReadonlyMap<string, SpaceTreeNode>
): SpaceResponse[] {
	const target = byId.get(spaceId);
	if (!target) return [];
	if (target.space.is_system_root) return [target.space];

	const chain: SpaceResponse[] = [];
	const seen = new Set<string>();
	for (const id of target.space.path) {
		const node = byId.get(id);
		if (!node || node.space.is_system_root || seen.has(id)) continue;
		seen.add(id);
		chain.push(node.space);
	}
	if (!seen.has(target.space.id)) {
		chain.push(target.space);
	}
	return chain;
}

/**
 * Computes valid parent space candidates for creating or moving a space.
 *
 * Prevents cycles by excluding `editingSpaceId` and all of its descendants (via `path` or
 * parent traversal), excludes archived spaces, and enforces `MAX_SPACE_DEPTH` including the
 * height of the moved subtree.
 */
export function getValidParentCandidates(
	spaces: readonly SpaceResponse[],
	editingSpaceId?: string | null,
	maxDepth = MAX_SPACE_DEPTH
): SpaceResponse[] {
	const activeSpaces = spaces.filter((space) => space.archived_at === null);

	if (!editingSpaceId) {
		return activeSpaces
			.filter((space) => space.depth < maxDepth)
			.sort((a, b) => {
				if (a.is_system_root !== b.is_system_root) return a.is_system_root ? -1 : 1;
				if (a.depth !== b.depth) return a.depth - b.depth;
				return compareSpaces(a, b);
			});
	}

	const editing = activeSpaces.find((space) => space.id === editingSpaceId) ?? null;
	if (!editing) {
		return activeSpaces.filter((space) => space.depth < maxDepth);
	}

	// Build descendant set using both materialized `path` and `parent_id` fallback.
	const childrenMap = new Map<string, SpaceResponse[]>();
	for (const space of activeSpaces) {
		if (!space.parent_id) continue;
		const list = childrenMap.get(space.parent_id);
		if (list) list.push(space);
		else childrenMap.set(space.parent_id, [space]);
	}

	const blocked = new Set<string>([editingSpaceId]);
	let maxSubtreeDepth = editing.depth;

	for (const space of activeSpaces) {
		if (space.path.includes(editingSpaceId)) {
			blocked.add(space.id);
			if (space.depth > maxSubtreeDepth) maxSubtreeDepth = space.depth;
		}
	}

	const queue: SpaceResponse[] = [editing];
	while (queue.length > 0) {
		const current = queue.shift();
		if (!current) break;
		for (const child of childrenMap.get(current.id) ?? []) {
			if (!blocked.has(child.id)) {
				blocked.add(child.id);
				if (child.depth > maxSubtreeDepth) maxSubtreeDepth = child.depth;
				queue.push(child);
			}
		}
	}

	const subtreeHeight = Math.max(0, maxSubtreeDepth - editing.depth);

	return activeSpaces
		.filter((candidate) => {
			if (blocked.has(candidate.id)) return false;
			return candidate.depth + 1 + subtreeHeight <= maxDepth;
		})
		.sort((a, b) => {
			if (a.is_system_root !== b.is_system_root) return a.is_system_root ? -1 : 1;
			if (a.depth !== b.depth) return a.depth - b.depth;
			return compareSpaces(a, b);
		});
}

// -----------------------------------------------------------------------------
// Module Catalog & Route Resolution (all 12 ModuleKind values)
// -----------------------------------------------------------------------------

export interface ModuleCatalogItem {
	readonly kind: ModuleKind;
	readonly icon: string;
	readonly titleKey: string;
	readonly descriptionKey: string;
	readonly category: 'core' | 'data' | 'content' | 'ops';
	readonly quickToggleable: boolean;
}

export const moduleCatalog: readonly ModuleCatalogItem[] = [
	{
		kind: 'work_items',
		icon: 'list-checks',
		titleKey: 'spaces.modules.work_items.title',
		descriptionKey: 'spaces.modules.work_items.desc',
		category: 'core',
		quickToggleable: true
	},
	{
		kind: 'board',
		icon: 'kanban',
		titleKey: 'spaces.modules.board.title',
		descriptionKey: 'spaces.modules.board.desc',
		category: 'core',
		quickToggleable: true
	},
	{
		kind: 'sprints',
		icon: 'repeat',
		titleKey: 'spaces.modules.sprints.title',
		descriptionKey: 'spaces.modules.sprints.desc',
		category: 'core',
		quickToggleable: true
	},
	{
		kind: 'forms',
		icon: 'table-2',
		titleKey: 'spaces.modules.forms.title',
		descriptionKey: 'spaces.modules.forms.desc',
		category: 'data',
		quickToggleable: true
	},
	{
		kind: 'form',
		icon: 'file-text',
		titleKey: 'spaces.modules.form.title',
		descriptionKey: 'spaces.modules.form.desc',
		category: 'data',
		quickToggleable: false
	},
	{
		kind: 'flow',
		icon: 'workflow',
		titleKey: 'spaces.modules.flow.title',
		descriptionKey: 'spaces.modules.flow.desc',
		category: 'content',
		quickToggleable: true
	},
	{
		kind: 'site',
		icon: 'globe',
		titleKey: 'spaces.modules.site.title',
		descriptionKey: 'spaces.modules.site.desc',
		category: 'content',
		quickToggleable: true
	},
	{
		kind: 'installation',
		icon: 'puzzle',
		titleKey: 'spaces.modules.installation.title',
		descriptionKey: 'spaces.modules.installation.desc',
		category: 'ops',
		quickToggleable: true
	},
	{
		kind: 'governance',
		icon: 'landmark',
		titleKey: 'spaces.modules.governance.title',
		descriptionKey: 'spaces.modules.governance.desc',
		category: 'ops',
		quickToggleable: true
	},
	{
		kind: 'layout',
		icon: 'layout-template',
		titleKey: 'spaces.modules.layout.title',
		descriptionKey: 'spaces.modules.layout.desc',
		category: 'content',
		quickToggleable: true
	},
	{
		kind: 'alerts',
		icon: 'shield-alert',
		titleKey: 'spaces.modules.alerts.title',
		descriptionKey: 'spaces.modules.alerts.desc',
		category: 'ops',
		quickToggleable: true
	},
	{
		kind: 'ai_runner',
		icon: 'bot',
		titleKey: 'spaces.modules.ai_runner.title',
		descriptionKey: 'spaces.modules.ai_runner.desc',
		category: 'ops',
		quickToggleable: true
	}
] as const;

export const MODULE_CATALOG_BY_KIND: ReadonlyMap<ModuleKind, ModuleCatalogItem> = new Map(
	moduleCatalog.map((item) => [item.kind, item])
);

export function getModuleMeta(kind: ModuleKind): ModuleCatalogItem {
	return (
		MODULE_CATALOG_BY_KIND.get(kind) ?? {
			kind,
			icon: 'layers',
			titleKey: `spaces.modules.${kind}.title`,
			descriptionKey: `spaces.modules.${kind}.desc`,
			category: 'core',
			quickToggleable: true
		}
	);
}

const enc = encodeURIComponent;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const SAFE_PATH_SEGMENT_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/;

function isSafePathSegment(raw: string): boolean {
	const trimmed = raw.trim();
	return (
		trimmed.length > 0 &&
		trimmed !== '.' &&
		trimmed !== '..' &&
		!trimmed.includes('..') &&
		SAFE_PATH_SEGMENT_RE.test(trimmed)
	);
}

/**
 * Resolves the real Console href for a mounted module inside a space.
 * For `linked` mounts that store `config.source_space_id`, routes directly to the shared
 * source space's backing project surface.
 */
export function resolveMountHref(
	workspaceId: string,
	space: Pick<SpaceResponse, 'id' | 'is_system_root'>,
	mount: Pick<MountResponse, 'module_kind' | 'target_id'> & {
		mount_mode?: MountMode;
		config?: Record<string, unknown>;
	}
): string {
	const ws = enc(workspaceId);
	const rawTarget = mount.target_id?.trim() ?? '';
	const target = rawTarget && isSafePathSegment(rawTarget) ? enc(rawTarget) : null;
	const rawLinkedSourceId =
		mount.mount_mode === 'linked' && typeof mount.config?.source_space_id === 'string'
			? mount.config.source_space_id.trim()
			: '';
	const linkedSourceId = UUID_RE.test(rawLinkedSourceId) ? rawLinkedSourceId : null;

	const useRootScope = space.is_system_root && !linkedSourceId;
	const projectBase = `/workspace/${ws}/projects/${enc(linkedSourceId ?? space.id)}`;

	switch (mount.module_kind) {
		case 'work_items':
			return useRootScope ? `/workspace/${ws}/projects` : `${projectBase}/issues`;
		case 'board':
			return useRootScope ? `/workspace/${ws}/projects` : `${projectBase}/board`;
		case 'sprints':
			return useRootScope ? `/workspace/${ws}/milestones` : `${projectBase}/cycles`;
		case 'forms':
			return useRootScope ? `/workspace/${ws}/projects` : `${projectBase}/forms`;
		case 'form':
			if (useRootScope) return `/workspace/${ws}/projects`;
			return target ? `${projectBase}/forms?form=${target}` : `${projectBase}/forms`;
		case 'flow':
			return target ? `/workspace/${ws}/flow/${target}` : `/workspace/${ws}/flow`;
		case 'site':
			if (useRootScope) return `/workspace/${ws}/projects`;
			return target ? `${projectBase}/sites/${target}` : `${projectBase}/sites`;
		case 'installation':
			return useRootScope ? `/workspace/${ws}/market` : `${projectBase}/apps`;
		case 'governance':
			return '/governance';
		case 'layout':
			if (useRootScope) {
				return target ? `/workspace/${ws}/pages/${target}` : `/workspace/${ws}/settings/navigation`;
			}
			return target ? `${projectBase}/pages/${target}` : `${projectBase}/settings/navigation`;
		case 'alerts':
			return useRootScope ? `/workspace/${ws}/webhooks` : `${projectBase}/settings/inbound-sources`;
		case 'ai_runner':
			return useRootScope ? `/workspace/${ws}/connections` : `${projectBase}/settings/execution`;
	}
}

/**
 * Resolves the primary landing href for a space: its first enabled mounted module (by mount
 * position), or `/workspace/{ws}/spaces?space={id}` when the space has no enabled mounts.
 */
export function resolveSpacePrimaryHref(
	workspaceId: string,
	space: Pick<SpaceResponse, 'id' | 'is_system_root'>,
	mounts: readonly MountResponse[]
): string {
	const enabled = mounts.filter((mount) => mount.enabled).sort(compareMounts);
	if (enabled.length > 0) {
		return resolveMountHref(workspaceId, space, enabled[0]);
	}
	return `/workspace/${enc(workspaceId)}/spaces?space=${enc(space.id)}`;
}

// -----------------------------------------------------------------------------
// Region Options (13 canonical regions)
// -----------------------------------------------------------------------------

export interface RegionOption {
	readonly code: string;
	readonly labelKey: string;
	readonly defaultLocale: string | null;
}

export const regionOptions: readonly RegionOption[] = [
	{ code: 'global', labelKey: 'spaces.regions.global', defaultLocale: null },
	{ code: 'cn', labelKey: 'spaces.regions.cn', defaultLocale: 'zh' },
	{ code: 'eu', labelKey: 'spaces.regions.eu', defaultLocale: 'en' },
	{ code: 'na', labelKey: 'spaces.regions.na', defaultLocale: 'en' },
	{ code: 'sea', labelKey: 'spaces.regions.sea', defaultLocale: 'en' },
	{ code: 'mena', labelKey: 'spaces.regions.mena', defaultLocale: 'ar' },
	{ code: 'latam', labelKey: 'spaces.regions.latam', defaultLocale: 'es' },
	{ code: 'jp', labelKey: 'spaces.regions.jp', defaultLocale: 'ja' },
	{ code: 'kr', labelKey: 'spaces.regions.kr', defaultLocale: 'ko' },
	{ code: 'in', labelKey: 'spaces.regions.in', defaultLocale: 'hi' },
	{ code: 'anz', labelKey: 'spaces.regions.anz', defaultLocale: 'en' },
	{ code: 'uk', labelKey: 'spaces.regions.uk', defaultLocale: 'en' },
	{ code: 'af', labelKey: 'spaces.regions.af', defaultLocale: 'en' }
] as const;

export const REGION_OPTION_BY_CODE: ReadonlyMap<string, RegionOption> = new Map(
	regionOptions.map((item) => [item.code, item])
);

// -----------------------------------------------------------------------------
// Built-in Industry Presets (all 5 PresetKind values)
// -----------------------------------------------------------------------------

export interface PresetCatalogItem {
	readonly kind: PresetKind;
	readonly icon: string;
	readonly titleKey: string;
	readonly descriptionKey: string;
	readonly badgeKey: string;
	readonly spacesCount: number;
	readonly modules: readonly ModuleKind[];
}

export const presetCatalog: readonly PresetCatalogItem[] = [
	{
		kind: 'retail_store',
		icon: 'store',
		titleKey: 'spaces.presets.retail_store.title',
		descriptionKey: 'spaces.presets.retail_store.desc',
		badgeKey: 'spaces.presets.retail_store.badge',
		spacesCount: 4,
		modules: ['site', 'forms', 'layout', 'board', 'work_items', 'alerts', 'flow']
	},
	{
		kind: 'solo_shop',
		icon: 'shopping-cart',
		titleKey: 'spaces.presets.solo_shop.title',
		descriptionKey: 'spaces.presets.solo_shop.desc',
		badgeKey: 'spaces.presets.solo_shop.badge',
		spacesCount: 1,
		modules: ['site', 'forms', 'work_items', 'flow']
	},
	{
		kind: 'factory_ops',
		icon: 'factory',
		titleKey: 'spaces.presets.factory_ops.title',
		descriptionKey: 'spaces.presets.factory_ops.desc',
		badgeKey: 'spaces.presets.factory_ops.badge',
		spacesCount: 4,
		modules: ['work_items', 'board', 'sprints', 'forms', 'alerts', 'governance', 'flow']
	},
	{
		kind: 'software_ai',
		icon: 'code',
		titleKey: 'spaces.presets.software_ai.title',
		descriptionKey: 'spaces.presets.software_ai.desc',
		badgeKey: 'spaces.presets.software_ai.badge',
		spacesCount: 3,
		modules: ['work_items', 'board', 'sprints', 'ai_runner', 'flow', 'governance', 'alerts']
	},
	{
		kind: 'blank_diy',
		icon: 'sparkles',
		titleKey: 'spaces.presets.blank_diy.title',
		descriptionKey: 'spaces.presets.blank_diy.desc',
		badgeKey: 'spaces.presets.blank_diy.badge',
		spacesCount: 1,
		modules: []
	}
] as const;

// -----------------------------------------------------------------------------
// Node Kinds & Universal Link Helpers
// -----------------------------------------------------------------------------

export interface NodeKindOption {
	readonly kind: UserNodeKind;
	readonly icon: string;
	readonly labelKey: string;
}

export const nodeKindOptions: readonly NodeKindOption[] = [
	{ kind: 'space', icon: 'folder', labelKey: 'spaces.nodeKinds.space' },
	{ kind: 'store', icon: 'store', labelKey: 'spaces.nodeKinds.store' },
	{ kind: 'region', icon: 'map-pin', labelKey: 'spaces.nodeKinds.region' },
	{ kind: 'asset', icon: 'wrench', labelKey: 'spaces.nodeKinds.asset' },
	{ kind: 'app_space', icon: 'layers', labelKey: 'spaces.nodeKinds.app_space' }
] as const;

export function nodeKindDefaultIcon(kind: NodeKind): string {
	switch (kind) {
		case 'workspace_root':
			return 'sparkles';
		case 'store':
			return 'store';
		case 'region':
			return 'map-pin';
		case 'asset':
			return 'wrench';
		case 'app_space':
			return 'layers';
		case 'space':
			return 'folder';
	}
}

export interface LinkRelationOption {
	readonly type: string;
	readonly labelKey: string;
	readonly tone: 'neutral' | 'success' | 'warning' | 'danger';
}

export const linkRelationOptions: readonly LinkRelationOption[] = [
	{ type: 'sop_doc', labelKey: 'spaces.links.relations.sop_doc', tone: 'neutral' },
	{ type: 'escalates_to', labelKey: 'spaces.links.relations.escalates_to', tone: 'warning' },
	{ type: 'relates_to', labelKey: 'spaces.links.relations.relates_to', tone: 'neutral' },
	{ type: 'governed_by', labelKey: 'spaces.links.relations.governed_by', tone: 'success' },
	{ type: 'featured_on', labelKey: 'spaces.links.relations.featured_on', tone: 'success' },
	{ type: 'references', labelKey: 'spaces.links.relations.references', tone: 'neutral' }
] as const;

export const LINK_RELATION_BY_TYPE: ReadonlyMap<string, LinkRelationOption> = new Map(
	linkRelationOptions.map((item) => [item.type, item])
);

export interface LinkEntityKindOption {
	readonly kind: LinkEntityKind;
	readonly labelKey: string;
	readonly expectsUuid: boolean;
}

export const linkEntityKindOptions: readonly LinkEntityKindOption[] = [
	{ kind: 'space', labelKey: 'spaces.links.entityKinds.space', expectsUuid: true },
	{ kind: 'work_item', labelKey: 'spaces.links.entityKinds.work_item', expectsUuid: true },
	{ kind: 'form', labelKey: 'spaces.links.entityKinds.form', expectsUuid: true },
	{ kind: 'form_record', labelKey: 'spaces.links.entityKinds.form_record', expectsUuid: true },
	{ kind: 'flow_page', labelKey: 'spaces.links.entityKinds.flow_page', expectsUuid: true },
	{ kind: 'site', labelKey: 'spaces.links.entityKinds.site', expectsUuid: true },
	{ kind: 'proposal', labelKey: 'spaces.links.entityKinds.proposal', expectsUuid: false },
	{ kind: 'alert', labelKey: 'spaces.links.entityKinds.alert', expectsUuid: true },
	{ kind: 'installation', labelKey: 'spaces.links.entityKinds.installation', expectsUuid: true },
	{ kind: 'external', labelKey: 'spaces.links.entityKinds.external', expectsUuid: false }
] as const;

/**
 * Resolves a safe internal app href (or `null` when unavailable) for a universal link endpoint.
 */
export function resolveLinkEndpointHref(
	workspaceId: string,
	kind: LinkEntityKind,
	entityId: string,
	spaceId?: string | null
): string | null {
	if (kind === 'external') return null;
	const trimmedId = entityId.trim();
	if (!isSafePathSegment(trimmedId)) return null;

	const ws = enc(workspaceId);
	const id = enc(trimmedId);
	const trimmedSpace = spaceId?.trim() ?? '';
	const projectId = trimmedSpace && UUID_RE.test(trimmedSpace) ? enc(trimmedSpace) : null;

	switch (kind) {
		case 'space':
			return `/workspace/${ws}/spaces?space=${id}`;
		case 'work_item':
			return projectId ? `/workspace/${ws}/projects/${projectId}/issues/${id}` : null;
		case 'form':
			return projectId ? `/workspace/${ws}/projects/${projectId}/forms?form=${id}` : null;
		case 'form_record':
			return projectId ? `/workspace/${ws}/projects/${projectId}/forms/records/${id}` : null;
		case 'flow_page':
			return `/workspace/${ws}/flow/${id}`;
		case 'site':
			return projectId ? `/workspace/${ws}/projects/${projectId}/sites/${id}` : null;
		case 'proposal':
			return `/proposals/${id}`;
		case 'alert':
			return projectId ? `/workspace/${ws}/projects/${projectId}/settings/inbound-sources` : null;
		case 'installation':
			return projectId
				? `/workspace/${ws}/projects/${projectId}/apps`
				: `/workspace/${ws}/settings/installations`;
	}
}
