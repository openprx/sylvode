/**
 * Mount-driven navigation builder for the Spaces secondary column (`ProjectsColumn.svelte`).
 *
 * Pure: no requests, no stores. Turns `BuiltSpaceTree` (`sv_spaces` + `sv_mounts`) into flat
 * `NavRow[]` sequences where every space renders ONLY its enabled mounts (in position order),
 * its nested child spaces (0..16 levels), and a single trailing configuration link.
 */
import type { ModuleKind, MountResponse, SpaceResponse } from '#lib/api/spaces.js';
import type { AppRef } from '#lib/nav/rows.js';
import { FORMS_IN_TREE } from '#lib/project/nav.js';
import {
	getModuleMeta,
	nodeKindDefaultIcon,
	resolveMountHref,
	resolveSpacePrimaryHref,
	type SpaceTreeNode
} from '#lib/spaces/tree.js';
import type { FormRef, Load } from './column-data.svelte';
import type { Translate } from './lists';
import type { GlyphName, NavRow } from './rows';

const enc = encodeURIComponent;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

const KNOWN_GLYPHS: ReadonlySet<string> = new Set<GlyphName>([
	'house',
	'bell',
	'list-checks',
	'clock',
	'folder',
	'folder-kanban',
	'layout-list',
	'kanban',
	'repeat',
	'table-2',
	'file-text',
	'app-window',
	'settings',
	'workflow',
	'bot',
	'sparkles',
	'landmark',
	'flag',
	'users',
	'briefcase',
	'link',
	'external-link',
	'star',
	'layout-template',
	'globe',
	'puzzle',
	'layers',
	'shield-alert',
	'sliders-horizontal',
	'store',
	'map-pin',
	'wrench',
	'package',
	'shopping-bag',
	'shopping-cart',
	'factory',
	'building-2',
	'code',
	'cpu',
	'book-open',
	'clipboard-check'
]);

export function spaceGlyphOf(
	icon: string | null | undefined,
	fallback: GlyphName = 'folder'
): GlyphName {
	const cleaned = icon?.trim() ?? '';
	if (cleaned && KNOWN_GLYPHS.has(cleaned)) return cleaned as GlyphName;
	return fallback;
}

export function mountTreeKind(kind: ModuleKind): string {
	switch (kind) {
		case 'work_items':
			return 'issues';
		case 'board':
			return 'board';
		case 'sprints':
			return 'cycles';
		case 'forms':
			return 'forms';
		case 'form':
			return 'form';
		case 'flow':
			return 'flow';
		case 'site':
			return 'sites';
		case 'installation':
			return 'apps';
		case 'governance':
			return 'governance';
		case 'layout':
			return 'layout';
		case 'alerts':
			return 'alerts';
		case 'ai_runner':
			return 'ai_runner';
	}
}

export function mountBackingProjectId(
	space: Pick<SpaceResponse, 'id' | 'is_system_root'>,
	mount: Pick<MountResponse, 'mount_mode' | 'config'>
): string | null {
	const rawLinked =
		mount.mount_mode === 'linked' && typeof mount.config?.source_space_id === 'string'
			? mount.config.source_space_id.trim()
			: '';
	if (rawLinked && UUID_RE.test(rawLinked)) return rawLinked;
	return space.is_system_root ? null : space.id;
}

export interface SpaceNavDataReader {
	formsOf(projectId: string): Load<FormRef>;
	appsOf(projectId: string): AppRef[] | null;
}

export interface OpenFormsGroupRef {
	rowId: string;
	projectId: string;
	forms: Load<FormRef>;
}

export interface SpaceBranchView {
	space: SpaceResponse;
	head: NavRow;
	children: NavRow[];
	rows: NavRow[];
	open: boolean;
	current: boolean;
	/** Backing project IDs of expanded spaces that have a `forms` mount (trigger form loading). */
	formsLoadProjectIds: string[];
	/** Backing project IDs of expanded/current spaces that have an `installation` mount. */
	appsProjectIds: string[];
	/** Forms groups currently toggled open inside this branch (for inline loading/error states). */
	openFormsGroups: OpenFormsGroupRef[];
}

export interface BuildSpaceNavInput {
	workspaceId: string;
	expanded: ReadonlySet<string>;
	currentSpaceId: string | null;
	data: SpaceNavDataReader;
	tr: Translate;
}

