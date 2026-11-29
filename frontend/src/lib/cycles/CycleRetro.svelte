<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { resolve } from '$app/paths';
	import type { Sprint } from '#lib/api/sprints.js';
	import ProgressBar from '#lib/ui/progress-bar/ProgressBar.svelte';
	import WindowList from './WindowList.svelte';
	import type { Retro } from './page-api';
	import { unknownResult, type CycleItem } from './page-state';
	let {
		workspace,
		cycle,
		sprints,
		retro,
		history,
		onselect
	}: {
		workspace: string;
		cycle: Sprint;
		sprints: Sprint[];
		retro: Retro;
		history: CycleItem[];
		onselect: (id: string) => void;
	} = $props();
	const byId = $derived(new Map(history.map((item) => [item.id, item])));
	const unknown = $derived(history.filter((item) => unknownResult(item, cycle.id)));
	const completed = $derived(new Set(retro.completed_items.map((i) => i.id)));
	const repeated = $derived(
		retro.multi_sprint_items.flatMap((row) => {
			const item = byId.get(row.id);
			if (!item || unknownResult(item, cycle.id) || completed.has(row.id)) return [];
			const legacy = new Set(
				item.sprints.filter((m) => !m.current && m.outcome === null).map((m) => m.id)
			);
			const count = row.count - legacy.size;
			return count >= 2 ? [{ ...row, count }] : [];
		})
	);
	const params = (id: string) => ({
		workspaceId: workspace,
		projectId: cycle.project_id,
		issueId: id
	});
</script>

{#snippet link(item: { id: string; title: string })}
	<a
		class="min-w-0 flex-1 truncate text-primary"
		title={item.title}
		href={resolve(
			'/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]',
			params(item.id)
		)}>{item.title}</a
	>
{/snippet}
<section class="grid gap-5">
	<div class="grid gap-2">
		<ProgressBar
			label={$t('cyclePage.plannedBar')}
			value={retro.planned}
			max={Math.max(1, retro.planned, retro.completed)}
			valueText={String(retro.planned)}
		/>
		<ProgressBar
			label={$t('cyclePage.completed')}
			value={retro.completed}
			max={Math.max(1, retro.planned, retro.completed)}
			valueText={String(retro.completed)}
		/>
	</div>
	<div>
		<h3>{$t('cyclePage.carried')}</h3>
		{#if retro.carried_over.length}<div class="max-h-80 overflow-auto">
				<table class="w-full text-start">
					<thead><tr><th>{$t('cyclePage.items')}</th><th>{$t('cyclePage.target')}</th></tr></thead>
					<tbody
						>{#each retro.carried_over as item (item.id)}<tr
								><td>{@render link(item)}</td><td
									><button class="text-primary" onclick={() => onselect(item.target_sprint_id)}
										>{sprints.find((c) => c.id === item.target_sprint_id)?.name ??
											$t('cyclePage.target')}</button
									></td
								></tr
							>{/each}</tbody
					>
				</table>
			</div>{:else}<p>{$t('cyclePage.none')}</p>{/if}
	</div>
	<div>
		<h3>{$t('cyclePage.repeated')}</h3>
		{#if repeated.length}<WindowList items={repeated} label={$t('cyclePage.repeated')}
				>{#snippet row(item)}{@render link(item)}<span
						>{$t('cyclePage.rounds', { values: { count: item.count } })}</span
					>{/snippet}</WindowList
			>{:else}<p>{$t('cyclePage.none')}</p>{/if}
	</div>
	<div>
		<h3>{$t('cyclePage.completed')}</h3>
		{#if retro.completed_items.length}<WindowList
				items={retro.completed_items}
				label={$t('cyclePage.completed')}
				>{#snippet row(item)}{@render link(item)}{/snippet}</WindowList
			>{:else}<p>{$t('cyclePage.none')}</p>{/if}
	</div>
	{#if unknown.length}<div>
			<h3>{$t('cyclePage.unknown')}</h3>
			<WindowList items={unknown} label={$t('cyclePage.unknown')}
				>{#snippet row(item)}{@render link(item)}{/snippet}</WindowList
			>
		</div>{/if}
</section>

<style>
	h3 {
		font-weight: var(--rf-weight-semibold);
		margin-bottom: var(--rf-space-2);
	}
	th,
	td {
		text-align: start;
		padding: var(--rf-space-2);
		border-bottom: 1px solid var(--rf-line);
	}
	p {
		color: var(--rf-secondary);
	}
</style>
