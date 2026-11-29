<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import Modal from '#lib/components/Modal.svelte';
	import { milestonesApi, type Milestone, type MilestoneCandidate } from '#lib/api/milestones.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { projectsApi, type Project } from '#lib/api/projects.js';
	import { workflowStateLabel } from '#lib/utils/workflow-state.js';
	import { directoryName } from '#lib/people/display.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmMoves, selectionLimit } from './selection.js';
	import { milestoneFailureMessage } from './rules.js';

	let {
		workspaceId,
		milestone,
		open = $bindable(true),
		onsaved
	}: {
		workspaceId: string;
		milestone: Milestone;
		open: boolean;
		onsaved: () => void;
	} = $props();
	let projects = $state<Project[]>([]);
	let members = $state<WorkspaceMember[]>([]);
	let project = $state(''),
		stateFilter = $state(''),
		assignee = $state(''),
		search = $state('');
	let page = $state(1),
		more = $state(false),
		loading = $state(true),
		busy = $state(false);
	let rows = $state<MilestoneCandidate[]>([]),
		selected = $state<MilestoneCandidate[]>([]);
	let error = $state(''),
		searchError = $state(''),
		refresh = $state(0);
	const fieldClass =
		'w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg';
	const buttonClass =
		'rounded-control border border-line px-3 py-2 text-label hover:bg-surface disabled:opacity-50';

	onMount(() => {
		let active = true;
		void (async () => {
			const list: Project[] = [];
			for (let index = 1; active; index++) {
				const result = await projectsApi.list(workspaceId, { page: index, per_page: 100 });
				if (!active) return;
				if (result.code || !result.data) {
					error = describeResult(result);
					break;
				}
				list.push(...result.data.items);
				if (index >= result.data.total_pages || !result.data.items.length) break;
			}
			if (active) projects = list;
		})();
		void membersApi.list(workspaceId).then((result) => {
			if (!active) return;
			if (result.code || !result.data) error = describeResult(result);
			else members = result.data.items;
		});
		return () => {
			active = false;
		};
	});

	$effect(() => {
		const params = {
			exclude_milestone_id: milestone.id,
			project_id: project,
			state: stateFilter.trim(),
			assignee_id: assignee,
			search: search.trim(),
			page
		};
		const workspace = workspaceId;
		void refresh;
		let active = true;
		loading = true;
		searchError = '';
		const timer = setTimeout(async () => {
			const result = await milestonesApi.candidates(workspace, params);
			if (!active) return;
			rows = result.data?.items ?? [];
			more = result.data?.has_more ?? false;
			if (result.code) searchError = describeResult(result);
			loading = false;
		}, 150);
		return () => {
			active = false;
			clearTimeout(timer);
		};
	});

	function toggle(row: MilestoneCandidate) {
		if (selected.some((item) => item.id === row.id))
			selected = selected.filter((item) => item.id !== row.id);
		else if (selected.length < selectionLimit) selected = [...selected, row];
	}

	async function submit() {
		if (busy || !selected.length) return;
		busy = true;
		try {
			const batch = selected;
			if (
				!(await confirmMoves(
					$t,
					milestone.name,
					batch.flatMap((item) => (item.milestone_name ? [item.milestone_name] : []))
				))
			)
				return;
			const result = await milestonesApi.setItems(
				workspaceId,
				milestone.id,
				batch.map((item) => ({ work_item_id: item.id, from: item.milestone_id }))
			);
			if (result.code) {
				if (result.error_code === 'milestone_selection_changed') {
					selected = [];
					refresh++;
					error = $t('milestones.selection.changed');
				} else error = milestoneFailureMessage($t, result);
				return;
			}
			toast.success($t('milestones.selection.updated'));
			open = false;
			onsaved();
		} finally {
			busy = false;
		}
	}
</script>

