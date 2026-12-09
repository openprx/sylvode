<svelte:options runes />

<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import Copy from '@lucide/svelte/icons/copy';
	import Plus from '@lucide/svelte/icons/plus';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import { apiClient } from '#lib/api/client.js';
	import { labelsApi, type Label } from '#lib/api/labels.js';
	import { projectsApi, type Project } from '#lib/api/projects.js';
	import {
		workflowsApi,
		type EffectiveWorkflow,
		type WorkflowSummary
	} from '#lib/api/workflows.js';
	import { copyText } from '#lib/clipboard.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import ProjectSettingsShell from '#lib/project/settings/ProjectSettingsShell.svelte';
	import PaymentGatewaysPanel from '#lib/payments/PaymentGatewaysPanel.svelte';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import DestructiveDialog from '#lib/ui/dialog/DestructiveDialog.svelte';
	import IconButton from '#lib/ui/icon-button/IconButton.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import { swatchColor } from '#lib/ui/select/listbox.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';

	let { data }: { data: { workspaceId: string; projectId: string } } = $props();

	const INHERIT_WORKFLOW = '__inherit__';
	const makeHex = (digits: string): string => `${String.fromCharCode(35)}${digits}`;
	const LABEL_PRESETS = [
		{ hex: makeHex('2563eb'), key: 'blue' },
		{ hex: makeHex('16a34a'), key: 'green' },
		{ hex: makeHex('d97706'), key: 'amber' },
		{ hex: makeHex('dc2626'), key: 'red' },
		{ hex: makeHex('7c3aed'), key: 'purple' },
		{ hex: makeHex('0891b2'), key: 'cyan' }
	] as const;

	let phase = $state<'loading' | 'ready' | 'notFound' | 'failed'>('loading');
	let loadProblem = $state('');
	let project = $state<Project | null>(null);

	let name = $state('');
	let description = $state('');
	let nameError = $state('');
	let savingBasic = $state(false);

	let effectiveWorkflow = $state<EffectiveWorkflow | null>(null);
	let workspaceWorkflows = $state<WorkflowSummary[]>([]);
	let selectedWorkflowId = $state<string>(INHERIT_WORKFLOW);
	let savedWorkflowId = $state<string>(INHERIT_WORKFLOW);
	let savingWorkflow = $state(false);

	let labels = $state<Label[]>([]);
	let newLabelName = $state('');
	let newLabelColor = $state<string>(LABEL_PRESETS[0].hex);
	let creatingLabel = $state(false);
	let deletingLabelId = $state<string | null>(null);

	let deleteOpen = $state(false);
	let deleteConfirmInput = $state('');
	let deletingProject = $state(false);

	const basicDirty = $derived(
		project !== null &&
			(name.trim() !== project.name || description.trim() !== (project.description ?? '').trim())
	);
	const workflowDirty = $derived(selectedWorkflowId !== savedWorkflowId);
	function localizeWorkflowName(wfName: string, isSystemDefault: boolean): string {
		if (isSystemDefault && wfName.trim().toLowerCase() === 'default workflow') {
			return $t('uxP4.projectSettings.systemDefaultName');
		}
		return wfName;
	}

	const workflowOptions = $derived([
		{ value: INHERIT_WORKFLOW, label: $t('uxP4.projectSettings.workflowInherit') },
		...workspaceWorkflows.map((wf) => ({
			value: wf.id,
			label: localizeWorkflowName(wf.name, wf.is_system_default)
		}))
	]);
	const deleteNameMatches = $derived(
		project !== null && deleteConfirmInput.trim() === project.name
	);

	function workflowSourceLabel(source: string): string {
		if (source === 'project') return $t('uxP4.projectSettings.workflowSourceProject');
		if (source === 'workspace') return $t('uxP4.projectSettings.workflowSourceWorkspace');
		return $t('uxP4.projectSettings.workflowSourceSystem');
	}

	async function loadAll(): Promise<void> {
		phase = 'loading';
		loadProblem = '';
		const [projRes, effRes, wfRes, labelRes] = await Promise.all([
			projectsApi.get(data.projectId),
			workflowsApi.getEffectiveByProject(data.projectId),
			workflowsApi.listByWorkspace(data.workspaceId),
			labelsApi.list(data.workspaceId)
		]);

		if (projRes.code !== 0 || !projRes.data) {
			if (projRes.code === 404 || projRes.error_code === 'not_found') {
				phase = 'notFound';
			} else {
				loadProblem = describeResult(projRes);
				phase = 'failed';
			}
			return;
		}

		project = projRes.data;
		name = projRes.data.name;
		description = projRes.data.description ?? '';
		nameError = '';

		workspaceWorkflows = wfRes.code === 0 && wfRes.data ? (wfRes.data.items ?? []) : [];
		if (effRes.code === 0 && effRes.data) {
			effectiveWorkflow = effRes.data;
			const nextWf = effRes.data.source === 'project' ? effRes.data.workflow_id : INHERIT_WORKFLOW;
			selectedWorkflowId = nextWf;
			savedWorkflowId = nextWf;
		} else {
			effectiveWorkflow = null;
			selectedWorkflowId = INHERIT_WORKFLOW;
			savedWorkflowId = INHERIT_WORKFLOW;
		}

		labels = labelRes.code === 0 && labelRes.data ? (labelRes.data.items ?? []) : [];
		phase = 'ready';
	}

	$effect(() => {
		void data.workspaceId;
		void data.projectId;
		void loadAll();
	});

	async function saveBasic(): Promise<void> {
		if (!project) return;
		const trimmedName = name.trim();
		if (!trimmedName) {
			nameError = $t('uxP4.projectSettings.nameRequired');
			return;
		}
		nameError = '';
		savingBasic = true;
		const res = await projectsApi.update(project.id, {
			name: trimmedName,
			description: description.trim(),
			expected_updated_at: project.updated_at
		});
		savingBasic = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		project = res.data;
		name = res.data.name;
		description = res.data.description ?? '';
		toast.success($t('uxP4.projectSettings.saved'));
		void projectOptionsStore.ensureWorkspaceLoaded(data.workspaceId, true);
	}

	async function copyKey(): Promise<void> {
		if (!project) return;
		if (await copyText(project.key)) {
			toast.success($t('uxP4.projectSettings.keyCopied'));
		}
	}

	async function saveWorkflow(): Promise<void> {
		if (!project) return;
		savingWorkflow = true;
		const targetId = selectedWorkflowId === INHERIT_WORKFLOW ? null : selectedWorkflowId;
		const res = await workflowsApi.setProjectWorkflow(project.id, targetId);
		savingWorkflow = false;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		savedWorkflowId = selectedWorkflowId;
		toast.success($t('uxP4.projectSettings.workflowSaved'));
		const effRes = await workflowsApi.getEffectiveByProject(project.id);
		if (effRes.code === 0 && effRes.data) effectiveWorkflow = effRes.data;
	}

	async function createLabel(): Promise<void> {
		const trimmed = newLabelName.trim();
		if (!trimmed || creatingLabel) return;
		creatingLabel = true;
		const res = await labelsApi.create(data.workspaceId, {
			name: trimmed,
			color: newLabelColor
		});
		creatingLabel = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		labels = [...labels, res.data];
		newLabelName = '';
		toast.success($t('uxP4.projectSettings.labelCreated'));
	}

	async function deleteLabel(label: Label): Promise<void> {
		const ok = await confirmAction({
			tone: 'destructive',
			title: get(t)('uxP4.projectSettings.labelDeleteTitle', { values: { name: label.name } }),
			body: get(t)('uxP4.projectSettings.labelDeleteBody'),
			confirmLabel: get(t)('uxP4.projectSettings.labelDeleteConfirm')
		});
		if (!ok) return;
		deletingLabelId = label.id;
		const res = await apiClient.delete<null>(`/api/v1/labels/${encodeURIComponent(label.id)}`);
		deletingLabelId = null;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		labels = labels.filter((item) => item.id !== label.id);
		toast.success($t('uxP4.projectSettings.labelDeleted'));
	}

	function openDeleteDialog(): void {
		deleteConfirmInput = '';
		deleteOpen = true;
	}

	async function confirmDeleteProject(): Promise<void> {
		if (!project || !deleteNameMatches || deletingProject) return;
		deletingProject = true;
		const res = await projectsApi.delete(project.id);
		deletingProject = false;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		deleteOpen = false;
		toast.success($t('uxP4.projectSettings.deleteSuccess'));
		void projectOptionsStore.ensureWorkspaceLoaded(data.workspaceId, true);
		void goto(
			resolve('/(app)/workspace/[workspaceId]/projects', { workspaceId: data.workspaceId })
		);
	}
