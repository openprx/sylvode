<svelte:options runes />

<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { resolve } from '$app/paths';
	import { t } from 'svelte-i18n';
	import { issuesApi } from '#lib/api/issues.js';
	import type { Sprint } from '#lib/api/sprints.js';
	import type { WorkspaceMember } from '#lib/api/workspaces.js';
	import type { WorkflowStateDef } from '#lib/api/workflows.js';
	import { workflowStateLabel } from '#lib/utils/workflow-state.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import { toast } from '#lib/stores/toast.js';
	import WindowList from './WindowList.svelte';
	import { readItems, writeMembership, assertSuccess } from './page-api';
	import {
		changeMembership,
		groupItems,
		isOpen,
		unknownResult,
		type BoardItems,
		type CycleItem
	} from './page-state';

	let {
		cycle,
		workspace,
		sprints,
		workflow,
		people,
		history,
		onchange
	}: {
		cycle: Sprint;
		workspace: string;
		sprints: Sprint[];
		workflow: WorkflowStateDef[];
		people: WorkspaceMember[];
		history: CycleItem[];
		onchange: () => Promise<void>;
	} = $props();
	const open = $derived(isOpen(cycle));
	let board = $state<BoardItems>({ members: [], backlog: [] });
	let loading = $state(true),
		busy = $state(false),
		error = $state('');
	let backlogOpen = $state(false),
		backlogReady = $state(false),
		backlogBusy = $state(false),
		backlogError = $state('');
	let search = $state(''),
		assignee = $state<string | null>(null),
		label = $state<string | null>(null),
		priority = $state<string | null>(null),
		target = $state<string | null>(null);
	let dragging = $state<{ item: CycleItem; source: 'member' | 'backlog' } | null>(null);
	const selected = new SvelteSet<string>();
	const controller = new AbortController();
	const filtered = $derived(
		board.members.filter(
			(i) =>
				(!assignee || i.assignee_id === assignee) &&
				(!label || i.labels.some((l) => l.id === label)) &&
				(!priority || i.priority === priority)
		)
	);
	const known = $derived(filtered.filter((i) => !unknownResult(i, cycle.id)));
	const unknown = $derived(filtered.filter((i) => unknownResult(i, cycle.id)));
	const groups = $derived(groupItems(workflow, known));
	const checked = $derived(known.filter((i) => selected.has(i.id)));
	const options = $derived(
		workflow.map((state) => ({ value: state.key, label: workflowStateLabel(state, $t) }))
	);
	const labelOptions = $derived([
		...new Map(
			board.members.flatMap((i) =>
				i.labels.map((l) => [l.id, { value: l.id, label: l.name }] as const)
			)
		).values()
	]);
	const matches = $derived(
		board.backlog.filter((i) =>
			(i.identifier + ' ' + i.title).toLowerCase().includes(search.trim().toLowerCase())
		)
	);
	const targets = $derived(
		sprints
			.filter((s) => isOpen(s) && s.id !== cycle.id)
			.map((s) => ({ label: s.name, value: s.id }))
	);
	const reason = (e: unknown) => String(e instanceof Error ? e.message : e);

	async function load() {
		loading = true;
		error = '';
		try {
			const members = open
				? await readItems(cycle.project_id, { sprint_id: cycle.id }, controller.signal)
				: history;
			board = { ...board, members };
		} catch (e) {
			error = reason(e);
		} finally {
			loading = false;
		}
	}
	async function loadBacklog() {
		backlogBusy = true;
		backlogError = '';
		try {
			const backlog = await readItems(cycle.project_id, { sprint: 'none' }, controller.signal);
			board = { ...board, backlog };
			backlogReady = true;
		} catch (e) {
			backlogError = reason(e);
			backlogReady = false;
		} finally {
			backlogBusy = false;
		}
	}
	onMount(() => {
		void load();
	});
	onDestroy(() => controller.abort());

	async function membership(items: CycleItem[], direction: 'add' | 'remove' | 'move') {
		if (busy || backlogBusy || !open || !items.length || (direction === 'move' && !target)) return;
		busy = true;
		const destination = target;
		try {
			for (let offset = 0; offset < items.length; offset += 200) {
				if (controller.signal.aborted) break;
				const batch = items.slice(offset, offset + 200),
					ids = batch.map((i) => i.id);
				await changeMembership(
					board,
					cycle.id,
					batch,
					direction,
					(next) => (board = next),
					async () => {
						if (direction === 'move' && destination) {
							await writeMembership(destination, ids, 'add');
							try {
								await writeMembership(cycle.id, ids, 'remove');
							} catch (e) {
								throw new Error($t('cyclePage.partialMove', { values: { message: reason(e) } }));
							}
						} else await writeMembership(cycle.id, ids, direction === 'add' ? 'add' : 'remove');
					}
				);
				for (const id of ids) selected.delete(id);
			}
		} catch (e) {
			toast.error(reason(e));
		} finally {
			const updated = onchange();
			if (!controller.signal.aborted) {
				await Promise.all([load(), backlogOpen ? loadBacklog() : Promise.resolve()]);
				if (!backlogOpen) backlogReady = false;
			}
			await updated;
			busy = false;
		}
	}
	async function setState(item: CycleItem, state: string) {
		if (!open || busy || backlogBusy || state === item.state) return;
		busy = true;
		try {
			assertSuccess(await issuesApi.update(item.id, { status: state }));
			board = {
				...board,
				members: board.members.map((i) => (i.id === item.id ? { ...i, state } : i))
			};
			await onchange();
		} catch (e) {
			toast.error(reason(e));
		} finally {
			busy = false;
		}
	}
	function startDrag(event: DragEvent, item: CycleItem, source: 'member' | 'backlog') {
		if (!event.dataTransfer) return;
		dragging = { item, source };
		event.dataTransfer.effectAllowed = 'move';
		event.dataTransfer.setData('text/plain', item.id);
	}
	function drop(event: DragEvent, state: string) {
		event.preventDefault();
		const drag = dragging;
		dragging = null;
		if (!drag) return;
		if (drag.source === 'backlog') void membership([drag.item], 'add');
		else void setState(drag.item, state);
	}
	function toggleBacklog() {
		backlogOpen = !backlogOpen;
		if (backlogOpen && !backlogReady && !backlogBusy) void loadBacklog();
	}
