<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import {
		workflowsApi,
		type WorkflowSummary,
		type WorkflowDetail,
		type WorkflowStateResponse
	} from '#lib/api/workflows.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Input from '#lib/components/Input.svelte';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import Card from '#lib/components/Card.svelte';

	const workspaceId = requireRouteParam(page.params.workspaceId, 'workspaceId');

	let workflows = $state<WorkflowSummary[]>([]);
	let loading = $state(true);
	let showCreateModal = $state(false);
	let showEditModal = $state(false);
	let showStatesModal = $state(false);
	let editingWorkflow = $state<WorkflowSummary | null>(null);
	let managingWorkflow = $state<WorkflowDetail | null>(null);
	// Every state mutation is refused for the system default workflow, so the modal offers
	// the controls only when they can succeed. Reading its states stays allowed.
	const statesReadOnly = $derived(managingWorkflow?.is_system_default ?? false);
	let saving = $state(false);
	let createForm = $state({ name: '', description: '' });
	let editForm = $state({ name: '', description: '' });
	let showStateForm = $state(false);
	let editingState = $state<WorkflowStateResponse | null>(null);
	let stateForm = $state({
		key: '',
		display_name: '',
		category: 'active',
		color: '#94a3b8',
		is_initial: false,
		is_terminal: false
	});
	let savingState = $state(false);
	let stateKeyTouched = $state(false);
	let draggingStateId = $state<string | null>(null);
	let dropTargetIdx = $state<number | null>(null);

	function slugifyStateKey(name: string): string {
		return name
			.trim()
			.toLowerCase()
			.replace(/[^a-z0-9]+/g, '_')
			.replace(/^_+|_+$/g, '');
	}

	onMount(async () => {
		await loadWorkflows();
	});

	async function loadWorkflows() {
		loading = true;
		const response = await workflowsApi.listByWorkspace(workspaceId);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else if (response.data) {
			workflows = response.data.items ?? [];
		}
		loading = false;
	}

	const createErrors = new FieldErrors<'name'>();
	const editErrors = new FieldErrors<'name'>();
	const stateErrors = new FieldErrors<'key' | 'display_name'>();

	function openCreateModal() {
		createErrors.clear();
		createForm = { name: '', description: '' };
		showCreateModal = true;
	}

	async function handleCreate() {
		createErrors.clear();
		if (!createForm.name.trim()) {
			createErrors.set('name', get(t)('workflow.nameRequired'));
			void focusFirstInvalid();
			return;
		}
		saving = true;
		const response = await workflowsApi.create(workspaceId, {
			name: createForm.name.trim(),
			description: createForm.description.trim() || undefined
		});
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('workflow.createSuccess'));
			showCreateModal = false;
			await loadWorkflows();
		}
		saving = false;
	}

	function openEditModal(wf: WorkflowSummary) {
		editErrors.clear();
		editingWorkflow = wf;
		editForm = { name: wf.name, description: wf.description };
		showEditModal = true;
	}

	async function handleEdit() {
		if (!editingWorkflow) return;
		editErrors.clear();
		if (!editForm.name.trim()) {
			editErrors.set('name', get(t)('workflow.nameRequired'));
			void focusFirstInvalid();
			return;
		}
		saving = true;
		const response = await workflowsApi.update(editingWorkflow.id, {
			name: editForm.name.trim(),
			description: editForm.description.trim() || undefined
		});
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('workflow.updateSuccess'));
			showEditModal = false;
			await loadWorkflows();
		}
		saving = false;
	}

	async function handleDelete(wf: WorkflowSummary) {
		const nameValues = { values: { name: wf.name } };
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('workflow.deleteTitle', nameValues),
				body: get(t)('workflow.deleteBody'),
				confirmLabel: get(t)('workflow.deleteAction', nameValues)
			}))
		)
			return;
		const response = await workflowsApi.delete(wf.id);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('workflow.deleteSuccess'));
			await loadWorkflows();
		}
	}

	async function openStatesModal(wf: WorkflowSummary) {
		const response = await workflowsApi.get(wf.id);
		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}
		managingWorkflow = response.data;
		showStateForm = false;
		editingState = null;
		stateForm = {
			key: '',
			display_name: '',
			category: 'active',
			color: '#94a3b8',
			is_initial: false,
			is_terminal: false
		};
		showStatesModal = true;
	}

	function openAddStateForm() {
		stateErrors.clear();
		editingState = null;
		stateKeyTouched = false;
		stateForm = {
			key: '',
			display_name: '',
			category: 'active',
			color: '#94a3b8',
			is_initial: false,
			is_terminal: false
		};
		showStateForm = true;
	}

	function openEditStateForm(state: WorkflowStateResponse) {
		stateErrors.clear();
		editingState = state;
		stateKeyTouched = true;
		stateForm = {
			key: state.key,
			display_name: state.display_name,
			category: state.category,
			color: state.color ?? '#94a3b8',
			is_initial: state.is_initial,
			is_terminal: state.is_terminal
		};
		showStateForm = true;
	}

	function cancelStateForm() {
		showStateForm = false;
		editingState = null;
	}

	async function handleSaveState() {
		if (!managingWorkflow) return;
		stateErrors.clear();
		if (!editingState && !stateForm.key.trim()) {
			stateErrors.set('key', get(t)('workflow.stateKeyRequired'));
		}
		if (!stateForm.display_name.trim()) {
			stateErrors.set('display_name', get(t)('workflow.displayNameRequired'));
		}
		if (stateErrors.any) {
			void focusFirstInvalid();
			return;
		}
		savingState = true;

		if (editingState) {
			const response = await workflowsApi.updateState(editingState.id, {
				display_name: stateForm.display_name.trim(),
				category: stateForm.category,
				color: stateForm.color,
				is_initial: stateForm.is_initial,
				is_terminal: stateForm.is_terminal
			});
			if (response.code !== 0) {
				toast.error(describeResult(response));
			} else {
				toast.success(get(t)('workflow.stateUpdateSuccess'));
				showStateForm = false;
				editingState = null;
				await refreshManagedWorkflow();
			}
		} else {
			const response = await workflowsApi.createState(managingWorkflow.id, {
				key: stateForm.key.trim(),
				display_name: stateForm.display_name.trim(),
				category: stateForm.category,
				color: stateForm.color,
				is_initial: stateForm.is_initial,
				is_terminal: stateForm.is_terminal
			});
			if (response.code !== 0) {
				toast.error(describeResult(response));
			} else {
				toast.success(get(t)('workflow.stateAddSuccess'));
				showStateForm = false;
				await refreshManagedWorkflow();
			}
		}

		savingState = false;
	}

	async function handleDeleteState(state: WorkflowStateResponse) {
		const nameValues = { values: { name: state.display_name } };
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('workflow.stateDeleteTitle', nameValues),
				body: get(t)('workflow.stateDeleteBody'),
				confirmLabel: get(t)('workflow.stateDeleteAction', nameValues)
			}))
		)
			return;
		const response = await workflowsApi.deleteState(state.id);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('workflow.stateDeleteSuccess'));
			await refreshManagedWorkflow();
		}
	}

	async function refreshManagedWorkflow() {
		if (!managingWorkflow) return;
		const response = await workflowsApi.get(managingWorkflow.id);
		if (response.code === 0 && response.data) {
			managingWorkflow = response.data;
		}
	}

	function handleDragStart(stateId: string) {
		if (statesReadOnly) return;
		draggingStateId = stateId;
	}

	function handleDragEnd() {
		draggingStateId = null;
		dropTargetIdx = null;
	}

	function handleDragOver(e: DragEvent) {
		if (statesReadOnly) return;
		e.preventDefault();
	}

	function handleDragEnter(idx: number) {
		if (statesReadOnly) return;
		dropTargetIdx = idx;
	}

	async function handleDrop(e: DragEvent, targetIdx: number) {
		e.preventDefault();
		if (statesReadOnly || !draggingStateId || !managingWorkflow) {
			draggingStateId = null;
			dropTargetIdx = null;
			return;
		}
		const states = [...managingWorkflow.states];
		const fromIdx = states.findIndex((s) => s.id === draggingStateId);
		if (fromIdx < 0 || fromIdx === targetIdx) {
			draggingStateId = null;
			dropTargetIdx = null;
			return;
		}
		const [moved] = states.splice(fromIdx, 1);
		states.splice(targetIdx, 0, moved);
		managingWorkflow = { ...managingWorkflow, states };
		draggingStateId = null;
		dropTargetIdx = null;
		const response = await workflowsApi.reorderStates(
			managingWorkflow.id,
			states.map((s) => s.id)
		);
		if (response.code !== 0) {
			toast.error(describeResult(response, get(t)('uxGuardrails.workflow.reorderFailed')));
			await refreshManagedWorkflow();
		}
	}