</script>

<ProjectSettingsShell
	title={$t('uxP4.projectSettings.title')}
	description={$t('uxP4.projectSettings.description')}
	testId="project-general-settings"
>
	{#if phase === 'loading'}
		<StateBlock kind="loading" thing={$t('uxP4.projectSettings.thing')} />
	{:else if phase === 'notFound'}
		<StateBlock
			kind="notFound"
			object={$t('workbench.project').toLowerCase()}
			place={$t('workbench.projects').toLowerCase()}
			action={{
				run: () =>
					goto(
						resolve('/(app)/workspace/[workspaceId]/projects', { workspaceId: data.workspaceId })
					)
			}}
		/>
	{:else if phase === 'failed' || !project}
		<StateBlock
			kind="loadFailed"
			thing={$t('uxP4.projectSettings.thing')}
			message={loadProblem || undefined}
			action={{ run: () => void loadAll() }}
		/>
	{:else}
		<!-- Basic Information -->
		<section class="settings-card">
			<header class="card-head">
				<h2>{$t('uxP4.projectSettings.basicTitle')}</h2>
				<p class="card-desc">{$t('uxP4.projectSettings.basicDescription')}</p>
			</header>

			<div class="field-grid">
				<TextField
					label={$t('uxP4.projectSettings.nameLabel')}
					bind:value={name}
					required
					error={nameError || undefined}
					oninput={() => (nameError = '')}
				/>

				<div class="key-field">
					<span class="field-label">{$t('uxP4.projectSettings.keyLabel')}</span>
					<div class="key-box">
						<code class="key-code">{project.key}</code>
						<IconButton
							icon={Copy}
							label={$t('uxP4.projectSettings.copyKey')}
							onclick={() => void copyKey()}
						/>
					</div>
					<p class="field-hint">
						{$t('uxP4.projectSettings.keyHelper', { values: { key: project.key } })}
					</p>
				</div>
			</div>

			<Textarea
				label={$t('uxP4.projectSettings.descriptionLabel')}
				placeholder={$t('uxP4.projectSettings.descriptionPlaceholder')}
				bind:value={description}
				rows={3}
			/>

			<div class="card-actions">
				<Button
					variant="primary"
					loading={savingBasic}
					loadingLabel={$t('uxP4.projectSettings.saving')}
					disabled={!basicDirty}
					onclick={() => void saveBasic()}
				>
					{$t('uxP4.projectSettings.saveBasic')}
				</Button>
			</div>
		</section>

		<!-- Workflow -->
		<section class="settings-card">
			<header class="card-head">
				<h2>{$t('uxP4.projectSettings.workflowTitle')}</h2>
				<p class="card-desc">{$t('uxP4.projectSettings.workflowDescription')}</p>
			</header>

			{#if effectiveWorkflow}
				<div class="workflow-active">
					<StatusChip tone="neutral">
						{$t('uxP4.projectSettings.workflowCurrentSource', {
							values: {
								name: localizeWorkflowName(
									effectiveWorkflow.name,
									effectiveWorkflow.source === 'system'
								),
								source: workflowSourceLabel(effectiveWorkflow.source)
							}
						})}
					</StatusChip>
				</div>
			{/if}

			<div class="workflow-row">
				<div class="workflow-select">
					<Select
						label={$t('uxP4.projectSettings.workflowLabel')}
						value={selectedWorkflowId}
						options={workflowOptions}
						onchange={(v) => {
							if (v) selectedWorkflowId = v;
						}}
					/>
				</div>
				<Button
					variant="secondary"
					loading={savingWorkflow}
					disabled={!workflowDirty}
					onclick={() => void saveWorkflow()}
				>
					{$t('uxP4.projectSettings.saveWorkflow')}
				</Button>
			</div>
		</section>

		<!-- Project Labels -->
		<section class="settings-card">
			<header class="card-head">
				<h2>{$t('uxP4.projectSettings.labelsTitle')}</h2>
				<p class="card-desc">{$t('uxP4.projectSettings.labelsDescription')}</p>
			</header>

			<form
				class="label-create"
				onsubmit={(e) => {
					e.preventDefault();
					void createLabel();
				}}
			>
				<div class="label-input">
					<TextField
						label={$t('uxP4.projectSettings.labelsTitle')}
						placeholder={$t('uxP4.projectSettings.labelNamePlaceholder')}
						bind:value={newLabelName}
					/>
				</div>
				<div class="label-color-group">
					<div
						class="preset-dots"
						role="radiogroup"
						aria-label={$t('uxP4.projectSettings.labelColorLabel')}
					>
						{#each LABEL_PRESETS as preset (preset.hex)}
							{@const selected = newLabelColor.toLowerCase() === preset.hex.toLowerCase()}
							{@const colorLabel = $t(`uxP4.projectSettings.colorNames.${preset.key}`)}
							<button
								type="button"
								role="radio"
								class="preset-dot"
								class:active={selected}
								title={colorLabel}
								aria-label={colorLabel}
								aria-checked={selected}
								style:background={swatchColor(preset.hex) ?? preset.hex}
								onclick={() => (newLabelColor = preset.hex)}
							></button>
						{/each}
					</div>
					<label class="color-picker" title={$t('uxP4.projectSettings.labelColorLabel')}>
						<input
							type="color"
							bind:value={newLabelColor}
							aria-label={$t('uxP4.projectSettings.labelColorLabel')}
						/>
						<span class="color-dot" style:background={swatchColor(newLabelColor) ?? newLabelColor}
						></span>
					</label>
				</div>
				<Button
					variant="secondary"
					type="submit"
					loading={creatingLabel}
					disabled={newLabelName.trim().length === 0}
				>
					<Plus size={14} aria-hidden="true" />
					{$t('uxP4.projectSettings.addLabel')}
				</Button>
			</form>

			{#if labels.length === 0}
				<p class="empty-note">{$t('uxP4.projectSettings.labelEmpty')}</p>
			{:else}
				<ul class="label-list">
					{#each labels as label (label.id)}
						<li class="label-item">
							<span
								class="swatch"
								style:background={swatchColor(label.color) ?? 'var(--rf-primary)'}
								aria-hidden="true"
							></span>
							<span class="label-name">{label.name}</span>
							<IconButton
								icon={Trash2}
								label={$t('uxP4.projectSettings.labelDeleteConfirm')}
								disabled={deletingLabelId === label.id}
								onclick={() => void deleteLabel(label)}
							/>
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		<!-- Real Payment Gateways -->
		<PaymentGatewaysPanel workspaceId={data.workspaceId} projectId={project.id} />

		<!-- Danger Zone -->
		<section class="settings-card danger-card">
			<header class="card-head">
				<h2 class="danger-title">{$t('uxP4.projectSettings.dangerTitle')}</h2>
				<p class="card-desc">{$t('uxP4.projectSettings.dangerDescription')}</p>
			</header>
			<div>
				<Button variant="danger" onclick={openDeleteDialog} data-testid="delete-project-open">
					{$t('uxP4.projectSettings.deleteProject')}
				</Button>
			</div>
		</section>

		<DestructiveDialog
			open={deleteOpen}
			title={$t('uxP4.projectSettings.deleteDialogTitle', { values: { name: project.name } })}
			confirmLabel={$t('uxP4.projectSettings.deleteAction')}
			busyLabel={$t('uxP4.projectSettings.deleting')}
			busy={deletingProject}
			confirmDisabled={!deleteNameMatches}
			confirmDisabledReason={$t('uxP4.projectSettings.deleteConfirmMismatch')}
			onconfirm={() => void confirmDeleteProject()}
			onclose={() => (deleteOpen = false)}
			testId="delete-project-dialog"
		>
			<div class="delete-body">
				<p class="delete-copy">
					{$t('uxP4.projectSettings.deleteDialogBody', { values: { name: project.name } })}
				</p>
				<TextField
					label={$t('uxP4.projectSettings.deleteConfirmLabel')}
					placeholder={project.name}
					bind:value={deleteConfirmInput}
					autocomplete="off"
				/>
			</div>
		</DestructiveDialog>
	{/if}
</ProjectSettingsShell>

<style>
	.settings-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.danger-card {
		border-color: var(--rf-danger);
	}
	.card-head {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-1);
	}
	h2 {
		margin: 0;
		font-size: var(--rf-size-subhead);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.danger-title {
		color: var(--rf-danger);
	}
	.card-desc {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.field-grid {
		display: grid;
		grid-template-columns: 1fr;
		gap: var(--rf-space-5);
	}
	@media (min-width: 640px) {
		.field-grid {
			grid-template-columns: 1fr 240px;
		}
	}
	.key-field {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.field-label {
		color: var(--rf-text);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
	}
	.key-box {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-2);
		height: var(--rf-control-height);
		padding: 0 var(--rf-space-2) 0 var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-input);
		background: var(--rf-bg);
	}
	.key-code {
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.field-hint {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
	}
	.card-actions {
		display: flex;
		justify-content: flex-end;
	}
	.workflow-active {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.workflow-row {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-end;
		gap: var(--rf-space-4);
	}
	.workflow-select {
		flex: 1;
		min-width: 220px;
	}
	.label-create {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-end;
		gap: var(--rf-space-3);
	}
	.label-input {
		flex: 1;
		min-width: 200px;
	}
	.label-color-group {
		display: flex;
		align-items: center;
		gap: var(--rf-space-2);
		height: var(--rf-control-height);
	}
	.preset-dots {
		display: flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.preset-dot {
		width: 20px;
		height: 20px;
		padding: 0;
		border: 2px solid transparent;
		border-radius: var(--rf-radius-full);
		cursor: pointer;
	}
	.preset-dot.active {
		border-color: var(--rf-text);
		transform: scale(1.1);
	}
	.color-picker {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		cursor: pointer;
	}
	.color-picker input {
		position: absolute;
		inset: 0;
		opacity: 0;
		cursor: pointer;
	}
	.color-dot {
		width: 16px;
		height: 16px;
		border-radius: var(--rf-radius-xs);
	}
	.label-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.label-item {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		padding: var(--rf-space-1) var(--rf-space-2) var(--rf-space-1) var(--rf-space-3);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-full);
		background: var(--rf-bg);
	}
	.swatch {
		width: 10px;
		height: 10px;
		border-radius: var(--rf-radius-full);
		flex: none;
	}
	.label-name {
		font-size: var(--rf-size-secondary);
		color: var(--rf-text);
	}
	.empty-note {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.delete-body {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.delete-copy {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
	}
</style>
