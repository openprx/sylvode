<svelte:options runes />

<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { resolve } from '$app/paths';
	import { t } from 'svelte-i18n';
	import Plus from '@lucide/svelte/icons/plus';
	import X from '@lucide/svelte/icons/x';
	import ArrowRightLeft from '@lucide/svelte/icons/arrow-right-left';
	import { issuesApi, type IssuePriority } from '#lib/api/issues.js';
	import type { Sprint } from '#lib/api/sprints.js';
	import type { WorkspaceMember } from '#lib/api/workspaces.js';
	import type { WorkflowStateDef } from '#lib/api/workflows.js';
	import { workflowStateLabel } from '#lib/utils/workflow-state.js';
	import { directoryName } from '#lib/people/display.js';
	import Badge from '#lib/components/Badge.svelte';
	import Avatar from '#lib/components/Avatar.svelte';
	import Tag from '#lib/components/Tag.svelte';
	import BotIcon from '#lib/components/BotIcon.svelte';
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
	let dropColumn = $state<string | null>(null);
	const selected = new SvelteSet<string>();
	const controller = new AbortController();

	const peopleMap = $derived.by(() => {
		const map: Record<string, { name: string; isBot: boolean }> = {};
		for (const person of people) {
			map[person.user_id] = {
				name: directoryName(person, $t),
				isBot: person.entity_type === 'bot'
			};
		}
		return map;
	});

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

	function priorityBarClass(value: string): string {
		const classes: Record<string, string> = {
			low: 'bg-control',
			medium: 'bg-fg-muted',
			high: 'bg-warning',
			urgent: 'bg-danger'
		};
		return classes[value] ?? 'bg-fg-muted';
	}

	function priorityValue(value: string): IssuePriority {
		if (value === 'low' || value === 'medium' || value === 'high' || value === 'urgent') {
			return value;
		}
		return 'medium';
	}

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

	async function addFromBacklogToState(item: CycleItem, targetState: string) {
		if (busy || backlogBusy || !open) return;
		busy = true;
		const movedItem = item.state === targetState ? item : { ...item, state: targetState };
		try {
			await changeMembership(
				board,
				cycle.id,
				[movedItem],
				'add',
				(next) => (board = next),
				async () => {
					await writeMembership(cycle.id, [item.id], 'add');
					if (item.state !== targetState) {
						assertSuccess(await issuesApi.update(item.id, { status: targetState }));
					}
				}
			);
			selected.delete(item.id);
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
		dropColumn = null;
		const drag = dragging;
		dragging = null;
		if (!drag) return;
		if (drag.source === 'backlog') void addFromBacklogToState(drag.item, state);
		else void setState(drag.item, state);
	}
	function toggleBacklog() {
		backlogOpen = !backlogOpen;
		if (backlogOpen && !backlogReady && !backlogBusy) void loadBacklog();
	}
</script>

{#snippet backlogLink(item: CycleItem)}
	<a
		class="min-w-0 flex-1 truncate text-support text-fg hover:underline"
		title={item.identifier + ' · ' + item.title}
		href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
			workspaceId: workspace,
			projectId: cycle.project_id,
			issueId: item.id
		})}><span class="font-mono text-meta text-fg-muted">{item.identifier}</span> {item.title}</a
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
					label: directoryName(p, $t)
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
			{#if open}
				<Button
					variant={backlogOpen ? 'secondary' : 'primary'}
					aria-expanded={backlogOpen}
					disabled={busy}
					onclick={toggleBacklog}
				>
					<Plus class="h-3.5 w-3.5" aria-hidden={true} />
					{$t('uxWork.cycles.addFromBacklog')}
				</Button>
			{/if}
		</div>

		{#if open && checked.length}
			<div class="flex flex-wrap items-end gap-2 rounded-control border border-line bg-surface p-2">
				<span aria-live="polite" class="text-support font-medium text-fg"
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
			</div>
		{/if}

		<div class="board" class:with-backlog={backlogOpen}>
			<div class="flex items-start gap-3 overflow-x-auto pb-2">
				{#each groups as group (group.state.key)}
					<!-- svelte-ignore a11y_no_static_element_interactions (All drop actions have button or select equivalents.) -->
					<section
						class={`min-w-[236px] max-w-[320px] flex-1 shrink-0 rounded-card border p-3 transition-colors ${
							dropColumn === group.state.key ? 'border-fg bg-surface' : 'border-line bg-surface'
						}`}
						ondragover={(e) => {
							if (dragging) {
								e.preventDefault();
								dropColumn = group.state.key;
							}
						}}
						ondragleave={(e) => {
							const current = e.currentTarget;
							const related = e.relatedTarget;
							if (
								current instanceof HTMLElement &&
								related instanceof Node &&
								current.contains(related)
							) {
								return;
							}
							if (dropColumn === group.state.key) dropColumn = null;
						}}
						ondrop={(e) => drop(e, group.state.key)}
					>
						<div class="mb-3 flex items-center justify-between">
							<h3 class="text-support font-semibold text-fg">
								{workflowStateLabel(group.state, $t)}
							</h3>
							<span class="rounded-full bg-raised px-2 py-0.5 text-meta font-medium text-fg-muted">
								{group.items.length}
							</span>
						</div>

						{#if group.items.length}
							<div class="max-h-[34rem] space-y-2.5 overflow-y-auto pr-0.5">
								{#each group.items as item (item.id)}
									{@const person = item.assignee_id ? peopleMap[item.assignee_id] : null}
									<div
										role="group"
										draggable={open && !busy}
										ondragstart={(e) => startDrag(e, item, 'member')}
										ondragend={() => {
											dragging = null;
											dropColumn = null;
										}}
										class={`group relative overflow-hidden rounded-control border border-line bg-raised p-3 transition hover:border-line-strong ${
											dragging?.item.id === item.id ? 'opacity-50' : ''
										}`}
									>
										<div
											class={`absolute inset-y-0 left-0 w-1 ${priorityBarClass(item.priority)}`}
										></div>
										<div class="ml-2 space-y-2">
											<div class="flex items-start gap-2">
												{#if open}
													<input
														type="checkbox"
														class="mt-1 shrink-0"
														aria-label={$t('cyclePage.selectItem', {
															values: { name: item.title }
														})}
														disabled={busy}
														checked={selected.has(item.id)}
														onchange={(e) =>
															e.currentTarget.checked
																? selected.add(item.id)
																: selected.delete(item.id)}
													/>
												{/if}
												<a
													class="line-clamp-2 min-w-0 flex-1 text-support font-medium text-fg hover:underline"
													title={item.identifier + ' · ' + item.title}
													href={resolve(
														'/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]',
														{
															workspaceId: workspace,
															projectId: cycle.project_id,
															issueId: item.id
														}
													)}
												>
													{item.title}
												</a>
											</div>

											{#if item.labels?.length}
												<div class="flex flex-wrap gap-1">
													{#each item.labels as lbl (lbl.id)}
														<Tag label={lbl.name} color={lbl.color} />
													{/each}
												</div>
											{/if}

											<div class="flex items-center justify-between gap-2">
												<div class="flex items-center gap-1.5">
													<Badge kind="priority" value={priorityValue(item.priority)} />
													<span class="font-mono text-meta text-fg-muted">{item.identifier}</span>
												</div>
												<div class="flex items-center gap-1.5">
													{#if open && options.length > 1}
														<label
															class="relative inline-flex items-center gap-1 rounded-control border border-line bg-surface px-1.5 py-0.5 text-caption text-fg-muted opacity-0 transition group-focus-within:opacity-100 group-hover:opacity-100 focus-within:border-fg focus-within:opacity-100 pointer-coarse:opacity-100"
														>
															<ArrowRightLeft class="h-3 w-3 shrink-0" aria-hidden={true} />
															<span>{$t('uxWork.cycles.move')}</span>
															<select
																class="absolute inset-0 h-full w-full cursor-pointer opacity-0 disabled:cursor-not-allowed"
																aria-label={$t('cyclePage.changeState', {
																	values: { name: item.title }
																})}
																disabled={busy || backlogBusy}
																value={item.state}
																onchange={(e) => {
																	const next = e.currentTarget.value;
																	e.currentTarget.value = item.state;
																	void setState(item, next);
																}}
															>
																{#if !options.some((o) => o.value === item.state)}
																	<option value={item.state}
																		>{workflowStateLabel({ key: item.state }, $t)}</option
																	>
																{/if}
																{#each options as opt (opt.value)}
																	<option value={opt.value}>{opt.label}</option>
																{/each}
															</select>
														</label>
													{/if}
													{#if person}
														<div class="flex items-center gap-1" title={person.name}>
															<Avatar name={person.name} size="sm" />
															{#if person.isBot}
																<BotIcon
																	class="h-3.5 w-3.5 text-fg-muted"
																	title={$t('admin.botBadge')}
																/>
															{/if}
														</div>
													{/if}
												</div>
											</div>
										</div>
									</div>
								{/each}
							</div>
						{:else}
							<div
								class="rounded-control border border-dashed border-input bg-raised p-4 text-center text-support text-fg-muted"
							>
								{$t('cyclePage.none')}
							</div>
						{/if}
					</section>
				{/each}

				{#if unknown.length > 0}
					<section class="w-72 shrink-0 rounded-card border border-line bg-surface p-3">
						<div class="mb-3 flex items-center justify-between">
							<h3 class="text-support font-semibold text-fg">{$t('cyclePage.unknown')}</h3>
							<span class="rounded-full bg-raised px-2 py-0.5 text-meta font-medium text-fg-muted">
								{unknown.length}
							</span>
						</div>
						<WindowList items={unknown} label={$t('cyclePage.unknown')}>
							{#snippet row(item)}{@render backlogLink(item)}{/snippet}
						</WindowList>
					</section>
				{/if}
			</div>

			{#if backlogOpen}
				<aside class="rounded-card border border-line bg-raised p-3">
					<div class="mb-2 flex items-center justify-between gap-2">
						<h3 class="text-support font-semibold text-fg">
							{$t('uxWork.cycles.backlogPoolTitle')}
						</h3>
						<button
							type="button"
							class="inline-flex h-7 w-7 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
							aria-label={$t('common.close')}
							onclick={() => (backlogOpen = false)}
						>
							<X class="h-4 w-4" aria-hidden={true} />
						</button>
					</div>
					<input
						class="mb-2 w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-label text-fg"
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
					{:else if matches.length}<WindowList
							items={matches}
							label={$t('uxWork.cycles.backlogPoolTitle')}
						>
							{#snippet row(item)}
								<div
									role="group"
									class="flex w-full items-center gap-2"
									draggable={!busy}
									ondragstart={(e) => startDrag(e, item, 'backlog')}
									ondragend={() => {
										dragging = null;
										dropColumn = null;
									}}
								>
									{@render backlogLink(item)}
									<Button
										size="sm"
										disabled={busy}
										aria-label={$t('cyclePage.addItem', { values: { name: item.title } })}
										onclick={() => membership([item], 'add')}>{$t('cyclePage.add')}</Button
									>
								</div>
							{/snippet}
						</WindowList>
					{:else}<p class="px-2 py-3 text-support text-fg-muted">{$t('issue.noMatched')}</p>{/if}
				</aside>
			{/if}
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
	@media (min-width: 900px) {
		.with-backlog {
			grid-template-columns: minmax(0, 1fr) minmax(15rem, 20rem);
		}
	}
	@media (max-width: 639px) {
		.board aside {
			grid-row: 1;
		}
	}
</style>
