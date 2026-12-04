<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import {
		proposalTemplatesApi,
		type ProposalTemplate,
		type CreateProposalTemplateInput,
		type UpdateProposalTemplateInput
	} from '#lib/api/proposal-templates.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { groupProjectOptionsByWorkspace } from '#lib/utils/project-options.js';

	const TEMPLATE_TYPES = [
		'feature',
		'architecture',
		'priority',
		'resource',
		'governance',
		'bugfix'
	] as const;

	const projects = $derived($projectOptionsStore.items);
	const groupedProjects = $derived.by(() => groupProjectOptionsByWorkspace(projects));
	let selectedProjectId = $state('');
	let templates = $state<ProposalTemplate[]>([]);
	let loading = $state(true);
	let saving = $state(false);

	let editingId = $state('');
	let formName = $state('');
	let formDescription = $state('');
	let formTemplateType = $state('governance');
	let formDefaultTitle = $state('');
	let formDefaultDomainsText = $state('governance');
	let formBodyTemplate = $state('');
	let extraContentFields = $state<Record<string, unknown>>({});
	let formContentText = $state(
		'{\n  "title": "",\n  "proposal_type": "governance",\n  "content": "",\n  "domains": [\n    "governance"\n  ]\n}'
	);
	let formIsDefault = $state(false);
	let formIsActive = $state(true);

	const parsedDomains = $derived.by(() =>
		formDefaultDomainsText
			.split(/[,，]/)
			.map((item) => item.trim())
			.filter(Boolean)
	);

	const isKnownType = $derived(
		TEMPLATE_TYPES.includes(formTemplateType as (typeof TEMPLATE_TYPES)[number])
	);

	onMount(() => {
		void init();
	});

	async function init() {
		loading = true;
		await projectOptionsStore.ensureLoaded();
		if (projects.length > 0) {
			selectedProjectId = projects[0].id;
			await loadTemplates();
		}
		loading = false;
	}

	async function loadTemplates() {
		if (!selectedProjectId) {
			templates = [];
			return;
		}
		const res = await proposalTemplatesApi.list({ project_id: selectedProjectId });
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('proposalTemplates.loadFailed')));
			templates = [];
			return;
		}
		templates = res.data.items ?? [];
	}

	function buildContentObject(): Record<string, unknown> {
		return {
			...extraContentFields,
			title: formDefaultTitle.trim(),
			proposal_type: formTemplateType.trim() || 'governance',
			content: formBodyTemplate,
			domains: parsedDomains
		};
	}

	function syncJsonFromFields() {
		formContentText = JSON.stringify(buildContentObject(), null, 2);
	}

	function hydrateFieldsFromObject(content: Record<string, unknown>, fallbackType: string) {
		const { title, proposal_type, content: body, domains, ...rest } = content;
		extraContentFields = rest;
		formDefaultTitle = typeof title === 'string' ? title : '';
		if (typeof proposal_type === 'string' && proposal_type.trim()) {
			formTemplateType = proposal_type.trim();
		} else {
			formTemplateType = fallbackType || 'governance';
		}
		formBodyTemplate = typeof body === 'string' ? body : '';
		if (Array.isArray(domains)) {
			formDefaultDomainsText = domains
				.map((item) => String(item).trim())
				.filter(Boolean)
				.join(', ');
		} else {
			formDefaultDomainsText = '';
		}
		formContentText = JSON.stringify(content, null, 2);
	}

	function applyRawJsonToFields() {
		const parsed = parseContent();
		if (!parsed) return;
		hydrateFieldsFromObject(parsed, formTemplateType);
		toast.success(get(t)('governanceUi.templates.jsonApplied'));
	}

	function resetForm() {
		editingId = '';
		formName = '';
		formDescription = '';
		formTemplateType = 'governance';
		formDefaultTitle = '';
		formDefaultDomainsText = 'governance';
		formBodyTemplate = '';
		extraContentFields = {};
		formIsDefault = false;
		formIsActive = true;
		syncJsonFromFields();
	}

	function startCreate() {
		resetForm();
	}

	function startEdit(item: ProposalTemplate) {
		editingId = item.id;
		formName = item.name;
		formDescription = item.description || '';
		formTemplateType = item.template_type || 'governance';
		hydrateFieldsFromObject(item.content ?? {}, formTemplateType);
		formIsDefault = item.is_default;
		formIsActive = item.is_active;
	}

	function parseContent(): Record<string, unknown> | null {
		try {
			const parsed = JSON.parse(formContentText);
			if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
				toast.error(get(t)('proposalTemplates.contentInvalid'));
				return null;
			}
			return parsed as Record<string, unknown>;
		} catch {
			toast.error(get(t)('proposalTemplates.contentInvalid'));
			return null;
		}
	}

	async function submitForm() {
		if (!selectedProjectId) {
			toast.error(get(t)('proposalTemplates.projectRequired'));
			return;
		}
		if (formName.trim().length < 2) {
			toast.error(get(t)('proposalTemplates.nameRequired'));
			return;
		}
		const contentObj = buildContentObject();
		formContentText = JSON.stringify(contentObj, null, 2);

		saving = true;
		if (editingId) {
			const payload: UpdateProposalTemplateInput = {
				name: formName.trim(),
				description: formDescription.trim() || undefined,
				template_type: formTemplateType.trim(),
				content: contentObj,
				is_default: formIsDefault,
				is_active: formIsActive
			};
			const res = await proposalTemplatesApi.update(editingId, payload);
			saving = false;
			if (res.code !== 0) {
				toast.error(describeResult(res, get(t)('proposalTemplates.updateFailed')));
				return;
			}
			toast.success(get(t)('proposalTemplates.updateSuccess'));
		} else {
			const payload: CreateProposalTemplateInput = {
				project_id: selectedProjectId,
				name: formName.trim(),
				description: formDescription.trim() || undefined,
				template_type: formTemplateType.trim(),
				content: contentObj,
				is_default: formIsDefault,
				is_active: formIsActive
			};
			const res = await proposalTemplatesApi.create(payload);
			saving = false;
			if (res.code !== 0) {
				toast.error(describeResult(res, get(t)('proposalTemplates.createFailed')));
				return;
			}
			toast.success(get(t)('proposalTemplates.createSuccess'));
		}

		resetForm();
		await loadTemplates();
	}

	async function removeTemplate(item: ProposalTemplate) {
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('proposalTemplates.deleteTitle', { values: { name: item.name } }),
				body: get(t)('proposalTemplates.deleteBody'),
				confirmLabel: get(t)('proposalTemplates.deleteAction', { values: { name: item.name } })
			}))
		) {
			return;
		}
		const res = await proposalTemplatesApi.delete(item.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('proposalTemplates.deleteFailed')));
			return;
		}
		toast.success(get(t)('proposalTemplates.deleteSuccess'));
		if (editingId === item.id) resetForm();
		await loadTemplates();
	}

	async function setDefault(item: ProposalTemplate) {
		const res = await proposalTemplatesApi.update(item.id, { is_default: true });
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('proposalTemplates.updateFailed')));
			return;
		}
		toast.success(get(t)('proposalTemplates.setDefaultSuccess'));
		await loadTemplates();
	}

	async function onProjectChange() {
		resetForm();
		await loadTemplates();
	}

	function templateTypeLabel(type: string): string {
		const key = `governance.type.${type}`;
		const translated = get(t)(key);
		return translated === key ? type : translated;
	}
