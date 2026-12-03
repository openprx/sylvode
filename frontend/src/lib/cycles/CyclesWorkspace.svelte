<svelte:options runes />

<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { locale, t } from 'svelte-i18n';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import { workspacesApi, type WorkspaceMember } from '#lib/api/workspaces.js';
	import { workflowsApi, type WorkflowStateDef } from '#lib/api/workflows.js';
	import { canManageSprints } from '#lib/sprints/rules.js';
	import { sprintProgressOf } from '#lib/sprints/issue-pages.js';
	import { authStore } from '#lib/stores/auth.js';
	import { toast } from '#lib/stores/toast.js';
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import IconButton from '#lib/ui/icon-button/IconButton.svelte';
	import Menu from '#lib/ui/menu/Menu.svelte';
	import MenuItem from '#lib/ui/menu/MenuItem.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import CycleDetail from './CycleDetail.svelte';
	import CycleEditDialog from './CycleEditDialog.svelte';
	import CycleCompleteDialog from './CycleCompleteDialog.svelte';
	import { cycleGroups, isOpen } from './page-state';
	import { data, assertSuccess } from './page-api';

	let { workspace, project }: { workspace: string; project: string } = $props();
	let sprints = $state<Sprint[]>([]),
		people = $state<WorkspaceMember[]>([]),
		workflow = $state<WorkflowStateDef[]>([]);
	let loading = $state(true),
		busy = $state(false),
		error = $state(''),
		menu = $state(false),
		anchor = $state<HTMLElement | null>(null);
	let editor = $state<{ mode: 'create' | 'edit' | 'replan'; source?: Sprint } | null>(null);
	let ending = $state<{ sprint: Sprint; status: 'completed' | 'cancelled' } | null>(null);
	let alive = true,
		read = 0;
	const groups = $derived(cycleGroups(sprints));
	const selectedId = $derived(page.url.searchParams.get('sprintId'));
	const cycle = $derived(
		sprints.find((s) => s.id === selectedId) ?? groups.flatMap((g) => g.cycles)[0]
	);
	const role = $derived(people.find((p) => p.user_id === $authStore.user?.id)?.role);
	const canManage = $derived(canManageSprints(role));
	const denied = $derived($t('cyclePage.adminOnly'));
	const route = '/(app)/workspace/[workspaceId]/projects/[projectId]/cycles';
	const params = $derived({ workspaceId: workspace, projectId: project });
	const cycleRoute = (id: string) => `${route}?sprintId=${encodeURIComponent(id)}` as const;
	function select(id: string) {
		if (alive) void goto(resolve(cycleRoute(id), params), { reset: false });
	}
	function range(s: Sprint, lang: string | null | undefined) {
		const format = new Intl.DateTimeFormat(lang ?? 'zh', {
			month: 'short',
			day: 'numeric',
			year: 'numeric',
			timeZone: 'UTC'
		});
		return (
			[s.start_date, s.end_date]
				.filter((day): day is string => !!day)
				.map((d) => format.format(new Date(d + 'T00:00:00Z')))
				.join(' – ') || $t('cycles.noDates')
		);
	}
	async function refresh() {
		const generation = ++read;
		try {
			const items = data(await sprintsApi.list(project)).items;
			if (alive && generation === read) sprints = items;
		} catch (e) {
			if (alive && generation === read) error = e instanceof Error ? e.message : String(e);
		}
	}
	async function load() {
		error = '';
		loading = true;
		try {
			const [members, states] = await Promise.all([
				workspacesApi.getMembers(workspace),
				workflowsApi.getEffectiveByProject(project),
				refresh()
			]);
			people = data(members).items;
			workflow = data(states)
				.states.slice()
				.sort((a, b) => a.position - b.position);
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		} finally {
			loading = false;
		}
	}
	onMount(() => {
		void load();
	});
	onDestroy(() => {
		alive = false;
	});
	async function saved(result: Sprint) {
		ending = null;
		editor = null;
		await refresh();
		select(result.id);
	}
	async function start(s: Sprint) {
		if (!canManage || busy) return;
		busy = true;
		try {
			data(await sprintsApi.update(s.id, { status: 'active' }));
			await refresh();
			toast.success($t('cycles.started'));
		} catch (e) {
			toast.error(e instanceof Error ? e.message : String(e));
		} finally {
			busy = false;
		}
	}
	async function remove(s: Sprint) {
		if (!canManage || busy || s.status !== 'planned') return;
		const values = { values: { name: s.name } };
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: $t('cycles.deleteTitle', values),
				body: $t('cycles.deleteBody'),
				confirmLabel: $t('cycles.deleteAction', values)
			}))
		)
			return;
		busy = true;
		try {
			assertSuccess(await sprintsApi.delete(s.id));
			await refresh();
			if (cycle) select(cycle.id);
			toast.success($t('cycles.deleteSuccess'));
		} catch (e) {
			toast.error(e instanceof Error ? e.message : String(e));
		} finally {
			busy = false;
		}
	}
	function primary(s: Sprint) {
		if ((isOpen(s) && !canManage) || busy) return;
		if (s.status === 'planned') void start(s);
		else if (s.status === 'active') ending = { sprint: s, status: 'completed' };
		else editor = { mode: 'replan', source: s };
	}