</script>

{#snippet issueLink(item: CycleItem)}
	<a
		class="min-w-0 flex-1 truncate text-primary"
		title={item.identifier + ' · ' + item.title}
		href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
			workspaceId: workspace,
			projectId: cycle.project_id,
			issueId: item.id
		})}><span class="text-fg-muted">{item.identifier}</span> {item.title}</a
	>
{/snippet}
{#if loading && !busy}<Skeleton label={$t('cycles.loading')} />
{:else if error}<StateBlock kind="loadFailed" message={error} action={{ run: load }} />
{:else}
	<div class="grid gap-4">
		<div class="flex flex-wrap items-end gap-2">
			<Select
				label={$t('issue.assignee')}
				value={assignee}
				onchange={(v) => (assignee = v)}
				allowEmpty
				options={people.map((p) => ({
					value: p.user_id,
					label: p.name || p.email || $t('cyclePage.unnamed')
				}))}
			/>
			<Select
				label={$t('issue.labels')}
				value={label}
				onchange={(v) => (label = v)}
				allowEmpty
				options={labelOptions}
			/>
			<Select
				label={$t('issue.priority')}
				value={priority}
				onchange={(v) => (priority = v)}
				allowEmpty
				options={['low', 'medium', 'high', 'urgent'].map((p) => ({
					value: p,
					label: $t('issue.' + p)
				}))}
			/>
			{#if open}<Button aria-expanded={backlogOpen} disabled={busy} onclick={toggleBacklog}
					>{$t('cyclePage.backlog')}</Button
				>{/if}
		</div>
		{#if open && checked.length}
			<div class="flex flex-wrap items-end gap-2 rounded-control bg-surface p-2">
				<span aria-live="polite"
					>{$t('cyclePage.selected', { values: { count: checked.length } })}</span
				>
				<Button disabled={busy || backlogBusy} onclick={() => membership(checked, 'remove')}
					>{$t('cyclePage.remove')}</Button
				>
				<Select
					label={$t('cyclePage.target')}
					value={target}
					options={targets}
					onchange={(v) => (target = v)}
					disabled={busy}
				/>
				<Button
					disabled={!target || busy || backlogBusy}
					onclick={() => membership(checked, 'move')}>{$t('cyclePage.move')}</Button
				>
			</div>{/if}
		<div class="board" class:with-backlog={backlogOpen}>
			<div class="columns">
				{#each groups as group (group.state.key)}
					<!-- svelte-ignore a11y_no_static_element_interactions (All drop actions have button or select equivalents.) -->
					<section
						class="column"
						ondragover={(e) => {
							if (dragging) e.preventDefault();
						}}
						ondrop={(e) => drop(e, group.state.key)}
					>
						<h3>
							{workflowStateLabel(group.state, $t)}
							<span class="text-fg-muted">{group.items.length}</span>
						</h3>
						{#if group.items.length}
							<WindowList
								items={group.items}
								label={workflowStateLabel(group.state, $t)}
								rowHeight={open ? 76 : 48}
							>
								{#snippet row(item)}
									<div
										role="group"
										class="grid w-full min-w-0 gap-1"
										draggable={open && !busy}
										ondragstart={(e) => startDrag(e, item, 'member')}
										ondragend={() => (dragging = null)}
									>
										<div class="flex items-center gap-2">
											{#if open}<input
													type="checkbox"
													aria-label={$t('cyclePage.selectItem', { values: { name: item.title } })}
													disabled={busy}
													checked={selected.has(item.id)}
													onchange={(e) =>
														e.currentTarget.checked
															? selected.add(item.id)
															: selected.delete(item.id)}
												/>{/if}{@render issueLink(item)}
										</div>
										{#if open}<select
												class="w-full rounded-control border border-input bg-field"
												aria-label={$t('cyclePage.changeState', { values: { name: item.title } })}
												disabled={busy || backlogBusy}
												value={item.state}
												onchange={(e) => {
													const next = e.currentTarget.value;
													e.currentTarget.value = item.state;
													void setState(item, next);
												}}
											>
												{#if !options.some((o) => o.value === item.state)}<option value={item.state}
														>{item.state}</option
													>{/if}
												{#each options as opt (opt.value)}<option value={opt.value}
														>{opt.label}</option
													>{/each}
											</select>{/if}
									</div>
								{/snippet}
							</WindowList>
						{:else}<p class="px-2 text-fg-muted">{$t('cyclePage.none')}</p>{/if}
					</section>
				{/each}
				{#if unknown.length}<section class="column">
						<h3>{$t('cyclePage.unknown')}</h3>
						<WindowList items={unknown} label={$t('cyclePage.unknown')}
							>{#snippet row(item)}{@render issueLink(item)}{/snippet}</WindowList
						>
					</section>{/if}
			</div>
			{#if backlogOpen}<aside class="column">
					<h3>{$t('cyclePage.backlog')}</h3>
					<input
						class="mx-2 rounded-control border border-input bg-field p-1"
						type="search"
						aria-label={$t('cyclePage.search')}
						placeholder={$t('cyclePage.search')}
						bind:value={search}
					/>
					{#if backlogBusy}<Skeleton label={$t('cycles.loading')} />
					{:else if backlogError}<StateBlock
							kind="loadFailed"
							message={backlogError}
							action={{ run: loadBacklog }}
						/>
					{:else if matches.length}<WindowList items={matches} label={$t('cyclePage.backlog')}
							>{#snippet row(item)}
								<div
									role="group"
									class="flex w-full items-center gap-2"
									draggable={!busy}
									ondragstart={(e) => startDrag(e, item, 'backlog')}
									ondragend={() => (dragging = null)}
								>
									{@render issueLink(item)}<Button
										size="sm"
										disabled={busy}
										aria-label={$t('cyclePage.addItem', { values: { name: item.title } })}
										onclick={() => membership([item], 'add')}>{$t('cyclePage.add')}</Button
									>
								</div>{/snippet}</WindowList
						>
					{:else}<p class="px-2 text-fg-muted">{$t('issue.noMatched')}</p>{/if}
				</aside>{/if}
		</div>
	</div>
{/if}

<style>
	.board {
		display: grid;
		gap: var(--rf-space-3);
		align-items: start;
		min-width: 0;
	}
	.columns {
		display: grid;
		grid-auto-flow: column;
		grid-auto-columns: minmax(13rem, 1fr);
		overflow-x: auto;
		gap: var(--rf-space-2);
		align-items: start;
	}
	.column {
		min-width: 0;
		min-height: 6rem;
		padding-block: var(--rf-space-2);
		border: 1px solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
	}
	h3 {
		padding: var(--rf-space-2);
		font-weight: var(--rf-weight-semibold);
	}
	@media (min-width: 900px) {
		.with-backlog {
			grid-template-columns: minmax(0, 1fr) minmax(12rem, 26%);
		}
	}
	@media (max-width: 639px) {
		.columns {
			grid-auto-flow: row;
			grid-template-columns: minmax(0, 1fr);
		}
		.board aside {
			grid-row: 1;
		}
	}
</style>
