<svelte:options runes />

<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import CycleFields from './CycleFields.svelte';
	import { statsFor, closeCycle, data, type Stats } from './page-api';
	import { isOpen, suggestedDates, unfinishedTarget } from './page-state';

	let {
		sprint,
		sprints,
		status = 'completed',
		item,
		onclose,
		oncomplete
	}: {
		sprint: Sprint;
		sprints: Sprint[];
		status?: 'completed' | 'cancelled';
		item?: { title: string; finished: boolean };
		onclose: () => void;
		oncomplete: (result: Sprint) => void;
	} = $props();
	let stats = $state<Stats | null>(null);
	let error = $state('');
	let busy = $state(false);
	let fetching = $state(true);
	let choice = $state('backlog');
	let created = $state<Sprint | null>(null);
	const dates = untrack(() => suggestedDates(sprints));
	let name = $state(''),
		start = $state(dates.start_date),
		end = $state(dates.end_date);
	const targets = $derived(
		[
			...sprints,
			...(created && !sprints.some((s) => s.id === created?.id) ? [created] : [])
		].filter((c) => isOpen(c) && c.id !== sprint.id)
	);
	const options = $derived([
		{ value: 'backlog', label: $t('cycles.rolloverBacklog') },
		...targets.map((c) => ({ value: c.id, label: c.name })),
		{ value: 'new', label: $t('cyclePage.newTarget') }
	]);
	const destination = $derived(
		choice === 'new'
			? name.trim() || $t('cyclePage.newTarget')
			: options.find((o) => o.value === choice)?.label
	);
	const action = $derived(
		$t(status === 'completed' ? 'cycles.completeSprint' : 'cycles.cancelSprint')
	);
	const summaryKey = $derived(
		status === 'cancelled'
			? choice === 'backlog'
				? 'cyclePage.cancelBacklog'
				: 'cyclePage.cancelSummary'
			: choice === 'backlog'
				? 'cyclePage.completeBacklog'
				: 'cyclePage.completeSummary'
	);
	async function counts() {
		error = '';
		fetching = true;
		try {
			stats = await statsFor(sprint.id);
		} catch (e) {
			error = String(e instanceof Error ? e.message : e);
		} finally {
			fetching = false;
		}
	}
	onMount(() => {
		void counts();
	});
	async function confirm(event: SubmitEvent) {
		event.preventDefault();
		if (busy || !stats) return;
		busy = true;
		error = '';
		try {
			if (choice === 'new') {
				if (!name.trim()) throw new Error($t('cycles.enterName'));
				created = data(
					await sprintsApi.create(sprint.project_id, {
						name: name.trim(),
						start_date: start,
						end_date: end
					})
				);
				choice = created.id;
			}
			const unfinished = unfinishedTarget(choice, sprint.id, targets);
			if (!unfinished) throw new Error($t('cyclePage.chooseTarget'));
			oncomplete(await closeCycle(sprint.id, status, unfinished));
		} catch (e) {
			error = String(e instanceof Error ? e.message : e);
		} finally {
			busy = false;
		}
	}
	let visible = $state(true);
	function dismiss(next: boolean) {
		if (!busy) visible = next;
	}
</script>

<Modal
	bind:open={() => visible, dismiss}
	title={$t(
		status === 'completed' ? 'cycles.rolloverCompleteTitle' : 'cycles.rolloverCancelTitle',
		{ values: { name: sprint.name } }
	)}
	{error}
	onclose={() => {
		if (!busy) onclose();
	}}
>
	{#if fetching}<Skeleton label={$t('cycles.loading')} />
	{:else if !stats}<Button onclick={counts}>{$t('common.retry')}</Button>
	{:else}
		<form class="grid gap-4" onsubmit={confirm}>
			<p class="font-medium tabular-nums">
				{$t('cyclePage.counts', { values: { done: stats.completed, remaining: stats.remaining } })}
			</p>
			{#if item}<p>
					{item.title} · {$t(item.finished ? 'cyclePage.finishedItem' : 'cyclePage.unfinishedItem')}
				</p>{/if}
			<Select
				label={$t('cycles.rolloverTarget')}
				value={choice}
				{options}
				onchange={(v) => (choice = v ?? 'backlog')}
				disabled={busy || stats.remaining === 0}
			/>
			{#if choice === 'new'}<CycleFields bind:name bind:start bind:end disabled={busy} />{/if}
			<p aria-live="polite" class="text-fg-muted">
				{$t(summaryKey, {
					values: { done: stats.completed, remaining: stats.remaining, target: destination ?? '' }
				})}
			</p>
			<div class="flex justify-end gap-2">
				<Button disabled={busy} onclick={onclose}>{$t('common.cancel')}</Button><Button
					type="submit"
					variant="primary"
					loading={busy}>{action}</Button
				>
			</div>
		</form>
	{/if}
</Modal>