function appendMountRows(
	rows: NavRow[],
	space: SpaceResponse,
	mount: MountResponse,
	level: number,
	parentId: string | null,
	input: BuildSpaceNavInput,
	state: {
		seenForms: boolean;
		seenApps: boolean;
		formsLoadProjectIds: Set<string>;
		appsProjectIds: Set<string>;
		openFormsGroups: OpenFormsGroupRef[];
	}
): void {
	const { workspaceId, expanded, data, tr } = input;
	const meta = getModuleMeta(mount.module_kind);
	const href = resolveMountHref(workspaceId, space, mount);
	const backingId = mountBackingProjectId(space, mount);
	const treeKind = mountTreeKind(mount.module_kind);
	const baseAttrs: Record<`data-${string}`, string> = {
		'data-tree-kind': treeKind,
		'data-mount-kind': mount.module_kind,
		'data-mount-id': mount.id,
		'data-space-id': space.id
	};
	if (backingId) baseAttrs['data-project-id'] = backingId;

	if (mount.module_kind === 'forms') {
		const rowId =
			!state.seenForms && !space.is_system_root ? `forms:${space.id}` : `forms:${mount.id}`;
		state.seenForms = true;
		const formsLoad = backingId ? data.formsOf(backingId) : null;
		if (backingId) state.formsLoadProjectIds.add(backingId);

		const isReady = formsLoad?.status === 'ready';
		const expandable = backingId !== null && (!isReady || (formsLoad?.items.length ?? 0) > 0);
		const isOpen = expandable && expanded.has(rowId);

		rows.push({
			id: rowId,
			label: tr(meta.titleKey),
			href,
			glyph: spaceGlyphOf(meta.icon, 'table-2'),
			level,
			parentId,
			expandable,
			expanded: isOpen,
			attrs: baseAttrs
		});

		if (isOpen && backingId && formsLoad) {
			state.openFormsGroups.push({ rowId, projectId: backingId, forms: formsLoad });
			if (formsLoad.status === 'ready') {
				const projectBase = `/workspace/${enc(workspaceId)}/projects/${enc(backingId)}`;
				for (const form of formsLoad.items) {
					const formHref = `${projectBase}/forms?form=${enc(form.id)}`;
					rows.push({
						id: `${rowId}:form:${form.id}`,
						label: form.name,
						href: formHref,
						glyph: 'file-text',
						level: level + 1,
						parentId: rowId,
						attrs: {
							'data-tree-kind': 'form',
							'data-space-id': space.id,
							'data-project-id': backingId,
							'data-form-id': form.id
						},
						pin: {
							id: `form:${form.id}`,
							kind: 'form',
							label: form.name,
							href: formHref,
							workspaceId,
							projectId: backingId,
							formId: form.id,
							objectId: form.id
						}
					});
				}
				if (formsLoad.total !== null && formsLoad.total > FORMS_IN_TREE) {
					rows.push({
						id: `all-forms:${rowId}`,
						label: tr('shell.projectNav.allForms'),
						href: `${projectBase}/forms`,
						glyph: 'table-2',
						level: level + 1,
						parentId: rowId,
						selectable: false,
						attrs: {
							'data-tree-kind': 'all-forms',
							'data-space-id': space.id,
							'data-project-id': backingId
						}
					});
				}
			}
		}
		return;
	}

	if (mount.module_kind === 'installation') {
		const rowId =
			!state.seenApps && !space.is_system_root ? `apps:${space.id}` : `apps:${mount.id}`;
		state.seenApps = true;
		if (backingId) state.appsProjectIds.add(backingId);
		const apps = backingId ? data.appsOf(backingId) : null;
		const expandable = Boolean(apps && apps.length > 0);
		const isOpen = expandable && expanded.has(rowId);

		rows.push({
			id: rowId,
			label: tr(meta.titleKey),
			href,
			glyph: spaceGlyphOf(meta.icon, 'puzzle'),
			level,
			parentId,
			expandable,
			expanded: isOpen,
			attrs: baseAttrs
		});

		if (isOpen && backingId && apps) {
			const projectBase = `/workspace/${enc(workspaceId)}/projects/${enc(backingId)}`;
			for (const app of apps) {
				rows.push({
					id: `app:${backingId}:${app.key}:${app.route}`,
					label: app.label,
					href: `${projectBase}/apps/${enc(app.key)}/${enc(app.route)}`,
					glyph: 'puzzle',
					level: level + 1,
					parentId: rowId,
					attrs: {
						'data-tree-kind': 'app',
						'data-space-id': space.id,
						'data-project-id': backingId
					}
				});
			}
		}
		return;
	}

	rows.push({
		id: `mount:${mount.id}`,
		label: tr(meta.titleKey),
		href,
		glyph: spaceGlyphOf(meta.icon, 'layers'),
		level,
		parentId,
		attrs: baseAttrs
	});
}

