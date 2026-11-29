<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import Modal from '#lib/components/Modal.svelte';
	import Select from '#lib/components/Select.svelte';
	import Input from '#lib/components/Input.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { apiClient } from '#lib/api/client.js';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { completionChoice, suggestedDates, openCycle } from './issue-membership';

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

	let counts = $state<{ completed: number; remaining: number } | null>(null);
	let error = $state('');
	let busy = $state(false);
	let targetId = $state('');
	let name = $state('');
	let created = $state<Sprint | null>(null);
	const targets = $derived(
		[...sprints, ...(created ? [created] : [])].filter(
			(c) => c.id !== sprint.id && openCycle(c.status)
		)
	);
	const options = $derived([
		{ label: $t('cycles.rolloverBacklog'), value: '' },
		...targets.map((c) => ({ label: c.name, value: c.id })),
		{ label: $t('issueCycles.new'), value: 'new' }
	]);
	const destination = $derived(
		targetId === 'new' ? name.trim() : options.find((o) => o.value === targetId)?.label
	);
	const choice = $derived(completionChoice(sprint.id, targets, targetId));

	async function loadCounts() {
		error = '';
		const res = await apiClient.get<{ completed: number; remaining: number }>(
			`/api/v1/sprints/${sprint.id}/stats`
		);
		if (res.code !== 0 || !res.data) error = describeResult(res);
		else counts = res.data;
	}
	onMount(() => {
		void loadCounts();
	});

	async function complete() {
		if (!counts || busy) return;
		busy = true;
		error = '';
		try {
			let unfinished = choice;
			if (targetId === 'new' && name.trim()) {
				const res = await sprintsApi.create(sprint.project_id, {
					name: name.trim(),
					...suggestedDates()
				});
				if (res.code !== 0 || !res.data) {
					error = describeResult(res);
					return;
				}
				created = res.data;
				targetId = res.data.id;
				unfinished = { mode: 'sprint', target_sprint_id: targetId };
			}
			if (!unfinished) return;
			const request = { status, unfinished };
			const res = await sprintsApi.update(sprint.id, request);
			if (res.code !== 0 || !res.data) error = describeResult(res);
			else oncomplete(res.data);
		} finally {
			busy = false;
		}
	}
</script>

<Modal
	bind:open={
		() => true,
		(open) => {
			if (!open && !busy) onclose();
		}
	}
	title={$t(
		status === 'completed' ? 'cycles.rolloverCompleteTitle' : 'cycles.rolloverCancelTitle',
		{ values: { name: sprint.name } }
	)}
	{error}
>
	<div class="space-y-3">
		{#if counts}
			<p>{$t('issueCycles.counts', { values: counts })}</p>
			{#if counts.remaining}
				<Select
					label={$t('cycles.rolloverTarget')}
					{options}
					bind:value={targetId}
					disabled={busy}
				/>
				{#if targetId === 'new'}
					<Input label={$t('cycles.name')} bind:value={name} disabled={busy} required />
				{/if}
				{#if destination}
					<p class="text-support">
						{$t(targetId ? 'issueCycles.moveSummary' : 'issueCycles.backlogSummary', {
							values: { count: counts.remaining, target: destination }
						})}
					</p>
				{/if}
			{/if}
			{#if item}
				{#if item.finished}
					<p class="text-support">
						{$t(status === 'cancelled' ? 'issueCycles.itemCancelled' : 'issueCycles.itemDone', {
							values: { item: item.title }
						})}
					</p>
				{:else if destination}
					<p class="text-support">
						{$t(targetId ? 'issueCycles.itemMoves' : 'issueCycles.itemLeaves', {
							values: { item: item.title, target: destination }
						})}
					</p>
				{/if}
			{/if}
		{:else if error}
			<Button onclick={loadCounts}>{$t('common.retry')}</Button>
		{:else}
			<p role="status">{$t('common.loading')}</p>
		{/if}
	</div>
	{#snippet footer()}
		<Button onclick={onclose} disabled={busy}>{$t('common.cancel')}</Button>
		<Button
			variant="primary"
			loading={busy}
			disabled={!counts || (!choice && !(targetId === 'new' && name.trim()))}
			onclick={complete}
			>{$t(status === 'completed' ? 'cycles.completeSprint' : 'cycles.cancelSprint')}</Button
		>
	{/snippet}
</Modal>