</script>

<div class="cycles-page">
	{#if loading}
		<PageHeader title={$t('cyclePage.title')} loading />
		<div class="grid gap-3 p-4">
			<Skeleton label={$t('cycles.loading')} height="3rem" /><Skeleton width="70%" /><Skeleton
				width="85%"
			/>
		</div>
	{:else if error}<StateBlock kind="loadFailed" message={error} action={{ run: load }} />
	{:else if !cycle}
		<PageHeader title={$t('cyclePage.title')} />
		<StateBlock
			kind="empty"
			title={$t('cyclePage.empty')}
			message={$t('cyclePage.emptyHint')}
			action={{
				label: $t('cyclePage.create'),
				primary: true,
				run: () => (editor = { mode: 'create' })
			}}
		/>
	{:else}
		<div class="workspace">
			<aside class="rail">
				<div class="mb-3 flex flex-wrap items-center justify-between gap-2">
					<h2 class="font-semibold">{$t('cyclePage.title')}</h2>
					<Button size="sm" onclick={() => (editor = { mode: 'create' })}
						>{$t('cyclePage.create')}</Button
					>
				</div>
				<div class="rail-groups">
					{#each groups as group (group.key)}
						{#if group.cycles.length}<section>
								<h3 class="mb-1 text-support font-medium text-fg-muted">
									{$t('cyclePage.' + group.key)}
								</h3>
								{#each group.cycles as s (s.id)}
									{@const progress = sprintProgressOf(s)}
									<a
										class="rail-row"
										aria-current={s.id === cycle.id ? 'page' : undefined}
										href={resolve(cycleRoute(s.id), params)}
										data-sveltekit-reset="false"
									>
										<span class="truncate font-medium" title={s.name}>{s.name}</span><span
											class="text-meta text-fg-muted">{range(s, $locale)}</span
										>
										<progress
											max="100"
											value={progress.percent}
											aria-label={$t('cycles.progressLabel', {
												values: { done: progress.done, total: progress.total }
											})}
										></progress>
									</a>
								{/each}
							</section>{/if}
					{/each}
				</div>
			</aside>
			<div class="detail min-w-0 px-4 pb-6">
				<PageHeader flush title={cycle.name} description={range(cycle, $locale)}>
					<span class="badge" data-status={cycle.status}>{$t('cycles.status.' + cycle.status)}</span
					>
					<Button
						variant="primary"
						disabled={(isOpen(cycle) && !canManage) || busy}
						disabledReason={isOpen(cycle) && !canManage ? denied : undefined}
						onclick={() => primary(cycle)}
						>{$t(
							cycle.status === 'active'
								? 'cyclePage.complete'
								: cycle.status === 'planned'
									? 'cycles.startSprint'
									: 'cyclePage.replan'
						)}</Button
					>
					<span bind:this={anchor}
						><IconButton
							icon={Ellipsis}
							label={$t('ui.pageHeader.more')}
							aria-expanded={menu}
							aria-haspopup="menu"
							onclick={() => (menu = !menu)}
						/></span
					>
				</PageHeader>
				<Menu
					open={menu}
					{anchor}
					label={$t('ui.pageHeader.more')}
					onclose={() => (menu = false)}
					placement="bottom-end"
				>
					<MenuItem onselect={() => (editor = { mode: 'edit', source: cycle })}
						>{$t('cyclePage.edit')}</MenuItem
					>
					{#if isOpen(cycle)}<MenuItem
							disabled={!canManage || busy}
							onselect={() => (ending = { sprint: cycle, status: 'cancelled' })}
							>{$t('cycles.cancelSprint')}{#if !canManage}
								· {denied}{/if}</MenuItem
						>{/if}
					{#if cycle.status === 'planned'}<MenuItem
							destructive
							disabled={!canManage || busy}
							onselect={() => remove(cycle)}
							>{$t('common.delete')}{#if !canManage}
								· {denied}{/if}</MenuItem
						>{/if}
				</Menu>
				{#key cycle.id + cycle.status + cycle.updated_at}<CycleDetail
						{cycle}
						{sprints}
						{workspace}
						{workflow}
						{people}
						onchange={refresh}
						onselect={select}
					/>{/key}
			</div>
		</div>
	{/if}
</div>
{#if editor}<CycleEditDialog
		{project}
		{sprints}
		mode={editor.mode}
		source={editor.source}
		onclose={() => (editor = null)}
		onsave={saved}
	/>{/if}
{#if ending}<CycleCompleteDialog
		sprint={ending.sprint}
		status={ending.status}
		{sprints}
		onclose={() => (ending = null)}
		oncomplete={saved}
	/>{/if}

<style>
	.workspace {
		display: grid;
		grid-template-columns: clamp(12rem, 22%, 18rem) minmax(0, 1fr);
		min-height: 100%;
	}
	.rail {
		padding: var(--rf-space-4);
		background: var(--rf-rail);
		border-right: 1px solid var(--rf-line);
	}
	.rail-groups {
		display: grid;
		gap: var(--rf-space-4);
		max-height: 76vh;
		overflow: auto;
	}
	.rail-row {
		display: grid;
		gap: var(--rf-space-1);
		padding: var(--rf-space-3);
		border-radius: var(--rf-radius-sm);
	}
	.rail-row:hover,
	.rail-row[aria-current='page'] {
		background: var(--rf-selected);
	}
	progress {
		width: 100%;
		height: 3px;
		accent-color: var(--rf-chart-1);
	}
	.badge {
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
		padding: var(--rf-space-1) var(--rf-space-2);
		font-size: var(--rf-size-meta);
		white-space: nowrap;
	}
	.badge[data-status='active'] {
		background: var(--rf-selected);
	}
	.badge[data-status='completed'] {
		background: var(--rf-success-bg);
	}
	@media (max-width: 767px) {
		.detail :global(.ui-page-header) {
			flex-wrap: wrap;
			height: auto;
			padding-block: var(--rf-space-4);
			gap: var(--rf-space-3);
		}
		.detail :global(.ui-page-header .lead) {
			flex-basis: 100%;
		}
		.detail :global(.ui-page-header .actions) {
			flex-wrap: wrap;
		}

		.workspace {
			grid-template-columns: minmax(0, 1fr);
		}
		.rail {
			border: 0;
			border-bottom: 1px solid var(--rf-line);
		}
		.rail-groups {
			grid-auto-flow: column;
			grid-auto-columns: minmax(10rem, 1fr);
			max-height: 13rem;
		}
	}
</style>