{#snippet footer()}
	<span class="mr-auto text-support text-fg-muted" aria-live="polite"
		>{$t('milestones.selection.selected', { values: { count: selected.length } })}</span
	>
	<button class={buttonClass} onclick={() => (open = false)}>{$t('common.cancel')}</button>
	<button
		class="rounded-control rf-filled bg-primary px-4 py-2 text-label text-on-primary disabled:opacity-50"
		disabled={busy || !selected.length}
		onclick={submit}>{$t('milestones.selection.link')}</button
	>
{/snippet}
<Modal bind:open title={$t('milestones.selection.link')} maxWidthClass="max-w-2xl" {footer} {error}>
	<div class="space-y-3">
		<label class="block space-y-1 text-support"
			>{$t('common.search')}
			<input
				class={fieldClass}
				type="search"
				placeholder={$t('milestones.selection.searchHint')}
				bind:value={search}
				oninput={() => (page = 1)}
			/>
		</label>
		<div class="grid gap-2 sm:grid-cols-3">
			<label class="space-y-1 text-support"
				>{$t('milestones.selection.project')}
				<select class={fieldClass} bind:value={project} onchange={() => (page = 1)}
					><option value="">{$t('issue.all')}</option>
					{#each projects as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
				</select>
			</label>
			<label class="space-y-1 text-support"
				>{$t('common.status')}
				<input
					class={fieldClass}
					bind:value={stateFilter}
					oninput={() => (page = 1)}
					list="milestone-state-keys"
					placeholder={$t('milestones.selection.stateHint')}
				/>
				<datalist id="milestone-state-keys"
					>{#each ['backlog', 'todo', 'in_progress', 'done'] as key (key)}<option value={key}
						></option>{/each}</datalist
				>
			</label>
			<label class="space-y-1 text-support"
				>{$t('common.assignee')}
				<select class={fieldClass} bind:value={assignee} onchange={() => (page = 1)}
					><option value="">{$t('issue.all')}</option>
					{#each members as m (m.user_id)}<option value={m.user_id}>{directoryName(m, $t)}</option
						>{/each}
				</select>
			</label>
		</div>
		<div
			class="max-h-72 min-h-24 divide-y divide-line overflow-y-auto rounded-control border border-line"
			aria-busy={loading}
		>
			{#if loading}<p class="p-3 text-support text-fg-muted">{$t('common.loading')}</p>
			{:else if searchError}<p role="alert" class="p-3 text-support text-danger">
					{searchError}
					<button class={buttonClass} onclick={() => refresh++}>{$t('common.retry')}</button>
				</p>
			{:else}
				{#each rows as row (row.id)}
					{@const checked = selected.some((item) => item.id === row.id)}
					<label class="flex cursor-pointer items-center gap-3 px-3 py-2 hover:bg-surface">
						<input
							type="checkbox"
							{checked}
							disabled={busy || (!checked && selected.length >= selectionLimit)}
							onchange={() => toggle(row)}
						/>
						<span class="min-w-0 flex-1"
							><span class="block text-label font-medium text-fg">{row.title}</span>
							<span class="block text-meta text-fg-muted"
								>{row.identifier} · {row.project_name} · {workflowStateLabel(
									{ key: row.state },
									$t
								)}</span
							></span
						>
						{#if row.milestone_name}<span class="rounded bg-surface px-2 py-1 text-meta"
								>{row.milestone_name}</span
							>{/if}
					</label>
				{:else}<p class="p-3 text-support text-fg-muted">{$t('issue.noMatched')}</p>{/each}
			{/if}
		</div>
		<div class="flex items-center justify-between gap-2 text-support text-fg-muted">
			<button class={buttonClass} disabled={loading || page === 1} onclick={() => page--}
				>{$t('issue.prevPage')}</button
			>
			{$t('milestones.selection.page', { values: { page } })}
			<button class={buttonClass} disabled={loading || !more} onclick={() => page++}
				>{$t('issue.nextPage')}</button
			>
		</div>
		{#if selected.length >= selectionLimit}<p class="text-support">
				{$t('milestones.selection.limit')}
			</p>{/if}
	</div>
</Modal>
