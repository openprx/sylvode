<svelte:options runes />

<script lang="ts">
	import { tick } from 'svelte';
	import { locale, t } from 'svelte-i18n';
	import { resolve } from '$app/paths';
	import Check from '@lucide/svelte/icons/check';
	import Plus from '@lucide/svelte/icons/plus';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import Button from '#lib/ui/button/Button.svelte';
	import Popover from '#lib/ui/popover/Popover.svelte';
	import Input from '#lib/components/Input.svelte';
	import { plural } from '#lib/ui/foundations/plural.js';
	import { toast } from '#lib/stores/toast.js';
	import { apiClient } from '#lib/api/client.js';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import CycleCompleteDialog from '#lib/cycles/CycleCompleteDialog.svelte';
	import {
		daysLeft,
		groupMemberships,
		openCycle,
		persistMembership,
		projectMembership,
		suggestedDates,
		type CycleInfo,
		type CycleMembership,
		type MembershipChange
	} from '#lib/cycles/issue-membership.js';

	let {
		workspaceId,
		projectId,
		issueId,
		item,
		rows,
		cycles,
		isAdmin,
		busy = $bindable(false),
		disabled,
		refreshError,
		onrefresh,
		oncreated
	}: {
		workspaceId: string;
		projectId: string;
		issueId: string;
		item: { label: string; finished: boolean | null };
		rows: CycleMembership[];
		cycles: Sprint[];
		isAdmin: boolean;
		busy?: boolean;
		disabled: boolean;
		refreshError: string;
		onrefresh: () => Promise<boolean>;
		oncreated: (cycle: Sprint) => void;
	} = $props();

	let pending = $state<MembershipChange | null>(null);
	const groups = $derived(groupMemberships(projectMembership(rows, pending)));
	let anchor = $state<HTMLElement | null>(null);
	let pane = $state<'picker' | 'create' | 'actions' | null>(null);
	let selected = $state<CycleInfo | null>(null);
	let ending = $state<{ sprint: Sprint; status: 'completed' | 'cancelled' } | null>(null);
	let query = $state('');
	let name = $state('');
	let dates = $state(suggestedDates());
	let error = $state('');
	let mobile = $state(false);
	let nameForm = $state<HTMLFormElement>();
	let actions = $state<HTMLDivElement>();
	const locked = $derived(busy || disabled || !!refreshError);
	const choices = $derived(
		cycles.filter(
			(cycle) =>
				openCycle(cycle.status) &&
				cycle.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())
		)
	);
	const missingEndDates = $derived(
		rows
			.filter((r) => r.current && r.status === 'active' && !r.end_date)
			.map((r) => r.id)
			.join(',')
	);
	let unscheduledDays = $state<Record<string, number>>({});
	$effect(() => {
		if (!missingEndDates) return;
		const ids = missingEndDates.split(',');
		const controller = new AbortController();
		// Only the server knows the effective schedule of a cycle without an end date.
		async function readDays() {
			for (const id of ids) {
				const res = await apiClient.request<{ days_left: number }>(
					'GET',
					`/api/v1/sprints/${id}/stats`,
					undefined,
					true,
					{},
					controller.signal
				);
				if (controller.signal.aborted) return;
				if (res.code === 0 && res.data) unscheduledDays[id] = res.data.days_left;
			}
		}
		void readDays();
		return () => controller.abort();
	});
	const formatter = $derived(
		new Intl.DateTimeFormat($locale, { month: 'short', day: 'numeric', timeZone: 'UTC' })
	);

	function range(cycle: CycleInfo, history?: CycleMembership) {
		const bounds =
			cycle.start_date || cycle.end_date || !history
				? [cycle.start_date, cycle.end_date]
				: [history.added_at, history.removed_at];
		const dates = [
			...new Set(bounds.filter((date): date is string => !!date).map((date) => date.slice(0, 10)))
		];
		return (
			dates.map((date) => formatter.format(new Date(date))).join(' – ') || $t('cycles.noDates')
		);
	}

	function openPicker(node: HTMLElement, sheet = false) {
		if (busy) return;
		mobile = sheet;
		anchor = node;
		query = '';
		error = '';
		pane = 'picker';
	}

	async function openActions(cycle: CycleInfo, node?: HTMLElement) {
		if (node) {
			anchor = node;
			mobile = false;
		}
		selected = cycle;
		error = '';
		pane = 'actions';
		await tick();
		actions?.querySelector('a')?.focus();
	}

	async function openCreate() {
		name = '';
		dates = suggestedDates();
		error = '';
		pane = 'create';
		await tick();
		nameForm?.querySelector('input')?.focus();
	}

	function close() {
		pane = null;
	}

	async function membership(cycle: CycleInfo, join: boolean) {
		if (locked) return;
		busy = true;
		error = '';
		try {
			await persistMembership(
				{ cycle, join, at: new Date().toISOString() },
				(change) => (pending = change),
				async () => {
					const path = `/api/v1/work-items/${issueId}/sprints`;
					const res = join
						? await apiClient.post(path, { sprint_id: cycle.id })
						: await apiClient.delete(`${path}/${cycle.id}`);
					if (res.code !== 0) throw new Error(describeResult(res));
					if (pane === 'actions') close();
				},
				onrefresh
			);
		} catch (cause) {
			error = cause instanceof Error ? cause.message : $t('issueCycles.writeFailed');
			toast.error(error);
		} finally {
			busy = false;
		}
	}

	async function retry() {
		if (busy) return;
		busy = true;
		try {
			if (await onrefresh()) pending = null;
		} finally {
			busy = false;
		}
	}

	async function create(event: SubmitEvent) {
		event.preventDefault();
		if (locked || !name.trim()) return;
		busy = true;
		error = '';
		try {
			const data = { name: name.trim(), ...dates, add_work_item_id: issueId };
			const res = await sprintsApi.create(projectId, data);
			if (res.code !== 0 || !res.data) {
				error = describeResult(res);
				return;
			}
			oncreated(res.data);
			close();
			await onrefresh();
		} finally {
			busy = false;
		}
	}

	async function start(cycle: CycleInfo) {
		if (locked || !isAdmin) return;
		close();
		busy = true;
		try {
			const res = await sprintsApi.update(cycle.id, { status: 'active' });
			if (res.code !== 0) toast.error(describeResult(res));
			else await onrefresh();
		} finally {
			busy = false;
		}
	}

	function endCycle(cycle: CycleInfo, status: 'completed' | 'cancelled') {
		if (locked || !isAdmin) return;
		const sprint = cycles.find((s) => s.id === cycle.id);
		if (!sprint) {
			void onrefresh();
			return;
		}
		close();
		ending = { sprint, status };
	}
	async function completed() {
		ending = null;
		busy = true;
		try {
			await onrefresh();
		} finally {
			busy = false;
		}
	}

	function outcome(row: CycleMembership) {
		if (row.outcome === 'carried_over') {
			const name =
				cycles.find((c) => c.id === row.carried_to)?.name ??
				rows.find((c) => c.id === row.carried_to)?.name;
			if (name) return $t('issueCycles.carriedTo', { values: { name } });
		}
		return $t(`issueCycles.outcome.${row.outcome ?? 'unknown'}`);
	}
