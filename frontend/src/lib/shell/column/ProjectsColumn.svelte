<script lang="ts">
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import { untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import { projectDiscovery } from '#lib/plugins/contributions.js';
	import { spacesStore as appSpacesStore, type SpacesStoreLike } from '#lib/spaces/store.svelte.js';
	import { buildSpaceTree } from '#lib/spaces/tree.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import { PERSONAL_SCOPE, type ScopeKey } from '../destinations';
	import type { RouteContext } from '../route-map';
	import type { Shortcut } from '../shortcuts.svelte';
	import type { ShellState } from '../shell-state.svelte';
	import { appsOf } from './apps-count';
	import type { ColumnData } from './column-data.svelte';
	import {
		formsGroupToExpand,
		milestonesRow,
		shouldRefreshProjects,
		workspaceChoiceRows,
		type Translate
	} from './lists';
	import NavList from './NavList.svelte';
	import { emptyIdSet, selectedRowId, toggledIds, unionIds, type NavRow } from './rows';
	import SkeletonRows from './SkeletonRows.svelte';
	import { buildRootMountRows, buildSpaceBranch, spaceAncestryIds } from './spaces-nav';
	import type { RouteUrl } from './types';

	interface Props {
		shell: ShellState;
		scope: ScopeKey;
		url: RouteUrl;
		ctx: RouteContext;
		data: ColumnData;
		onfollow?: (row?: NavRow) => void;
		/** Shared spaces store; the app singleton by default. */
		spacesStore?: SpacesStoreLike;
		onpin?: (shortcut: Shortcut) => void;
	}
	let {
		shell,
		scope,
		url,
		ctx,
		data,
		onfollow,
		onpin,
		spacesStore = appSpacesStore
	}: Props = $props();

	const tr: Translate = (key, values) => $t(key, values ? { values } : undefined);
	const personal = $derived(scope === PERSONAL_SCOPE);

	// --- workspace scope (100% sv_spaces + sv_mounts driven) ---
	const spacesState = $derived(personal ? null : spacesStore.state(scope));
	const spaceTree = $derived(
		spacesState ? buildSpaceTree(spacesState.spaces, spacesState.mounts) : buildSpaceTree([], [])
	);

	/** Forms & apps sub-groups that are open; memory only (space expansion survives reload). */
	let openGroups = $state.raw<ReadonlySet<string>>(emptyIdSet());
	const expanded = $derived(unionIds(shell.expandedProjects(scope), openGroups));

	const currentSpaceId = $derived.by(() => {
		if (personal || ctx.workspaceId !== scope) return null;
		if (ctx.projectId) return ctx.projectId;
		return new URLSearchParams(url.search).get('space');
	});

	const navInput = $derived({
		workspaceId: scope,
		expanded,
		currentSpaceId,
		data,
		tr
	});

	const rootMountView = $derived(
		personal
			? { rows: [], formsLoadProjectIds: [], appsProjectIds: [], openFormsGroups: [] }
			: buildRootMountRows(spaceTree.systemRoot, spaceTree.rootMounts, navInput)
	);

	const branches = $derived(
		personal ? [] : spaceTree.roots.map((rootNode) => buildSpaceBranch(rootNode, navInput))
	);
	const allBranchRows = $derived(branches.flatMap((b) => b.rows));

	// --- personal scope ---
	const workspaceRows = $derived(workspaceChoiceRows(data.workspaces.items));

	// Top row in workspace scope: All spaces · Assembler; Milestones sits below the tree.
	const allSpacesNav = $derived<NavRow | null>(
		personal
			? null
			: {
					id: `spaces-assembler:${scope}`,
					label: tr('shell.column.projects.allSpaces'),
					href: `/workspace/${encodeURIComponent(scope)}/spaces`,
					glyph: 'layers',
					level: 0,
					parentId: null,
					attrs: {
						'data-nav-spaces-assembler': scope,
						'data-testid': 'nav-spaces-assembler'
					}
				}
	);
	const milestonesNav = $derived(personal ? null : milestonesRow(scope, tr));

	const selectedId = $derived(
		selectedRowId(
			personal
				? workspaceRows
				: [
						...(allSpacesNav ? [allSpacesNav] : []),
						...rootMountView.rows,
						...allBranchRows,
						...(milestonesNav ? [milestonesNav] : [])
					],
			url
		)
	);

	function toggle(id: string, open: boolean) {
		if (spaceTree.byId.has(id)) {
			shell.setProjectExpanded(scope, id, open);
			return;
		}
		openGroups = toggledIds(openGroups, id, open);
	}

	function pin(row: NavRow) {
		if (row.pin) onpin?.(row.pin);
	}

	function follow(row?: NavRow) {
		const workspaceId = row?.attrs?.['data-workspace-id'];
		if (personal && workspaceId) shell.setScope(workspaceId);
		const spaceHeadId = row?.attrs?.['data-space-head'];
		if (!personal && spaceHeadId && !shell.isProjectExpanded(scope, spaceHeadId)) {
			shell.setProjectExpanded(scope, spaceHeadId, true);
		}
		onfollow?.(row);
	}

	// Load the workspace's spaces + mounts when entering or switching workspace scope.
	$effect(() => {
		if (personal || !scope) return;
		void spacesStore.load(scope);
	});

	// Auto-expand the route's space (and its ancestor chain) once per navigation, so manual
	// collapse stays put until the user navigates elsewhere.
	$effect(() => {
		const key = `${scope}|${url.pathname}${url.search}|${spaceTree.byId.size}`;
		void key;
		untrack(() => {
			if (personal || ctx.workspaceId !== scope) return;
			const targetId = ctx.projectId ?? new URLSearchParams(url.search).get('space');
			if (targetId) {
				const chain = spaceAncestryIds(targetId, spaceTree.byId);
				const idsToOpen = chain.length > 0 ? chain : ctx.projectId ? [ctx.projectId] : [];
				for (const id of idsToOpen) {
					if (!shell.isProjectExpanded(scope, id)) shell.setProjectExpanded(scope, id, true);
				}
			}
			const formsProject = formsGroupToExpand(ctx);
			if (formsProject && !openGroups.has(`forms:${formsProject}`)) {
				openGroups = toggledIds(openGroups, `forms:${formsProject}`, true);
			}
		});
	});

	// Forms of each expanded space that mounts `forms` load on first expansion; landing on the
	// forms list reloads them so newly created or deleted forms show up immediately.
	const formsLoadKey = $derived(
		[
			...new Set([
				...rootMountView.formsLoadProjectIds,
				...branches.flatMap((b) => b.formsLoadProjectIds)
			])
		].join('\n')
	);
	$effect(() => {
		for (const id of formsLoadKey ? formsLoadKey.split('\n') : []) {
			void data.loadForms(id);
		}
	});
	$effect(() => {
		const key = `${url.pathname}${url.search}`;
		void key;
		untrack(() => {
			if (
				ctx.projectId &&
				ctx.workspaceId === scope &&
				!ctx.formId &&
				url.pathname.endsWith('/forms')
			) {
				const status = data.formsOf(ctx.projectId).status;
				if (status !== 'loading' && status !== 'ready') {
					void data.loadForms(ctx.projectId);
				}
			}
		});
	});

	// Retain app discovery only for expanded/current spaces that mount `installation`.
	const openAppsKey = $derived(
		[
			...new Set([...rootMountView.appsProjectIds, ...branches.flatMap((b) => b.appsProjectIds)])
		].join('\n')
	);
	$effect(() => {
		const stops = (openAppsKey ? openAppsKey.split('\n') : []).map((id) => {
			const discovery = projectDiscovery(id);
			const stop = discovery.subscribe((state) => untrack(() => data.setApps(id, appsOf(state))));
			const release = discovery.retain();
			return () => {
				stop();
				release();
			};
		});
		return () => stops.forEach((stop) => stop());
	});

	// Refresh spaces when the window regains focus (at most once per minute).
	let lastRefresh: number | null = null;
	function refresh() {
		lastRefresh = Date.now();
		void spacesStore.refresh(scope);
	}
	function onWindowFocus() {
		if (!personal && shouldRefreshProjects(Date.now(), lastRefresh)) refresh();
	}
</script>

<svelte:window onfocus={onWindowFocus} />

{#if allSpacesNav}
	<div class="workspace-home-link" data-nav-section="spaces-assembler">
		<NavList rows={[allSpacesNav]} {selectedId} onfollow={follow} />
	</div>
{/if}
{#if personal}
	<p class="caption">{$t('shell.column.projects.personalCaption')}</p>
	{#if data.workspaces.status === 'idle' || data.workspaces.status === 'loading'}
		<SkeletonRows thing={$t('shell.column.things.workspaces')} />
	{:else if data.workspaces.status === 'error' || data.workspaces.status === 'forbidden'}
		<StateBlock
			kind={data.workspaces.status === 'forbidden' ? 'forbidden' : 'loadFailed'}
			thing={$t('shell.column.things.workspaces')}
			action={{ run: () => void data.loadWorkspaces(true) }}
		/>
	{:else if workspaceRows.length === 0}
		<StateBlock kind="empty" thing={$t('shell.column.things.workspaces')} />
	{:else}
		<NavList rows={workspaceRows} {selectedId} onfollow={follow} />
	{/if}
{:else if !spacesState || ((spacesState.status === 'idle' || spacesState.status === 'loading') && spacesState.spaces.length === 0)}
	<SkeletonRows thing={$t('shell.column.things.projects')} />
{:else if (spacesState.status === 'error' || spacesState.status === 'forbidden') && spacesState.spaces.length === 0}
	<StateBlock
		kind={spacesState.status === 'forbidden' ? 'forbidden' : 'loadFailed'}
		thing={$t('shell.column.things.projects')}
		action={{ run: () => void spacesStore.refresh(scope) }}
	/>
{:else if branches.length === 0 && rootMountView.rows.length === 0}
	<div class="empty-spaces" data-kind="empty" data-testid="spaces-column-empty">
		<p class="empty-title">{$t('shell.column.projects.emptyTitle')}</p>
		<!-- eslint-disable svelte/no-navigation-without-resolve -- workspace spaces URL -->
		<a
			href={`/workspace/${encodeURIComponent(scope)}/spaces`}
			class="empty-cta"
			onclick={() => follow()}
		>
			<Sparkles size={14} aria-hidden="true" />
			<span>{$t('shell.column.projects.emptyAction')}</span>
		</a>
		<!-- eslint-enable svelte/no-navigation-without-resolve -->
	</div>
{:else}
	{#if rootMountView.rows.length > 0}
		<div class="root-mounts" data-nav-section="direct-workbench">
			<p class="caption">{$t('shell.column.projects.directWorkbench')}</p>
			<NavList
				rows={rootMountView.rows}
				{selectedId}
				ontoggle={toggle}
				onpin={pin}
				onfollow={follow}
			/>
		</div>
	{/if}
	<div class="branches">
		{#each branches as branch (branch.space.id)}
			<div class="branch" data-project-branch={branch.space.id} data-space-branch={branch.space.id}>
				<NavList
					rows={[branch.head]}
					{selectedId}
					ontoggle={toggle}
					onpin={pin}
					onfollow={follow}
				/>
				{#if branch.open}
					{#if branch.current}
						<nav aria-label={$t('shell.column.projects.current')}>
							<NavList
								rows={branch.children}
								{selectedId}
								ontoggle={toggle}
								onpin={pin}
								onfollow={follow}
							/>
						</nav>
					{:else}
						<NavList
							rows={branch.children}
							{selectedId}
							ontoggle={toggle}
							onpin={pin}
							onfollow={follow}
						/>
					{/if}
					{#each branch.openFormsGroups as group (group.rowId)}
						{#if group.forms.status === 'loading'}
							<SkeletonRows thing={$t('shell.column.things.forms')} count={2} />
						{:else if group.forms.status === 'error' || group.forms.status === 'forbidden'}
							<StateBlock
								kind={group.forms.status === 'forbidden' ? 'forbidden' : 'loadFailed'}
								thing={$t('shell.column.things.forms')}
								action={{ run: () => void data.loadForms(group.projectId, true) }}
							/>
						{/if}
					{/each}
				{/if}
			</div>
		{/each}
	</div>
{/if}
{#if milestonesNav}
	<div class="milestones" data-nav-section="milestones">
		<NavList rows={[milestonesNav]} {selectedId} onfollow={follow} />
	</div>
{/if}

<style>
	.milestones {
		margin-top: var(--rf-space-2);
	}
	.workspace-home-link {
		margin-bottom: var(--rf-space-2);
		padding-bottom: var(--rf-space-2);
		border-bottom: var(--rf-border-width) solid var(--rf-line);
	}
	.root-mounts {
		margin-bottom: var(--rf-space-2);
		padding-bottom: var(--rf-space-2);
		border-bottom: var(--rf-border-width) solid var(--rf-line);
	}
	.branches {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.branch {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-1);
	}
	.caption {
		margin: 0;
		padding: var(--rf-space-4) var(--rf-space-4) var(--rf-space-2);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		font-weight: var(--rf-weight-medium);
	}
	.empty-spaces {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		padding: var(--rf-space-4);
		border: var(--rf-border-width) dashed var(--rf-line);
		border-radius: var(--rf-radius-sm);
	}
	.empty-title {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
	}
	.empty-cta {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		padding: var(--rf-space-2) var(--rf-space-3);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-selected);
		color: var(--rf-text);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		font-weight: var(--rf-weight-medium);
		text-decoration: none;
	}
	.empty-cta:hover {
		background: var(--rf-hover-nav);
	}
</style>
