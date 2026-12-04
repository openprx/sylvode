<script lang="ts">
	import { t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import {
		ArrowRight,
		CheckCircle2,
		Flag,
		Globe,
		Layers,
		Lock,
		Plus,
		Puzzle,
		Repeat,
		Search,
		Settings,
		ShieldAlert,
		SlidersHorizontal,
		Sparkles,
		TableProperties,
		Users,
		Workflow
	} from '@lucide/svelte';
	import EmptyState from '#lib/components/EmptyState.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import FlowSharedBlockList from '#lib/components/flow/FlowSharedBlockList.svelte';
	import KpiCard from '#lib/components/overview/KpiCard.svelte';
	import WorkloadList from '#lib/components/overview/WorkloadList.svelte';
	import PresetPickerModal from '#lib/spaces/PresetPickerModal.svelte';
	import SpaceDiyDrawer from '#lib/spaces/SpaceDiyDrawer.svelte';
	import { resolveSpaceIcon } from '#lib/spaces/icons.js';
	import { spacesStore } from '#lib/spaces/store.svelte.js';
	import {
		buildSpaceTree,
		getModuleMeta,
		getSpaceBreadcrumb,
		nodeKindDefaultIcon,
		REGION_OPTION_BY_CODE,
		resolveMountHref,
		resolveSpacePrimaryHref
	} from '#lib/spaces/tree.js';
	import type { MountResponse, SpaceResponse, UserNodeKind } from '#lib/api/spaces.js';
	import {
		overviewApi,
		type WorkspaceOverviewResponse,
		type WorkspaceProjectCard
	} from '#lib/api/overview.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import { timeAgo } from '#lib/utils/timeago.js';
	import { isWorkspaceAdminRole, rememberWorkspaceName } from '#lib/workspace/home.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));

	let view = $state<'loading' | 'ready' | 'not_found' | 'failed'>('loading');
	let overview = $state<WorkspaceOverviewResponse | null>(null);

	// Space grid filter & sort
	let searchQuery = $state('');
	let kindFilter = $state<'all' | UserNodeKind>('all');
	let sortBy = $state<'tree' | 'recent' | 'name'>('tree');

	// Unified Spaces CTAs: 1-click industry templates & Space DIY drawer
	let showPresetModal = $state(false);
	let showCreateDrawer = $state(false);

	let loadGen = 0;

	const spacesState = $derived(spacesStore.state(workspaceId));
	const allSpaces = $derived(spacesState.spaces);
	const allMounts = $derived(spacesState.mounts);
	const spaceTree = $derived(buildSpaceTree(allSpaces, allMounts));

	const enabledRootMounts = $derived(spaceTree.rootMounts.filter((mount) => mount.enabled));
	const activeMountsTotal = $derived(allMounts.filter((mount) => mount.enabled).length);

	const isAdmin = $derived(isWorkspaceAdminRole(overview?.role ?? null));

	const completionRate = $derived.by(() => {
		if (!overview || overview.kpi.issues_total === 0) return 0;
		return Math.round((overview.kpi.done_issues / overview.kpi.issues_total) * 100);
	});

	const overviewProjectsById = $derived(
		new Map<string, WorkspaceProjectCard>(
			(overview?.projects ?? []).map((project) => [project.id, project])
		)
	);

	const presentNodeKinds = $derived.by((): UserNodeKind[] => {
		const seen: UserNodeKind[] = [];
		for (const space of spaceTree.flatSpaces) {
			if (space.node_kind !== 'workspace_root' && !seen.includes(space.node_kind)) {
				seen.push(space.node_kind);
			}
		}
		return seen;
	});

	const filteredSpaces = $derived.by(() => {
		const q = searchQuery.trim().toLowerCase();
		let list = spaceTree.flatSpaces.filter((space) => {
			if (kindFilter !== 'all' && space.node_kind !== kindFilter) return false;
			if (!q) return true;
			if (space.name.toLowerCase().includes(q) || space.slug.toLowerCase().includes(q)) {
				return true;
			}
			const mounts = spaceTree.byId.get(space.id)?.mounts ?? [];
			return mounts.some(
				(mount) =>
					mount.enabled && $t(getModuleMeta(mount.module_kind).titleKey).toLowerCase().includes(q)
			);
		});

		if (sortBy === 'name') {
			list = [...list].sort((a, b) => a.name.localeCompare(b.name));
		} else if (sortBy === 'recent') {
			list = [...list].sort((a, b) => {
				const aTime = Date.parse(overviewProjectsById.get(a.id)?.updated_at ?? a.updated_at);
				const bTime = Date.parse(overviewProjectsById.get(b.id)?.updated_at ?? b.updated_at);
				return bTime - aTime;
			});
		}
		return list;
	});

	function regionLabelOf(code: string): string {
		const opt = REGION_OPTION_BY_CODE.get(code);
		return opt ? $t(opt.labelKey) : code.toUpperCase();
	}

	function enabledMountsOf(spaceId: string): MountResponse[] {
		return (spaceTree.byId.get(spaceId)?.mounts ?? []).filter((mount) => mount.enabled);
	}

	function childCountOf(spaceId: string): number {
		return spaceTree.byId.get(spaceId)?.children.length ?? 0;
	}

	function parentTrailOf(space: SpaceResponse): string | null {
		const crumbs = getSpaceBreadcrumb(space.id, spaceTree.byId);
		if (crumbs.length <= 1) return null;
		return crumbs
			.slice(0, -1)
			.map((crumb) => crumb.name)
			.join(' / ');
	}

	function openSpace(space: SpaceResponse) {
		const href = resolveSpacePrimaryHref(workspaceId, space, enabledMountsOf(space.id));
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- resolved by resolveSpacePrimaryHref
		void goto(href);
	}

	function configureSpaceHref(spaceId: string): string {
		const base = resolve('/(app)/workspace/[workspaceId]/spaces', { workspaceId });
		return `${base}?space=${encodeURIComponent(spaceId)}`;
	}

	async function load(ws = workspaceId, forceSpaces = false) {
		const gen = ++loadGen;
		if (!overview || overview.workspace.id !== ws) {
			view = 'loading';
		}

		const [res] = await Promise.all([
			overviewApi.getWorkspaceOverview(ws),
			spacesStore.load(ws, forceSpaces)
		]);
		if (gen !== loadGen) return;

		if (res.code !== 0 || !res.data) {
			if (
				res.code === 403 ||
				res.code === 404 ||
				res.error_code === 'forbidden' ||
				res.error_code === 'not_found'
			) {
				view = 'not_found';
			} else {
				view = 'failed';
			}
			return;
		}

		overview = res.data;
		rememberWorkspaceName(ws, res.data.workspace.name);
		view = 'ready';

		if (page.url.searchParams.get('create') === '1') {
			showCreateDrawer = true;
		}
	}

	$effect(() => {
		const ws = workspaceId;
		if (!ws) return;
		kindFilter = 'all';
		searchQuery = '';
		void load(ws, false);
	});
</script>

<div class="mx-auto max-w-7xl space-y-6">
	{#if view === 'loading'}
		<div class="space-y-4" role="status" aria-live="polite">
			<div class="h-14 animate-pulse rounded-card border border-line bg-raised"></div>
			<div class="grid grid-cols-2 gap-3 lg:grid-cols-6">
				{#each [1, 2, 3, 4, 5, 6] as idx (idx)}
					<div class="h-24 animate-pulse rounded-card border border-line bg-raised"></div>
				{/each}
			</div>
			<div class="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
				{#each [1, 2, 3] as idx (idx)}
					<div class="h-52 animate-pulse rounded-card border border-line bg-raised"></div>
				{/each}
			</div>
		</div>
	{:else if view === 'not_found'}
		<div data-testid="workspace-home-not-found" role="alert" class="space-y-4">
			<EmptyState
				icon="office"
				title={$t('workspace.home.notFoundTitle')}
				description={$t('workspace.home.notFoundBody')}
			>
				{#snippet action()}
					<a
						href={resolve('/(app)/workspace')}
						class="inline-flex min-h-11 items-center rounded-control border border-line px-4 text-support font-medium text-fg hover:bg-surface"
					>
						{$t('workspace.home.backToList')}
					</a>
					<Button variant="secondary" onclick={() => void load(workspaceId, true)}>
						{$t('common.retry')}
					</Button>
				{/snippet}
			</EmptyState>
		</div>
	{:else if view === 'failed'}
		<div
			class="flex flex-col gap-3 rounded-card border bg-danger-soft p-6 text-danger"
			role="alert"
		>
			<p>{$t('workspace.home.loadFailed')}</p>
			<Button variant="secondary" onclick={() => void load(workspaceId, true)}>
				{$t('common.retry')}
			</Button>
		</div>
	{:else if overview}
		{@const ws = overview.workspace}
		{@const kpi = overview.kpi}

		<!-- Unified Workspace Header -->
		<header
			class="flex flex-col gap-4 border-b border-line pb-5 lg:flex-row lg:items-center lg:justify-between"
		>
			<div class="flex min-w-0 items-center gap-3.5">
				<div
					class="flex h-12 w-12 shrink-0 items-center justify-center rounded-card bg-avatar text-title font-semibold text-on-avatar"
				>
					{ws.name.charAt(0).toUpperCase()}
				</div>
				<div class="min-w-0">
					<div class="flex flex-wrap items-center gap-2.5">
						<h1 class="truncate text-page font-semibold text-fg" data-testid="workspace-home-name">
							{ws.name}
						</h1>
						<span
							class="rounded-full border border-line bg-surface px-2.5 py-0.5 text-caption font-medium text-fg-muted"
							data-testid="workspace-home-role"
						>
							{$t(`roles.${overview.role}`)}
						</span>
					</div>
					<p class="mt-0.5 text-support text-fg-muted">
						{$t('overview.workspaceWorkbenchSubtitle')}
					</p>
				</div>
			</div>

			<div class="flex flex-wrap items-center gap-2">
				{#if overview.flow_enabled}
					<a
						href={resolve('/(app)/workspace/[workspaceId]/flow', { workspaceId })}
						class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
					>
						<Workflow class="h-4 w-4 text-fg-muted" aria-hidden={true} />
						{$t('overview.openFlow')}
					</a>
				{:else if isAdmin}
					<a
						href={resolve('/(app)/workspace/[workspaceId]/settings/flow', { workspaceId })}
						class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg-muted motion-safe:transition-colors hover:border-line-strong hover:text-fg"
					>
						<Workflow class="h-4 w-4" aria-hidden={true} />
						{$t('workspace.home.flowEnable')}
					</a>
				{/if}

				<a
					href={resolve('/(app)/workspace/[workspaceId]/milestones', { workspaceId })}
					class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
				>
					<Flag class="h-4 w-4 text-fg-muted" aria-hidden={true} />
					{$t('overview.openMilestones')}
				</a>

				<a
					href={resolve('/(app)/workspace/[workspaceId]/market', { workspaceId })}
					class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
				>
					<Puzzle class="h-4 w-4 text-fg-muted" aria-hidden={true} />
					{$t('overview.openMarket')}
				</a>

				{#if isAdmin}
					<a
						href={resolve('/(app)/workspace/[workspaceId]/settings', { workspaceId })}
						class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
					>
						<Settings class="h-4 w-4 text-fg-muted" aria-hidden={true} />
						{$t('overview.openSettings')}
					</a>
				{/if}

				<a
					href={resolve('/(app)/workspace/[workspaceId]/spaces', { workspaceId })}
					class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
					data-testid="workspace-home-spaces-link"
				>
					<Layers class="h-4 w-4 text-fg-muted" aria-hidden={true} />
					{$t('spaces.home.manageSpaces')}
				</a>

				<Button
					variant="secondary"
					onclick={() => (showPresetModal = true)}
					data-testid="workspace-home-preset-btn"
				>
					<Sparkles class="h-4 w-4" aria-hidden={true} />
					{$t('spaces.applyPreset')}
				</Button>

				<Button
					variant="primary"
					onclick={() => (showCreateDrawer = true)}
					data-testid="workspace-home-create-space-btn"
				>
					<Plus class="h-4 w-4" aria-hidden={true} />
					{$t('spaces.newSpace')}
				</Button>
			</div>
		</header>

		<!-- 6-Dimension Workspace Health KPI Strip -->
		<section
			class="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6"
			aria-label={$t('overview.workspaceKpiLabel')}
		>
			<KpiCard
				label={$t('spaces.home.kpiSpaces')}
				value={spaceTree.flatSpaces.length}
				sub={$t('spaces.home.kpiSpacesSub', {
					values: { mounts: activeMountsTotal }
				})}
				icon={Layers}
				href={resolve('/(app)/workspace/[workspaceId]/spaces', { workspaceId })}
			/>
			<KpiCard
				label={$t('overview.kpiIssuesOpen')}
				value={kpi.open_issues}
				sub={$t('overview.kpiCompletion', { values: { rate: completionRate } })}
				tone={kpi.overdue > 0 ? 'warning' : 'neutral'}
				icon={CheckCircle2}
			/>
			<KpiCard
				label={$t('overview.kpiActiveSprints')}
				value={kpi.active_sprints + kpi.active_milestones}
				sub={$t('overview.kpiActiveSprintsSub', {
					values: { sprints: kpi.active_sprints, milestones: kpi.active_milestones }
				})}
				icon={Repeat}
				href={resolve('/(app)/workspace/[workspaceId]/milestones', { workspaceId })}
			/>
			<KpiCard
				label={$t('overview.kpiFormsRecords')}
				value={kpi.records_total}
				sub={$t('uxP4.overview.kpiFormsRecordsSub', {
					values: { forms: kpi.forms_total, recent: kpi.records_last_7d }
				})}
				icon={TableProperties}
			/>
			<KpiCard
				label={$t('overview.kpiTeamBots')}
				value={kpi.human_members + kpi.bot_members}
				sub={kpi.running_ai_tasks > 0
					? $t('overview.kpiRunningTasks', { values: { count: kpi.running_ai_tasks } })
					: $t('uxP4.overview.kpiTeamBotsSub', {
							values: { humans: kpi.human_members, bots: kpi.bot_members }
						})}
				icon={Users}
				href={isAdmin
					? resolve('/(app)/workspace/[workspaceId]/members', { workspaceId })
					: undefined}
			/>
			<KpiCard
				label={$t('overview.kpiApprovalsAlerts')}
				value={kpi.pending_drafts + kpi.open_alerts}
				sub={kpi.pending_drafts + kpi.open_alerts === 0
					? $t('overview.kpiAllClear')
					: $t('overview.kpiApprovalsAlertsSub', {
							values: { drafts: kpi.pending_drafts, alerts: kpi.open_alerts }
						})}
				tone={kpi.open_alerts > 0 ? 'danger' : kpi.pending_drafts > 0 ? 'warning' : 'neutral'}
				icon={ShieldAlert}
				href={isAdmin
					? resolve('/(app)/workspace/[workspaceId]/settings/drafts', { workspaceId })
					: undefined}
			/>
		</section>

		<!-- Solo / 0-Project Direct Workbench Mounts (if any) -->
		{#if spaceTree.systemRoot && enabledRootMounts.length > 0}
			<section
				class="rounded-card border border-line bg-raised p-4"
				data-testid="workspace-home-direct-workbench"
			>
				<div class="mb-3 flex flex-wrap items-center justify-between gap-2">
					<div class="flex items-center gap-2">
						<Sparkles class="h-4 w-4 text-primary" aria-hidden={true} />
						<h2 class="text-label font-semibold text-fg">{$t('spaces.directWorkbench')}</h2>
						<span class="text-caption text-fg-muted">{$t('spaces.directWorkbenchHint')}</span>
					</div>
					<!-- eslint-disable svelte/no-navigation-without-resolve -- configureSpaceHref uses resolve() -->
					<a
						href={configureSpaceHref(spaceTree.systemRoot.id)}
						class="inline-flex items-center gap-1 text-caption font-medium text-fg-muted hover:text-fg"
					>
						<SlidersHorizontal class="h-3.5 w-3.5" aria-hidden={true} />
						{$t('spaces.home.configureSpace')}
					</a>
					<!-- eslint-enable svelte/no-navigation-without-resolve -->
				</div>
				<div class="flex flex-wrap items-center gap-2">
					{#each enabledRootMounts as mount (mount.id)}
						{@const meta = getModuleMeta(mount.module_kind)}
						{@const ModIcon = resolveSpaceIcon(meta.icon)}
						{@const href = resolveMountHref(workspaceId, spaceTree.systemRoot, mount)}
						<!-- eslint-disable svelte/no-navigation-without-resolve -- resolved by resolveMountHref -->
						<a
							{href}
							class="inline-flex items-center gap-1.5 rounded-control border border-line bg-surface px-3 py-1.5 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-raised"
						>
							<ModIcon size={14} class="text-fg-muted" aria-hidden="true" />
							<span>{$t(meta.titleKey)}</span>
							<ArrowRight class="h-3 w-3 text-fg-muted" aria-hidden={true} />
						</a>
						<!-- eslint-enable svelte/no-navigation-without-resolve -->
					{/each}
				</div>
			</section>
		{/if}

		<!-- Unified Spaces Matrix -->
		<section class="space-y-4" data-testid="workspace-home-spaces">
			<div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
				<div class="flex flex-wrap items-center gap-2">
					<h2 class="text-subhead font-semibold text-fg">
						{$t('spaces.title')}
						<span class="ml-1 text-support font-normal text-fg-muted">
							({filteredSpaces.length})
						</span>
					</h2>
					{#if presentNodeKinds.length > 1}
						<div class="ml-1 flex flex-wrap items-center gap-1 rounded-control bg-surface p-0.5">
							<button
								type="button"
								onclick={() => (kindFilter = 'all')}
								class="rounded-control px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {kindFilter ===
								'all'
									? 'bg-raised text-fg shadow-xs'
									: 'text-fg-muted hover:text-fg'}"
							>
								{$t('overview.filterAllProjects')}
							</button>
							{#each presentNodeKinds as kind (kind)}
								<button
									type="button"
									onclick={() => (kindFilter = kind)}
									class="rounded-control px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {kindFilter ===
									kind
										? 'bg-raised text-fg shadow-xs'
										: 'text-fg-muted hover:text-fg'}"
								>
									{$t(`spaces.nodeKinds.${kind}`)}
								</button>
							{/each}
						</div>
					{/if}
				</div>

				<div class="flex flex-wrap items-center gap-2">
					<div class="relative flex-1 sm:w-64 sm:flex-none">
						<Search
							class="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-muted"
							aria-hidden={true}
						/>
						<input
							type="search"
							placeholder={$t('spaces.home.searchPlaceholder')}
							bind:value={searchQuery}
							class="w-full rounded-control border border-input bg-field py-1.5 pl-8 pr-3 text-meta text-fg placeholder:text-fg-muted"
						/>
					</div>
					<select
						aria-label={$t('overview.sortRecent')}
						bind:value={sortBy}
						class="rounded-control border border-input bg-field py-1.5 pl-2.5 pr-7 text-meta text-fg"
					>
						<option value="tree">{$t('spaces.home.sortTree')}</option>
						<option value="recent">{$t('overview.sortRecent')}</option>
						<option value="name">{$t('overview.sortName')}</option>
					</select>
				</div>
			</div>

			{#if spaceTree.flatSpaces.length === 0 && enabledRootMounts.length === 0}
				<div data-testid="workspace-home-empty">
					<EmptyState
						icon="box"
						title={$t('spaces.treeEmptyTitle')}
						description={$t('spaces.treeEmptyBody')}
					>
						{#snippet action()}
							<Button variant="primary" onclick={() => (showPresetModal = true)}>
								<Sparkles class="h-4 w-4" aria-hidden={true} />
								{$t('spaces.applyPreset')}
							</Button>
							<Button variant="secondary" onclick={() => (showCreateDrawer = true)}>
								<Plus class="h-4 w-4" aria-hidden={true} />
								{$t('spaces.newSpace')}
							</Button>
						{/snippet}
					</EmptyState>
				</div>
			{:else if filteredSpaces.length === 0 && spaceTree.flatSpaces.length > 0}
				<EmptyState
					icon="search"
					title={$t('spaces.home.noMatchesTitle')}
					description={$t('spaces.home.noMatchesDesc')}
				/>
			{:else if filteredSpaces.length > 0}
				<div class="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
					{#each filteredSpaces as space (space.id)}
						{@const SpaceIcon = resolveSpaceIcon(
							space.icon || nodeKindDefaultIcon(space.node_kind)
						)}
						{@const mounts = enabledMountsOf(space.id)}
						{@const childrenCount = childCountOf(space.id)}
						{@const trail = parentTrailOf(space)}
						{@const stats = overviewProjectsById.get(space.id)}
						<!-- svelte-ignore a11y_no_noninteractive_element_to_interactive_role -->
						<article
							role="button"
							tabindex="0"
							data-testid={`workspace-space-card-${space.id}`}
							onclick={() => openSpace(space)}
							onkeydown={(e) => {
								if (e.key === 'Enter' || e.key === ' ') {
									e.preventDefault();
									openSpace(space);
								}
							}}
							class="group relative flex cursor-pointer flex-col justify-between gap-4 rounded-card border border-line bg-raised p-5 text-left motion-safe:transition-all hover:-translate-y-0.5 hover:border-line-strong hover:bg-surface/35"
						>
							<div class="space-y-3">
								<div class="flex items-start justify-between gap-2">
									<div class="flex min-w-0 items-start gap-3">
										<span
											class="flex h-10 w-10 shrink-0 items-center justify-center rounded-control bg-surface text-fg"
										>
											<SpaceIcon size={18} aria-hidden="true" />
										</span>
										<div class="min-w-0">
											{#if trail}
												<p class="truncate text-caption text-fg-muted">{trail}</p>
											{/if}
											<h3 class="truncate text-subhead font-semibold text-fg">
												{space.name}
											</h3>
										</div>
									</div>

									<!-- eslint-disable svelte/no-navigation-without-resolve -- configureSpaceHref uses resolve() -->
									<a
										href={configureSpaceHref(space.id)}
										onclick={(e) => e.stopPropagation()}
										aria-label={$t('spaces.home.configureSpace')}
										title={$t('spaces.home.configureSpace')}
										class="shrink-0 rounded-control p-1.5 text-fg-muted motion-safe:transition-colors hover:bg-surface hover:text-fg"
									>
										<SlidersHorizontal class="h-4 w-4" aria-hidden={true} />
									</a>
									<!-- eslint-enable svelte/no-navigation-without-resolve -->
								</div>

								<!-- Node Kind + Region + Access Badges -->
								<div class="flex flex-wrap items-center gap-1.5">
									<StatusChip tone="neutral">
										{$t(`spaces.nodeKinds.${space.node_kind}`)}
									</StatusChip>
									<StatusChip tone="neutral">
										<Globe class="mr-1 inline h-3 w-3" aria-hidden={true} />
										{regionLabelOf(space.region_code)}
									</StatusChip>
									{#if !space.inherit_acl}
										<StatusChip tone="warning">
											<Lock class="mr-1 inline h-3 w-3" aria-hidden={true} />
											{$t('spaces.badges.aclIsolated')}
										</StatusChip>
									{/if}
								</div>

								<!-- Mounted Module Chips -->
								<div class="flex flex-wrap items-center gap-1.5">
									{#if mounts.length === 0}
										<span class="text-caption text-fg-muted">{$t('spaces.home.noMountsHint')}</span>
									{:else}
										{#each mounts as mount (mount.id)}
											{@const meta = getModuleMeta(mount.module_kind)}
											{@const ModIcon = resolveSpaceIcon(meta.icon)}
											{@const href = resolveMountHref(workspaceId, space, mount)}
											<!-- eslint-disable svelte/no-navigation-without-resolve -- resolved by resolveMountHref -->
											<a
												{href}
												onclick={(e) => e.stopPropagation()}
												class="inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2 py-0.5 text-caption font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-raised"
											>
												<ModIcon size={12} class="text-fg-muted" aria-hidden="true" />
												<span>{$t(meta.titleKey)}</span>
											</a>
											<!-- eslint-enable svelte/no-navigation-without-resolve -->
										{/each}
									{/if}
								</div>
							</div>

							<!-- Footer: Sub-space count + shadow metrics + last active -->
							<div
								class="flex items-center justify-between gap-2 border-t border-line pt-3 text-caption text-fg-muted"
							>
								<div class="flex flex-wrap items-center gap-2">
									{#if childrenCount > 0}
										<span>
											{$t('spaces.home.childCount', { values: { count: childrenCount } })}
										</span>
									{/if}
									{#if stats && stats.form_count > 0}
										<span>{$t('overview.quickForms')} · {stats.form_count}</span>
									{/if}
									{#if stats && stats.urgent_issues > 0}
										<span class="font-medium text-danger">
											{$t('overview.workspaceUrgent', {
												values: { count: stats.urgent_issues }
											})}
										</span>
									{/if}
									{#if stats && stats.open_alerts > 0}
										<span class="font-medium text-danger">
											{$t('overview.workspaceAlerts', { values: { count: stats.open_alerts } })}
										</span>
									{/if}
								</div>
								<span class="shrink-0">
									{timeAgo(stats?.updated_at ?? space.updated_at)}
								</span>
							</div>
						</article>
					{/each}
				</div>
			{/if}
		</section>

		<!-- Bottom Row: Team & Agent Workload + Quick Admin Links -->
		{#if overview.workload.length > 0 || isAdmin}
			<div class="grid grid-cols-1 gap-6 lg:grid-cols-3">
				<section class="rounded-card border border-line bg-raised p-5 lg:col-span-2">
					<h2 class="mb-4 text-subhead font-semibold text-fg">{$t('overview.teamWorkload')}</h2>
					<WorkloadList items={overview.workload} />
				</section>

				{#if isAdmin}
					<section
						class="space-y-3 rounded-card border border-line bg-raised p-5"
						data-testid="workspace-home-admin"
					>
						<h2 class="text-subhead font-semibold text-fg">{$t('workspace.home.adminTitle')}</h2>
						<div class="grid grid-cols-1 gap-2">
							<a
								href={resolve('/(app)/workspace/[workspaceId]/members', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('overview.openMembers')}</span>
								<span class="text-caption text-fg-muted">{kpi.human_members + kpi.bot_members}</span
								>
							</a>
							<a
								href={resolve('/(app)/workspace/[workspaceId]/settings/drafts', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('overview.openDrafts')}</span>
								{#if kpi.pending_drafts > 0}
									<span
										class="rounded-full bg-warning-soft px-2 py-0.5 text-caption font-semibold text-warning"
									>
										{kpi.pending_drafts}
									</span>
								{:else}
									<span class="text-caption text-fg-muted">0</span>
								{/if}
							</a>
							<a
								href={resolve('/(app)/workspace/[workspaceId]/webhooks', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('nav.webhook')}</span>
							</a>
							<a
								href={resolve('/(app)/workspace/[workspaceId]/workflows', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('shell.sections.workflows')}</span>
							</a>
						</div>
					</section>
				{/if}
			</div>
		{/if}

		<FlowSharedBlockList {workspaceId} canManageTarget={isAdmin} />
	{/if}
</div>

<PresetPickerModal
	open={showPresetModal}
	{workspaceId}
	onclose={() => (showPresetModal = false)}
	onapplied={async () => {
		await load(workspaceId, false);
	}}
/>

<SpaceDiyDrawer
	open={showCreateDrawer}
	mode="create"
	{workspaceId}
	spaces={allSpaces}
	onclose={() => (showCreateDrawer = false)}
	onsaved={async () => {
		await load(workspaceId, false);
	}}
/>