</script>

<div class="mx-auto max-w-5xl space-y-6 p-6">
	<PageHeader
		flush
		title={$t('workflow.title')}
		description={$t('workflow.subtitle')}
		primary={{
			id: 'primary',
			label: $t('workflow.newWorkflow'),
			kind: 'primary',
			run: openCreateModal
		}}
	/>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
			{$t('workflow.loading')}
		</div>
	{:else if workflows.length === 0}
		<div class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
			{$t('workflow.noWorkflows')}
		</div>
	{:else}
		<div class="space-y-4">
			{#each workflows as wf (wf.id)}
				<Card>
					<div class="flex items-start justify-between gap-4">
						<div class="min-w-0 flex-1">
							<div class="flex items-center gap-2 flex-wrap">
								<span class="text-subhead font-semibold text-fg">{wf.name}</span>
								{#if wf.is_system_default}
									<span
										class="inline-flex items-center rounded-full px-2.5 py-0.5 text-meta font-medium bg-surface text-fg"
									>
										{$t('workflow.systemDefault')}
									</span>
								{:else}
									<span
										class="inline-flex items-center rounded-full px-2.5 py-0.5 text-meta font-medium bg-surface text-fg"
									>
										{$t('workflow.custom')}
									</span>
								{/if}
							</div>
							{#if wf.description}
								<p class="mt-1 text-support text-fg-muted">{wf.description}</p>
							{/if}
							<p class="mt-1 text-meta text-fg-muted">
								{$t('workflow.stateCount', { values: { count: wf.state_count } })}
							</p>
						</div>
						<div class="flex items-center gap-2 shrink-0">
							<Button variant="secondary" size="sm" onclick={() => openStatesModal(wf)}
								>{$t('workflow.manageStates')}</Button
							>

							<Button
								variant="secondary"
								size="sm"
								disabled={wf.is_system_default}
								onclick={() => openEditModal(wf)}
							>
								{$t('common.edit')}
							</Button>
							<Button
								variant="danger-quiet"
								size="sm"
								disabled={wf.is_system_default}
								onclick={() => handleDelete(wf)}
							>
								{$t('common.delete')}
							</Button>
						</div>
					</div>
				</Card>
			{/each}
		</div>
	{/if}
</div>

<!-- Create Workflow Modal -->
<Modal bind:open={showCreateModal} title={$t('workflow.newWorkflow')}>
	<form
		novalidate
		onsubmit={(e) => {
			e.preventDefault();
			handleCreate();
		}}
		class="space-y-4"
	>
		<Input
			label={$t('workflow.name')}
			placeholder={$t('workflow.namePlaceholder')}
			bind:value={createForm.name}
			error={createErrors.get('name')}
			oninput={() => createErrors.clear('name')}
			required
		/>
		<div class="space-y-1">
			<label class="block text-support font-medium text-fg" for="create-wf-description">
				{$t('workflow.description')}
			</label>
			<textarea
				id="create-wf-description"
				class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg placeholder:text-fg-muted resize-y"
				placeholder={$t('workflow.descriptionPlaceholder')}
				bind:value={createForm.description}
				rows={3}></textarea>
		</div>
	</form>
	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showCreateModal = false)}
			>{$t('common.cancel')}</Button
		>

		<Button variant="primary" loading={saving} onclick={handleCreate}>{$t('common.create')}</Button>
	{/snippet}
</Modal>

<!-- Edit Workflow Modal -->
<Modal bind:open={showEditModal} title={$t('workflow.editWorkflow')}>
	<form
		novalidate
		onsubmit={(e) => {
			e.preventDefault();
			handleEdit();
		}}
		class="space-y-4"
	>
		<Input
			label={$t('workflow.name')}
			placeholder={$t('workflow.namePlaceholder')}
			bind:value={editForm.name}
			error={editErrors.get('name')}
			oninput={() => editErrors.clear('name')}
			required
		/>
		<div class="space-y-1">
			<label class="block text-support font-medium text-fg" for="edit-wf-description">
				{$t('workflow.description')}
			</label>
			<textarea
				id="edit-wf-description"
				class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg placeholder:text-fg-muted resize-y"
				placeholder={$t('workflow.descriptionPlaceholder')}
				bind:value={editForm.description}
				rows={3}></textarea>
		</div>
	</form>
	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showEditModal = false)}
			>{$t('common.cancel')}</Button
		>

		<Button variant="primary" loading={saving} onclick={handleEdit}>{$t('common.save')}</Button>
	{/snippet}
