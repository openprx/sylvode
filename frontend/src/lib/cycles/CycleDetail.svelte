<svelte:options runes />

<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import { t } from 'svelte-i18n';
	import type { Sprint } from '#lib/api/sprints.js';
	import type { WorkflowStateDef } from '#lib/api/workflows.js';
	import type { WorkspaceMember } from '#lib/api/workspaces.js';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import CycleBoard from './CycleBoard.svelte';
	import CycleOverview from './CycleOverview.svelte';
	import CycleRetro from './CycleRetro.svelte';
	import { statsFor, retroFor, readItems, type Stats, type Retro } from './page-api';
	import { isOpen, type CycleItem } from './page-state';
	let {
		cycle,
		sprints,
		workspace,
		people,
		workflow,
		onchange,
		onselect
	}: {
		cycle: Sprint;
		sprints: Sprint[];
		workspace: string;
		people: WorkspaceMember[];
		workflow: WorkflowStateDef[];
		onchange: () => Promise<void>;
		onselect: (id: string) => void;
	} = $props();
	let tab = $state('overview'),
		stats = $state<Stats | null>(null),
		retro = $state<Retro | null>(null),
		history = $state<CycleItem[] | null>(null);
	let statsError = $state(''),
		historyError = $state(''),
		reading = $state(false);
	const abort = new AbortController();
	const tabs = $derived(isOpen(cycle) ? ['overview', 'items'] : ['overview', 'items', 'retro']);
	async function overview() {
		statsError = '';
		try {
			stats = await statsFor(cycle.id);
		} catch (e) {
			statsError = e instanceof Error ? e.message : String(e);
		}
	}
	async function closedHistory() {
		if (reading) return;
		reading = true;
		historyError = '';
		try {
			[retro, history] = await Promise.all([
				retroFor(cycle.id),
				readItems(cycle.project_id, {}, abort.signal, (i) =>
					i.sprints.some((m) => m.id === cycle.id)
				)
			]);
		} catch (e) {
			historyError = e instanceof Error ? e.message : String(e);
		} finally {
			reading = false;
		}
	}
	function select(value: string) {
		tab = value;
		if (!isOpen(cycle) && value !== 'overview' && !history) void closedHistory();
	}
	onMount(() => {
		void overview();
	});
	onDestroy(() => abort.abort());
	async function changed() {
		await Promise.all([onchange(), abort.signal.aborted ? Promise.resolve() : overview()]);
	}
</script>

<nav class="mb-4 flex gap-4 border-b border-line" aria-label={$t('cyclePage.sections')}>
	{#each tabs as value (value)}<button
			class="tab"
			aria-pressed={tab === value}
			onclick={() => select(value)}>{$t('cyclePage.' + value)}</button
		>{/each}
</nav>
{#if tab === 'overview'}
	{#if statsError}<StateBlock kind="loadFailed" message={statsError} action={{ run: overview }} />
	{:else if stats}<CycleOverview {cycle} {stats} />
	{:else}<Skeleton label={$t('cycles.loading')} height="4rem" />{/if}
{:else if historyError}<StateBlock
		kind="loadFailed"
		message={historyError}
		action={{ run: closedHistory }}
	/>
{:else if !isOpen(cycle) && !history}<Skeleton label={$t('cycles.loading')} height="4rem" />
{:else if tab === 'items'}<CycleBoard
		{cycle}
		{sprints}
		{workspace}
		{workflow}
		{people}
		history={history ?? []}
		onchange={changed}
	/>
{:else if retro && history}<CycleRetro {workspace} {cycle} {sprints} {retro} {history} {onselect} />
{/if}

<style>
	.tab {
		padding: var(--rf-space-3) var(--rf-space-1);
		border-bottom: 2px solid transparent;
		color: var(--rf-secondary);
	}
	.tab[aria-pressed='true'] {
		border-color: var(--rf-primary);
		color: var(--rf-text);
		font-weight: var(--rf-weight-semibold);
	}
</style>