</script>

<svelte:head>
	<title>{$t('pageTitle.proposalTemplates')}</title>
</svelte:head>

<div class="mx-auto max-w-7xl space-y-4">
	<PageHeader
		flush
		title={$t('proposalTemplates.title')}
		description={$t('proposalTemplates.subtitle')}
	/>

	<div class="grid grid-cols-1 gap-4 lg:grid-cols-3">
		<div class="rounded-card border border-line bg-raised p-4 lg:col-span-2">
			<div class="mb-3 flex items-end justify-between gap-3">
				<div class="flex-1">
					<label for="proposal-template-project" class="mb-1 block text-support text-fg-muted"
						>{$t('impactReview.project')}</label
					>
					<select
						id="proposal-template-project"
						bind:value={selectedProjectId}
						onchange={onProjectChange}
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
					>
						{#each groupedProjects as group, index (index)}
							<optgroup label={group.workspaceName}>
								{#each group.items as project (project.id)}
									<option value={project.id}>{project.name}</option>
								{/each}
							</optgroup>
						{/each}
					</select>
				</div>
				<button
					type="button"
					onclick={startCreate}
					class="rounded-control border border-fg bg-raised px-3 py-2 text-label hover:bg-surface"
				>
					{$t('proposalTemplates.new')}
				</button>
			</div>

			{#if loading}
				<p class="text-support text-fg-muted">{$t('common.loading')}</p>
			{:else if templates.length === 0}
				<p class="text-support text-fg-muted">{$t('proposalTemplates.empty')}</p>
			{:else}
				<div class="space-y-2">
					{#each templates as item (item.id)}
						<div
							class={`rounded-control border p-3 transition ${
								editingId === item.id ? 'border-fg bg-surface' : 'border-line bg-raised'
							}`}
						>
							<div class="mb-2 flex flex-wrap items-center gap-2">
								<p class="text-support font-medium text-fg">{item.name}</p>
								<span class="rounded bg-surface px-2 py-0.5 text-meta text-fg-muted"
									>{templateTypeLabel(item.template_type)}</span
								>
								{#if editingId === item.id}
									<span class="rounded bg-primary px-2 py-0.5 text-meta text-on-primary"
										>{$t('governanceUi.templates.editingBadge')}</span
									>
								{/if}
								{#if item.is_default}
									<span class="rounded bg-surface px-2 py-0.5 text-meta text-fg"
										>{$t('proposalTemplates.default')}</span
									>
								{/if}
								{#if !item.is_active}
									<span class="rounded bg-warning-soft px-2 py-0.5 text-meta text-warning"
										>{$t('proposalTemplates.inactive')}</span
									>
								{/if}
							</div>
							{#if item.description}
								<p class="mb-2 text-meta text-fg-muted">{item.description}</p>
							{/if}
							<div class="flex flex-wrap gap-2">
								<button
									type="button"
									onclick={() => startEdit(item)}
									class="rounded border border-fg bg-raised px-2 py-1 text-meta hover:bg-surface"
								>
									{$t('common.edit')}
								</button>
								{#if !item.is_default}
									<button
										type="button"
										onclick={() => setDefault(item)}
										class="rounded border border-line bg-raised px-2 py-1 text-meta text-success hover:bg-surface"
									>
										{$t('proposalTemplates.setDefault')}
									</button>
								{/if}
								<button
									type="button"
									onclick={() => removeTemplate(item)}
									class="rounded border border-line bg-raised px-2 py-1 text-meta text-danger hover:bg-danger-soft"
								>
									{$t('common.delete')}
								</button>
							</div>
						</div>
					{/each}
				</div>
			{/if}
		</div>

		<div class="rounded-card border border-line bg-raised p-4">
			<h2 class="mb-3 text-support font-semibold text-fg">
				{editingId ? $t('proposalTemplates.editTitle') : $t('proposalTemplates.createTitle')}
			</h2>
			<div class="space-y-3">
				<div>
					<label for="proposal-template-name" class="mb-1 block text-support text-fg-muted"
						>{$t('proposalTemplates.name')}</label
					>
					<input
						id="proposal-template-name"
						bind:value={formName}
						type="text"
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
					/>
				</div>
				<div>
					<label for="proposal-template-description" class="mb-1 block text-support text-fg-muted"
						>{$t('proposalTemplates.description')}</label
					>
					<input
						id="proposal-template-description"
						bind:value={formDescription}
						type="text"
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
					/>
				</div>
				<div>
					<label for="proposal-template-type" class="mb-1 block text-support text-fg-muted"
						>{$t('proposalTemplates.templateType')}</label
					>
					<select
						id="proposal-template-type"
						bind:value={formTemplateType}
						onchange={syncJsonFromFields}
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
					>
						{#each TEMPLATE_TYPES as type (type)}
							<option value={type}>{$t(`governance.type.${type}`)}</option>
						{/each}
						{#if !isKnownType && formTemplateType}
							<option value={formTemplateType}>{formTemplateType}</option>
						{/if}
					</select>
				</div>
				<div>
					<label for="proposal-template-default-title" class="mb-1 block text-support text-fg-muted"
						>{$t('governanceUi.templates.defaultTitle')}</label
					>
					<input
						id="proposal-template-default-title"
						bind:value={formDefaultTitle}
						oninput={syncJsonFromFields}
						type="text"
						placeholder={$t('governanceUi.templates.defaultTitlePlaceholder')}
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
					/>
				</div>
				<div>
					<label
						for="proposal-template-default-domains"
						class="mb-1 block text-support text-fg-muted"
						>{$t('governanceUi.templates.defaultDomains')}</label
					>
					<input
						id="proposal-template-default-domains"
						bind:value={formDefaultDomainsText}
						oninput={syncJsonFromFields}
						type="text"
						placeholder={$t('governanceUi.templates.defaultDomainsPlaceholder')}
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
					/>
					{#if parsedDomains.length > 0}
						<div class="mt-1.5 flex flex-wrap gap-1.5">
							{#each parsedDomains as domain, idx (idx)}
								<span class="rounded bg-surface px-2 py-0.5 text-meta text-fg-muted">{domain}</span>
							{/each}
						</div>
					{/if}
				</div>
				<div>
					<label for="proposal-template-body" class="mb-1 block text-support text-fg-muted"
						>{$t('governanceUi.templates.bodyTemplate')}</label
					>
					<textarea
						id="proposal-template-body"
						bind:value={formBodyTemplate}
						oninput={syncJsonFromFields}
						rows="7"
						placeholder={$t('governanceUi.templates.bodyTemplatePlaceholder')}
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
					></textarea>
				</div>

				<details class="rounded-control border border-line bg-surface p-2.5">
					<summary class="cursor-pointer text-meta text-fg-muted">
						{$t('governanceUi.templates.advancedJson')}
					</summary>
					<textarea
						id="proposal-template-content"
						bind:value={formContentText}
						rows="8"
						class="mt-2 w-full rounded-control border border-input bg-field px-3 py-2 font-mono text-meta"
					></textarea>
					<div class="mt-2 flex justify-end">
						<button
							type="button"
							onclick={applyRawJsonToFields}
							class="rounded-control border border-line bg-raised px-2.5 py-1 text-meta text-fg hover:bg-surface"
						>
							{$t('governanceUi.templates.applyJson')}
						</button>
					</div>
				</details>

				<div class="grid grid-cols-2 gap-3">
					<label class="flex items-center gap-2 text-meta text-fg-muted">
						<input type="checkbox" bind:checked={formIsDefault} />
						{$t('proposalTemplates.default')}
					</label>
					<label class="flex items-center gap-2 text-meta text-fg-muted">
						<input type="checkbox" bind:checked={formIsActive} />
						{$t('proposalTemplates.active')}
					</label>
				</div>
				<div class="flex gap-2">
					<button
						type="button"
						onclick={submitForm}
						class="flex-1 rounded-control rf-filled bg-primary px-3 py-2 text-label text-on-primary"
						disabled={saving}
					>
						{saving ? $t('common.saving') : $t('common.save')}
					</button>
					<button
						type="button"
						onclick={resetForm}
						class="rounded-control border border-fg bg-raised px-3 py-2 text-label hover:bg-surface"
					>
						{$t('common.cancel')}
					</button>
				</div>
			</div>
		</div>
	</div>
</div>