</Modal>

<!-- Manage States Modal -->
<Modal
	bind:open={showStatesModal}
	title={managingWorkflow
		? $t('workflow.manageStatesTitle', { values: { name: managingWorkflow.name } })
		: $t('workflow.manageStates')}
	maxWidthClass="max-w-3xl"
>
	{#if managingWorkflow}
		<div class="space-y-4">
			{#if managingWorkflow.states.length === 0}
				<p class="text-support text-fg-muted">{$t('workflow.noStates')}</p>
			{:else}
				<div class="overflow-x-auto rounded-control border border-line">
					<table class="w-full text-left text-support">
						<thead>
							<tr class="bg-nav">
								<th class="px-3 py-2 text-meta font-medium text-fg-muted w-10"></th>
								<th class="px-3 py-2 text-meta font-medium text-fg-muted w-8"
									>{$t('workflow.color')}</th
								>
								<th class="px-3 py-2 text-meta font-medium text-fg-muted"
									>{$t('workflow.stateKey')}</th
								>
								<th class="px-3 py-2 text-meta font-medium text-fg-muted"
									>{$t('workflow.displayName')}</th
								>
								<th class="px-3 py-2 text-meta font-medium text-fg-muted"
									>{$t('workflow.category')}</th
								>
								<th class="px-3 py-2 text-meta font-medium text-fg-muted">{$t('workflow.flags')}</th
								>
								<th class="px-3 py-2 text-meta font-medium text-fg-muted text-right"
									>{$t('workflow.actions')}</th
								>
							</tr>
						</thead>
						<tbody>
							{#each managingWorkflow.states as state, idx (state.id)}
								<tr
									class={`border-b border-line motion-safe:transition-colors ${draggingStateId === state.id ? 'opacity-40' : ''} ${dropTargetIdx === idx ? 'bg-surface' : 'bg-raised'}`}
									draggable={!statesReadOnly}
									ondragstart={() => handleDragStart(state.id)}
									ondragend={handleDragEnd}
									ondragover={handleDragOver}
									ondragenter={() => handleDragEnter(idx)}
									ondrop={(e) => void handleDrop(e, idx)}
								>
									<td
										class={`px-3 py-2 text-fg-muted select-none text-center ${statesReadOnly ? 'cursor-default opacity-40' : 'cursor-grab'}`}
										title={statesReadOnly ? undefined : $t('workflow.dragToReorder')}
									>
										{#if !statesReadOnly}
											<span class="text-subhead leading-none">⠿</span>
										{/if}
									</td>
									<td class="px-3 py-2">
										<span
											class="inline-block h-3 w-3 rounded-full"
											style={`background-color: ${state.color ?? '#94a3b8'}`}
										></span>
									</td>
									<td class="px-3 py-2 font-mono text-fg-muted">{state.key}</td>
									<td class="px-3 py-2 text-fg">{state.display_name}</td>
									<td class="px-3 py-2">
										{#if state.category === 'done'}
											<span
												class="inline-flex items-center rounded-full px-2.5 py-0.5 text-meta font-medium bg-success-soft text-success"
											>
												{$t('workflow.categoryDone')}
											</span>
										{:else}
											<span
												class="inline-flex items-center rounded-full px-2.5 py-0.5 text-meta font-medium bg-surface text-fg"
											>
												{$t('workflow.categoryActive')}
											</span>
										{/if}
									</td>
									<td class="px-3 py-2">
										<div class="flex gap-1 flex-wrap">
											{#if state.is_initial}
												<span
													class="inline-flex items-center rounded-full px-2 py-0.5 text-meta font-medium bg-warning-soft text-warning"
												>
													{$t('workflow.initial')}
												</span>
											{/if}
											{#if state.is_terminal}
												<span
													class="inline-flex items-center rounded-full px-2 py-0.5 text-meta font-medium bg-surface text-fg"
												>
													{$t('workflow.terminal')}
												</span>
											{/if}
										</div>
									</td>
									<td class="px-3 py-2 text-right">
										<div class="flex items-center justify-end gap-1">
											<Button
												variant="text"
												size="sm"
												disabled={statesReadOnly}
												onclick={() => openEditStateForm(state)}>{$t('common.edit')}</Button
											>
											<Button
												variant="danger-quiet"
												size="sm"
												disabled={statesReadOnly}
												onclick={() => handleDeleteState(state)}>{$t('common.delete')}</Button
											>
										</div>
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{/if}

			{#if statesReadOnly}
				<p class="text-support text-fg-muted">{$t('workflow.statesReadOnly')}</p>
			{:else if !showStateForm}
				<div>
					<Button variant="secondary" size="sm" onclick={openAddStateForm}
						>+ {$t('workflow.addState')}</Button
					>
				</div>
			{:else}
				<div class="rounded-control border border-line bg-surface p-4 space-y-3">
					<h3 class="text-support font-semibold text-fg">
						{editingState ? $t('workflow.editState') : $t('workflow.addState')}
					</h3>
					<div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
						<Input
							id="state-display-name"
							label={$t('workflow.displayName')}
							placeholder={$t('workflow.displayNamePlaceholder')}
							bind:value={stateForm.display_name}
							error={stateErrors.get('display_name')}
							oninput={() => {
								stateErrors.clear('display_name');
								if (!editingState && !stateKeyTouched) {
									stateForm.key = slugifyStateKey(stateForm.display_name);
									if (stateForm.key) stateErrors.clear('key');
								}
							}}
							required
						/>
						{#if !editingState}
							<Input
								id="state-key"
								label={$t('workflow.stateKey')}
								placeholder={$t('workflow.stateKeyPlaceholder')}
								bind:value={stateForm.key}
								error={stateErrors.get('key')}
								oninput={() => {
									stateKeyTouched = stateForm.key.trim().length > 0;
									stateErrors.clear('key');
								}}
								required
							/>
						{/if}
						<div class="space-y-1">
							<label class="block text-support font-medium text-fg" for="state-category">
								{$t('workflow.category')}
							</label>
							<select
								id="state-category"
								bind:value={stateForm.category}
								class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
							>
								<option value="active">{$t('workflow.categoryActive')}</option>
								<option value="done">{$t('workflow.categoryDone')}</option>
							</select>
						</div>
						<div class="space-y-1">
							<label class="block text-support font-medium text-fg" for="state-color">
								{$t('workflow.color')}
							</label>
							<input
								id="state-color"
								type="color"
								bind:value={stateForm.color}
								class="block h-9 w-full rounded-control border border-input bg-field px-1 py-1 cursor-pointer"
							/>
						</div>
					</div>
					<div class="flex gap-4">
						<label class="inline-flex items-center gap-2 text-support text-fg cursor-pointer">
							<input
								type="checkbox"
								bind:checked={stateForm.is_initial}
								class="h-4 w-4 rounded border-input accent-primary"
							/>
							{$t('workflow.isInitial')}
						</label>
						<label class="inline-flex items-center gap-2 text-support text-fg cursor-pointer">
							<input
								type="checkbox"
								bind:checked={stateForm.is_terminal}
								class="h-4 w-4 rounded border-input accent-primary"
							/>
							{$t('workflow.isTerminal')}
						</label>
					</div>
					<div class="flex gap-2">
						<Button variant="secondary" size="sm" onclick={cancelStateForm}
							>{$t('common.cancel')}</Button
						>
						<Button variant="primary" size="sm" loading={savingState} onclick={handleSaveState}
							>{$t('common.save')}</Button
						>
					</div>
				</div>
			{/if}
		</div>
	{/if}
	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showStatesModal = false)}
			>{$t('common.close')}</Button
		>
	{/snippet}
</Modal>