</script>

{#snippet chip(cycle: CycleInfo)}
	<span class="dot" data-status={cycle.status}></span>
	<span class="sr-only">{$t(`cycles.status.${cycle.status}`)}</span>
	<span class="break-words font-medium">{cycle.name}</span>
	<span class="text-fg-muted">{range(cycle)}</span>
	{@const remaining = cycle.end_date ? daysLeft(cycle.end_date) : unscheduledDays[cycle.id]}
	{#if cycle.status === 'active' && remaining !== undefined}
		<span class="text-fg-muted">{plural($t, 'issueCycles.daysLeft', remaining, $locale)}</span>
	{/if}
{/snippet}

<div class="space-y-2">
	<p class="text-support font-medium text-fg">{$t('issueCycles.label')}</p>
	<div class="hidden flex-wrap gap-1 sm:flex">
		{#each groups.current as cycle (cycle.id)}
			<button
				type="button"
				class="chip"
				aria-haspopup="dialog"
				onclick={(e) => openActions(cycle, e.currentTarget)}
			>
				{@render chip(cycle)}<ChevronDown size={12} />
			</button>
		{/each}
		<Button
			size="sm"
			variant="text"
			aria-haspopup="dialog"
			onclick={(e) => openPicker(e.currentTarget)}><Plus size={14} />{$t('issueCycles.add')}</Button
		>
	</div>
	<button
		type="button"
		class="mobile-trigger sm:hidden"
		aria-haspopup="dialog"
		onclick={(e) => openPicker(e.currentTarget, true)}
	>
		<span class="flex flex-wrap gap-1">
			{#each groups.current as cycle (cycle.id)}<span class="chip">{@render chip(cycle)}</span>
			{:else}<span>+ {$t('issueCycles.add')}</span>{/each}
		</span>
		<ChevronDown size={16} />
	</button>
	{#if refreshError}
		<p role="alert" class="text-support text-fg-muted">
			{refreshError}
			<Button size="sm" onclick={retry} disabled={busy}>{$t('common.retry')}</Button>
		</p>
	{/if}
	<details open={groups.history.length > 0}>
		<summary class="cursor-pointer text-meta text-fg-muted"
			>{$t('issueCycles.history')}
			{#if groups.count >= 2}<span class="rounded-pill bg-surface px-2"
					>{$t('issueCycles.count', { values: { count: groups.count } })}</span
				>{/if}
		</summary>
		{#each groups.history as row, index (`${row.id}-${row.added_at}-${index}`)}
			<a
				class="block py-1 text-meta hover:underline"
				href={resolve(
					`/(app)/workspace/[workspaceId]/projects/[projectId]/cycles?sprintId=${encodeURIComponent(row.id)}`,
					{ workspaceId, projectId }
				)}
			>
				{row.name} · {range(row, row)} · {outcome(row)}
			</a>
		{:else}<p class="text-meta text-fg-muted">{$t('issueCycles.emptyHistory')}</p>{/each}
	</details>
</div>

<Popover
	open={pane !== null}
	{anchor}
	onclose={close}
	label={pane === 'actions' ? selected?.name : $t('issueCycles.label')}
	placement="bottom-end"
>
	{#if pane === 'actions' && selected}
		{@const cycle = selected}
		<div class="actions" bind:this={actions}>
			<a
				href={resolve(
					`/(app)/workspace/[workspaceId]/projects/[projectId]/cycles?sprintId=${encodeURIComponent(cycle.id)}`,
					{ workspaceId, projectId }
				)}>{$t('issueCycles.open')}</a
			>
			<button disabled={locked} onclick={() => membership(cycle, false)}
				>{$t('issueCycles.remove')}</button
			>
			{#if isAdmin}
				{#if cycle.status === 'planned'}
					<button disabled={locked} onclick={() => start(cycle)}>{$t('cycles.startSprint')}</button>
				{:else if cycle.status === 'active'}
					<button disabled={locked} onclick={() => endCycle(cycle, 'completed')}
						>{$t('issueCycles.complete')}</button
					>
				{/if}
				<button disabled={locked} onclick={() => endCycle(cycle, 'cancelled')}
					>{$t('issueCycles.cancel')}</button
				>
			{/if}
		</div>
	{:else if pane === 'create'}
		<form class="space-y-3" bind:this={nameForm} onsubmit={create}>
			<Input label={$t('cycles.name')} required bind:value={name} disabled={locked} />
			<label class="date"
				>{$t('cycles.startDate')}<input
					type="date"
					required
					bind:value={dates.start_date}
					disabled={locked}
				/></label
			>
			<label class="date"
				>{$t('cycles.endDate')}<input
					type="date"
					required
					min={dates.start_date}
					bind:value={dates.end_date}
					disabled={locked}
				/></label
			>
			<Button type="submit" variant="primary" disabled={locked || !name.trim()}
				>{$t('issueCycles.createJoin')}</Button
			>
		</form>
	{:else if pane === 'picker'}
		{#if mobile && groups.current.length}
			<div class="mb-2 flex flex-wrap gap-1">
				{#each groups.current as cycle (cycle.id)}<button
						type="button"
						class="chip"
						onclick={() => openActions(cycle)}
						>{@render chip(cycle)}<ChevronDown size={12} /></button
					>{/each}
			</div>
		{/if}
		<Input type="search" placeholder={$t('issueCycles.search')} bind:value={query} />
		<div class="actions">
			{#each choices as cycle (cycle.id)}
				{@const joined = groups.current.some((row) => row.id === cycle.id)}
				<button
					type="button"
					aria-pressed={joined}
					disabled={locked}
					onclick={() => membership(cycle, !joined)}
				>
					<span
						>{cycle.name}
						<span class="text-meta text-fg-muted">{$t(`cycles.status.${cycle.status}`)}</span></span
					>{#if joined}<Check size={16} />{/if}
				</button>
			{:else}<p class="py-2 text-meta text-fg-muted">{$t('issueCycles.noMatches')}</p>{/each}
			<button class="border-t border-line" disabled={locked} onclick={openCreate}
				>{$t('issueCycles.new')}</button
			>
		</div>
	{/if}
	{#if error}<p role="alert" class="text-support text-danger">{error}</p>{/if}
</Popover>

{#if ending}
	<CycleCompleteDialog
		sprint={ending.sprint}
		sprints={cycles}
		status={ending.status}
		item={item.finished === null ? undefined : { title: item.label, finished: item.finished }}
		onclose={() => (ending = null)}
		oncomplete={completed}
	/>
{/if}

<style>
	.chip,
	.mobile-trigger {
		align-items: center;
		gap: var(--rf-space-2);
		border: 1px solid var(--rf-line);
		border-radius: var(--rf-radius-button);
		padding: var(--rf-space-1) var(--rf-space-2);
	}
	.chip {
		display: inline-flex;
		flex-wrap: wrap;
		max-width: 100%;
		font-size: var(--rf-size-meta);
	}
	@media (max-width: 639px) {
		.mobile-trigger {
			display: flex;
			justify-content: space-between;
			width: 100%;
			min-height: var(--rf-touch-target);
		}
	}
	.dot {
		background: var(--rf-control);
		width: 0.5rem;
		height: 0.5rem;
		border-radius: 50%;
	}
	.dot[data-status='active'] {
		background: var(--rf-accent);
	}
	.dot[data-status='completed'] {
		background: var(--rf-success);
	}
	.dot[data-status='cancelled'] {
		background: var(--rf-line-strong);
	}
	.actions {
		display: grid;
	}
	.actions a,
	.actions button {
		display: flex;
		justify-content: space-between;
		align-items: center;
		padding: var(--rf-space-3);
		text-align: start;
	}
	.actions a:hover,
	.actions button:enabled:hover,
	.chip:is(button):hover {
		background: var(--rf-selected);
	}
	.actions button:disabled {
		color: var(--rf-secondary);
	}
	.date {
		display: grid;
		gap: var(--rf-space-1);
	}
	.date input {
		border: 1px solid var(--rf-input-border);
		border-radius: var(--rf-radius-button);
		background: var(--rf-input);
		padding: var(--rf-space-2);
	}
</style>