/** Builds direct top-level rows for enabled mounts attached to the hidden `is_system_root` space. */
export function buildRootMountRows(
	systemRoot: SpaceResponse | null,
	rootMounts: readonly MountResponse[],
	input: BuildSpaceNavInput
): {
	rows: NavRow[];
	formsLoadProjectIds: string[];
	appsProjectIds: string[];
	openFormsGroups: OpenFormsGroupRef[];
} {
	if (!systemRoot) {
		return { rows: [], formsLoadProjectIds: [], appsProjectIds: [], openFormsGroups: [] };
	}
	const enabled = rootMounts.filter((mount) => mount.enabled);
	const rows: NavRow[] = [];
	const state = {
		seenForms: false,
		seenApps: false,
		formsLoadProjectIds: new Set<string>(),
		appsProjectIds: new Set<string>(),
		openFormsGroups: [] as OpenFormsGroupRef[]
	};

	for (const mount of enabled) {
		appendMountRows(rows, systemRoot, mount, 0, null, input, state);
	}

	return {
		rows,
		formsLoadProjectIds: [...state.formsLoadProjectIds],
		appsProjectIds: [...state.appsProjectIds],
		openFormsGroups: state.openFormsGroups
	};
}

function subtreeContainsSpace(node: SpaceTreeNode, targetId: string | null): boolean {
	if (!targetId) return false;
	if (node.space.id === targetId) return true;
	return node.children.some((child) => subtreeContainsSpace(child, targetId));
}

/** Builds a top-level Space branch (head + flattened visible mounts & nested child spaces). */
export function buildSpaceBranch(
	rootNode: SpaceTreeNode,
	input: BuildSpaceNavInput
): SpaceBranchView {
	const { workspaceId, expanded, currentSpaceId, tr } = input;
	const rows: NavRow[] = [];
	const formsLoadProjectIds = new Set<string>();
	const appsProjectIds = new Set<string>();
	const openFormsGroups: OpenFormsGroupRef[] = [];

	const walk = (node: SpaceTreeNode, level: number, parentId: string | null) => {
		const { space, mounts, children } = node;
		const enabledMounts = mounts.filter((mount) => mount.enabled);
		const isOpen = expanded.has(space.id);
		const primaryHref = resolveSpacePrimaryHref(workspaceId, space, enabledMounts);

		rows.push({
			id: space.id,
			label: space.name,
			href: primaryHref,
			glyph: spaceGlyphOf(space.icon || nodeKindDefaultIcon(space.node_kind), 'folder'),
			level,
			parentId,
			expandable: true,
			expanded: isOpen,
			attrs: {
				'data-tree-kind': 'project',
				'data-space-head': space.id,
				'data-space-id': space.id,
				'data-project-id': space.id,
				'data-node-kind': space.node_kind
			},
			pin: {
				id: `project:${space.id}`,
				kind: 'project',
				label: space.name,
				href: primaryHref,
				workspaceId,
				projectId: space.id,
				objectId: space.id
			}
		});

		const isCurrentSpace = currentSpaceId === space.id;
		if (isCurrentSpace) {
			for (const mount of enabledMounts) {
				if (mount.module_kind === 'installation') {
					const backingId = mountBackingProjectId(space, mount);
					if (backingId) appsProjectIds.add(backingId);
				}
			}
		}

		if (!isOpen) return;

		const localState = {
			seenForms: false,
			seenApps: false,
			formsLoadProjectIds,
			appsProjectIds,
			openFormsGroups
		};

		for (const mount of enabledMounts) {
			appendMountRows(rows, space, mount, level + 1, space.id, input, localState);
		}

		for (const child of children) {
			walk(child, level + 1, space.id);
		}

		rows.push({
			id: `space-manage:${space.id}`,
			label: tr('shell.column.projects.manageModules'),
			href: `/workspace/${enc(workspaceId)}/spaces?space=${enc(space.id)}`,
			glyph: 'sliders-horizontal',
			level: level + 1,
			parentId: space.id,
			attrs: {
				'data-tree-kind': 'space-manage',
				'data-space-id': space.id,
				'data-project-id': space.id,
				'data-testid': `space-manage-link-${space.id}`
			}
		});
	};

	walk(rootNode, 0, null);

	return {
		space: rootNode.space,
		head: rows[0],
		children: rows.slice(1),
		rows,
		open: rows[0].expanded === true,
		current: subtreeContainsSpace(rootNode, currentSpaceId),
		formsLoadProjectIds: [...formsLoadProjectIds],
		appsProjectIds: [...appsProjectIds],
		openFormsGroups
	};
}

/**
 * Returns every visible non-root space ID along the chain from top-level root down to `spaceId`,
 * so navigating directly to a deeply nested space auto-expands its full ancestry.
 */
export function spaceAncestryIds(
	spaceId: string | null,
	byId: ReadonlyMap<string, SpaceTreeNode>
): string[] {
	if (!spaceId) return [];
	const target = byId.get(spaceId);
	if (!target || target.space.is_system_root) return [];

	const ids: string[] = [];
	const seen = new Set<string>();
	for (const id of target.space.path) {
		const node = byId.get(id);
		if (!node || node.space.is_system_root || seen.has(id)) continue;
		seen.add(id);
		ids.push(id);
	}
	if (!seen.has(target.space.id)) {
		ids.push(target.space.id);
	}
	return ids;
}
