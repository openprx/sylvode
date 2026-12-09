<svelte:options runes />

<script lang="ts">
	import { onMount, onDestroy } from 'svelte';
	import { t } from 'svelte-i18n';
	import type { Sprint } from '#lib/api/sprints.js';
	import type { WorkflowStateDef } from '#lib/api/workflows.js';
	import type { WorkspaceMember } from '#lib/api/workspaces.js';
	import { sprintProgressOf } from '#lib/sprints/issue-pages.js';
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

	let tab = $state('items'),
		stats = $state<Stats | null>(null),
		retro = $state<Retro | null>(null),
		history = $state<CycleItem[] | null>(null);
	let statsError = $state(''),
		historyError = $state(''),
		reading = $state(false);
	const abort = new AbortController();
	const tabs = $derived(isOpen(cycle) ? ['items', 'overview'] : ['items', 'overview', 'retro']);

	const summary = $derived.by(() => {
		if (stats) {
			return {
				done: stats.completed,
				total: stats.completed + stats.remaining,
				remaining: stats.remaining,
				percent: Math.round(stats.completion_pct),
				daysLeft: stats.days_left,
				health: stats.health
			};
		}
		const fallback = sprintProgressOf(cycle);
		return {
			done: fallback.done,
			total: fallback.total,
			remaining: Math.max(0, fallback.total - fallback.done),
			percent: Math.round(fallback.percent),
			daysLeft: null as number | null,
			health: null as Stats['health'] | null
		};
	});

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
		if (!isOpen(cycle)) void closedHistory();
	});
	onDestroy(() => abort.abort());
	async function changed() {
		await Promise.all([onchange(), abort.signal.aborted ? Promise.resolve() : overview()]);
	}
</script>

<div
	class="mb-4 flex flex-wrap items-center gap-x-4 gap-y-2 rounded-card border border-line bg-surface px-4 py-2.5 text-meta"
	data-testid="cycle-summary-strip"
>
	<div class="flex min-w-[12rem] flex-1 items-center gap-3">
		<div
			class="h-1.5 w-full max-w-[14rem] overflow-hidden rounded-full bg-raised"
			role="progressbar"
			aria-valuenow={summary.percent}
			aria-valuemin={0}
			aria-valuemax={100}
			aria-label={$t('cycles.progressLabel', {
				values: { done: summary.done, total: summary.total }
			})}
		>
			<div
				class="h-full rounded-full bg-primary transition-[width]"
				style={`width: ${Math.min(100, Math.max(0, summary.percent))}%`}
			></div>
		</div>
		<span class="shrink-0 font-medium text-fg tabular-nums">
			{$t('uxWork.cycles.summaryProgress', {
				values: { done: summary.done, total: summary.total, percent: summary.percent }
			})}
		</span>
	</div>
	<div class="flex flex-wrap items-center gap-2 text-fg-muted">
		{#if summary.health}
			<span
				class="rounded-control px-2 py-0.5 font-medium text-fg"
				class:bg-success-soft={summary.health === 'on_track'}
				class:bg-warning-soft={summary.health === 'at_risk'}
				class:bg-danger-soft={summary.health === 'off_track'}
			>
				{$t('cyclePage.' + summary.health)}
			</span>
		{/if}
		<span class="tabular-nums">
			{$t('uxWork.cycles.summaryRemaining', { values: { remaining: summary.remaining } })}
		</span>
		{#if summary.daysLeft !== null && isOpen(cycle)}
			<span aria-hidden="true">·</span>
			<span class="tabular-nums">
				{$t('uxWork.cycles.summaryDaysLeft', { values: { days: summary.daysLeft } })}
			</span>
		{/if}
	</div>
</div>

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
