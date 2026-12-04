<svelte:options runes />

<script lang="ts">
	import { Plus, RefreshCw, Sparkles, Trash2 } from '@lucide/svelte';
	import { locale, t } from 'svelte-i18n';
	import { onMount } from 'svelte';
	import ConfigRows from '../ConfigRows.svelte';
	import CommerceFieldSettings from '../CommerceFieldSettings.svelte';
	import SelectOptionsEditor from '../SelectOptionsEditor.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { fieldTypeOptions } from '#lib/forms/page-constants.js';
	import { loadSecretSwitches } from '#lib/forms/secret.js';
	import { getFormsPageContext } from '#lib/forms/state/context.js';
	import { templateDisplayInfo, uniqueSlugKey } from '#lib/forms/ux-helpers.js';
	import { parseOptionsText } from '#lib/forms/designer-schema.js';

	// A secret field needs a server key ring; the option is disabled, with its reason, until one exists.
	let secretConfigured = $state(true);
	let keyManuallyEdited = $state(false);
	let manualFieldKeyIds = $state<number[]>([]);
	const draftIds = new WeakMap<object, number>();
	let nextDraftId = 1;

	function draftRowId(field: object): number {
		let id = draftIds.get(field);
		if (!id) {
			id = nextDraftId++;
			draftIds.set(field, id);
		}
		return id;
	}

	onMount(() => {
		void loadSecretSwitches().then((switches) => (secretConfigured = switches.configured));
	});

	const fp = getFormsPageContext();
	const s = fp.state;
	const { loadTemplatePackages } = fp.loaders;
	const { handleCreateForm, installTemplatePackage, addFieldDraft, removeFieldDraft } =
		fp.createForm;
	const { buildSchemaFromDrafts } = fp.designer;

	const availableTypes = $derived([
		...fieldTypeOptions,
		...(s.commerce.payment ? ['payment' as const] : [])
	]);

	function handleNameInput(name: string) {
		s.formDraft.name = name;
		if (!keyManuallyEdited) {
			s.formDraft.key = name.trim()
				? uniqueSlugKey(
						name,
						s.forms.map((form) => form.key),
						'form'
					)
				: '';
		}
	}

	function handleFieldLabelInput(index: number, label: string) {
		const field = s.fieldDrafts[index];
		if (!field) return;
		field.label = label;
		const rowId = draftRowId(field);
		if (!manualFieldKeyIds.includes(rowId)) {
			const siblingKeys = s.fieldDrafts
				.filter((_, itemIndex) => itemIndex !== index)
				.map((item) => item.key);
			field.key = label.trim() ? uniqueSlugKey(label, siblingKeys, field.type || 'field') : '';
		}
	}

	function markFieldKeyManual(index: number) {
		const field = s.fieldDrafts[index];
		if (!field) return;
		const rowId = draftRowId(field);
		if (!manualFieldKeyIds.includes(rowId)) {
			manualFieldKeyIds = [...manualFieldKeyIds, rowId];
		}
	}

	function handleRemoveField(index: number) {
		const field = s.fieldDrafts[index];
		if (field) {
			const rowId = draftRowId(field);
			manualFieldKeyIds = manualFieldKeyIds.filter((item) => item !== rowId);
		}
		removeFieldDraft(index);
	}
</script>

<section class="space-y-5 rounded-card border border-line bg-raised p-4" data-form-create-panel>
	<div>
		<h2 class="text-body font-semibold text-fg">
			{$t('forms.defineType')}
		</h2>
		<p class="mt-1 text-support text-fg-muted">
			{$t('forms.defineTypeDescription')}
		</p>
	</div>

	<div class="space-y-4">
		<div class="space-y-3 rounded-card border border-line bg-nav p-3.5">
			<div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
				<div>
					<h3 class="flex items-center gap-1.5 text-support font-semibold text-fg">
						<Sparkles class="h-4 w-4 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.ux.step1Title')}</span>
					</h3>
					<p class="mt-0.5 text-meta text-fg-muted">
						{$t('forms.templateLibraryDescription')}
					</p>
				</div>

				<Button
					size="sm"
					variant="secondary"
					loading={s.templatesLoading}
					onclick={loadTemplatePackages}
				>
					<RefreshCw class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
					{$t('forms.refreshTemplates')}
				</Button>
			</div>

			{#if s.templatePackages.length > 0}
				<div class="grid gap-2.5 lg:grid-cols-3">
					{#each s.templatePackages as template (template.id)}
						{@const info = templateDisplayInfo(template, $locale)}
						<div
							class="flex flex-col justify-between rounded-card border border-line bg-raised p-3.5"
							data-template-card={template.package_key}
						>
							<div class="min-w-0">
								<h4 class="truncate text-body font-semibold text-fg">
									{info.title}
								</h4>

								{#if info.description}
									<p class="mt-1 line-clamp-3 text-support text-fg-muted">
										{info.description}
									</p>
								{/if}

								<p class="mt-2 truncate font-mono text-caption text-fg-muted">
									{template.package_key} · v{template.version}
								</p>
							</div>

							<div class="mt-3 flex justify-end">
								<Button
									variant="primary"
									size="sm"
									disabled={template.custom_code}
									loading={s.installingTemplateKey === template.package_key}
									onclick={() => installTemplatePackage(template)}
								>
									<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
									{$t('forms.installTemplate')}
								</Button>
							</div>
						</div>
					{/each}
				</div>
			{:else}
				<p class="text-support text-fg-muted">
					{s.templatesLoading ? $t('common.loading') : $t('forms.noTemplates')}
				</p>
			{/if}

			<div class="border-t border-line pt-3">
				<p class="mb-2.5 text-meta font-semibold text-fg-muted">
					{$t('forms.ux.startBlankTitle')}
				</p>
				<div class="grid gap-3 md:grid-cols-2">
					<label class="space-y-1">
						<span class="text-support font-medium text-fg">{$t('forms.name')}</span>
						<input
							class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
							value={s.formDraft.name}
							placeholder={$t('forms.ux.formNamePlaceholder')}
							oninput={(event) => handleNameInput(event.currentTarget.value)}
							data-create-form-name
						/>
					</label>

					<label class="space-y-1">
						<span class="text-support font-medium text-fg">{$t('forms.description')}</span>
						<input
							class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
							bind:value={s.formDraft.description}
							placeholder={$t('forms.ux.formDescriptionPlaceholder')}
						/>
					</label>
				</div>
			</div>
		</div>

		<div class="rounded-card border border-line">
			<div
				class="flex flex-col gap-2 border-b border-line px-3.5 py-3 sm:flex-row sm:items-center sm:justify-between"
			>
				<div>
					<h3 class="text-support font-semibold text-fg">
						{$t('forms.ux.step2Title')}
					</h3>
					<p class="text-meta text-fg-muted">
						{$t('forms.fieldDesignerDescription')}
					</p>
				</div>

				<Button size="sm" variant="secondary" onclick={addFieldDraft}>
					<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
					{$t('forms.addField')}
				</Button>
			</div>

			<div class="divide-y divide-line">
				{#each s.fieldDrafts as field, index (draftRowId(field))}
					<div class="space-y-3 p-3.5">
						<div class="grid gap-3 md:grid-cols-[minmax(0,1fr)_180px_90px_40px]">
							<label class="space-y-1">
								<span class="text-meta font-medium text-fg-muted">{$t('forms.fieldLabel')}</span>
								<input
									class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
									placeholder={$t('forms.fieldLabelPlaceholder')}
									value={field.label}
									oninput={(event) => handleFieldLabelInput(index, event.currentTarget.value)}
								/>
							</label>

							<label class="space-y-1">
								<span class="text-meta font-medium text-fg-muted">{$t('forms.fieldType')}</span>
								<select
									class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
									bind:value={field.type}
								>
									{#each availableTypes as type, idx (idx)}
										<option
											value={type}
											disabled={type === 'secret' && !secretConfigured && field.type !== 'secret'}
											title={type === 'secret' && !secretConfigured
												? $t('lowcode.forms.secret.designer.typeDisabled')
												: undefined}
											>{$t(`forms.fieldTypes.${type}`)}{type === 'secret' && !secretConfigured
												? ` (${$t('lowcode.forms.secret.designer.typeDisabled')})`
												: ''}</option
										>
									{/each}
								</select>
							</label>

							<label class="flex items-end gap-2 pb-2 text-support text-fg">
								<input
									type="checkbox"
									class="h-4 w-4 rounded border-input accent-primary"
									bind:checked={field.required}
								/>
								{$t('forms.required')}
							</label>

							<div class="flex items-end justify-end">
								<button
									type="button"
									class="inline-flex h-9 w-9 items-center justify-center rounded-control text-danger hover:bg-danger-soft disabled:bg-surface disabled:text-fg-muted"
									disabled={s.fieldDrafts.length === 1}
									onclick={() => handleRemoveField(index)}
									aria-label={$t('forms.removeField')}
									title={$t('forms.removeField')}
									><Trash2 class="h-4 w-4" aria-hidden="true" /></button
								>
							</div>
						</div>

						{#if field.type === 'single_select' || field.type === 'multi_select'}
							<SelectOptionsEditor
								fieldKey={field.key || `create_${index}`}
								optionsText={field.optionsText}
								optionColorsText={field.optionColorsText}
								optionDisabledText={field.optionDisabledText}
								optionArchivedText={field.optionArchivedText}
								optionDescriptionsText={field.optionDescriptionsText}
								optionGroupsText={field.optionGroupsText}
								onchange={(patch) => Object.assign(field, patch)}
							/>
						{/if}

						{#if field.type === 'amount'}
							<div class="grid gap-3 md:grid-cols-[160px_120px]">
								<label class="space-y-1">
									<span class="text-meta font-medium text-fg-muted">{$t('forms.currency')}</span>
									<input
										class="w-full rounded-control border border-input bg-field px-3 py-2 text-label uppercase text-fg"
										maxlength="3"
										bind:value={field.currency}
									/>
								</label>

								<label class="space-y-1">
									<span class="text-meta font-medium text-fg-muted">{$t('forms.scale')}</span>
									<input
										type="number"
										min="0"
										max="8"
										class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
										bind:value={field.scale}
									/>
								</label>
							</div>
						{/if}

						{#if field.type === 'relation'}
							<div class="grid gap-2 sm:grid-cols-2">
								{#if s.forms.length > 0}
									<label class="space-y-1">
										<span class="text-meta font-medium text-fg-muted">{$t('forms.targetForm')}</span
										>
										<select
											class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
											bind:value={field.relationFormKey}
										>
											<option value="">{$t('forms.ux.selectTargetForm')}</option>
											{#each s.forms as targetForm (targetForm.id)}
												<option value={targetForm.key}>{targetForm.name}</option>
											{/each}
										</select>
									</label>
								{:else}
									<TextField label={$t('forms.targetForm')} bind:value={field.relationFormKey} />
								{/if}
							</div>
						{/if}

						{#if ['relation', 'lookup', 'owner', 'computed', 'payment', 'image', 'integer', 'address', 'single_select'].includes(field.type)}
							<details class="rounded-control border border-line bg-nav p-2.5">
								<summary class="cursor-pointer text-meta font-medium text-fg-muted">
									{$t('forms.ux.advancedFieldSettings')}
								</summary>
								<div class="mt-2.5 grid gap-2 sm:grid-cols-2">
									{#if field.type === 'computed'}
										<TextField
											label={$t('forms.commerce.expression')}
											bind:value={field.computedCel}
										/>
										<Select
											label={$t('forms.computedResult')}
											value={field.computedResult ?? 'string'}
											options={['int', 'decimal', 'string', 'bool', 'timestamp'].map((value) => ({
												value,
												label: $t(`forms.ux.computedResults.${value}`)
											}))}
											onchange={(v) => v && (field.computedResult = v)}
										/>
									{/if}
									<CommerceFieldSettings
										{field}
										caps={s.commerce}
										forms={s.forms}
										fields={s.fieldDrafts}
										selectOptions={parseOptionsText(field.optionsText)}
										update={(patch) => Object.assign(field, patch)}
									/>
								</div>
							</details>
						{/if}

						<details class="text-meta">
							<summary class="cursor-pointer text-caption text-fg-muted hover:text-fg">
								{$t('forms.fieldKey')}:
								<span class="font-mono">{field.key || $t('forms.ux.keyAuto')}</span>
							</summary>
							<div class="mt-2 max-w-xs">
								<input
									class="w-full rounded-control border border-input bg-field px-3 py-1.5 font-mono text-meta text-fg"
									placeholder={$t('forms.ux.fieldKeyExamplePlaceholder')}
									value={field.key}
									oninput={(event) => {
										markFieldKeyManual(index);
										field.key = event.currentTarget.value;
									}}
								/>
							</div>
						</details>
					</div>
				{/each}
			</div>
		</div>

		<details class="rounded-card border border-line bg-nav p-3" data-create-form-advanced-settings>
			<summary class="cursor-pointer text-support font-medium text-fg">
				{$t('forms.ux.advancedDeveloperSettings')}
			</summary>

			<div class="mt-3 space-y-4 border-t border-line pt-3">
				<div class="grid gap-3 md:grid-cols-2">
					<label class="space-y-1">
						<span class="text-support font-medium text-fg">{$t('forms.key')}</span>
						<input
							class="w-full rounded-control border border-input bg-field px-3 py-2 font-mono text-label text-fg"
							value={s.formDraft.key}
							oninput={(event) => {
								keyManuallyEdited = true;
								s.formDraft.key = event.currentTarget.value;
							}}
							data-create-form-key
						/>
						<span class="block text-caption text-fg-muted">
							{$t('forms.ux.autoGeneratedKeyHint')}
						</span>
					</label>

					<label class="space-y-1">
						<span class="text-support font-medium text-fg">{$t('forms.titleTemplate')}</span>
						<input
							class="w-full rounded-control border border-input bg-field px-3 py-2 font-mono text-label text-fg"
							bind:value={s.formDraft.title_template}
						/>
					</label>
				</div>

				<div class="rounded-card border border-line bg-raised p-3">
					<ConfigRows
						kind="unique"
						items={s.formDraft.unique ?? []}
						fields={s.fieldDrafts}
						onchange={(v) => (s.formDraft.unique = v)}
					/>
				</div>

				<div class="rounded-card border border-line bg-raised">
					<button
						type="button"
						class="flex w-full items-center justify-between px-3 py-2 text-left text-label font-medium text-fg hover:bg-surface"
						onclick={() => {
							if (!s.showAdvancedSchema) buildSchemaFromDrafts();
							s.showAdvancedSchema = !s.showAdvancedSchema;
						}}
					>
						<span>{$t('forms.schemaJson')}</span>
						<span class="text-meta text-fg-muted">
							{s.showAdvancedSchema ? $t('forms.hideAdvanced') : $t('forms.showAdvanced')}
						</span>
					</button>

					{#if s.showAdvancedSchema}
						<label class="block space-y-1 border-t border-line p-3">
							<span class="sr-only">{$t('forms.schemaJson')}</span>
							<textarea
								class="h-56 w-full rounded-control border border-input bg-field px-3 py-2 font-mono text-label text-fg"
								bind:value={s.formDraft.schemaText}></textarea>
						</label>
					{/if}
				</div>
			</div>
		</details>
	</div>

	<div class="flex justify-end gap-2">
		{#if s.forms.length > 0}
			<Button variant="secondary" onclick={() => (s.showCreateForm = false)}>
				{$t('common.cancel')}
			</Button>
		{/if}
		<Button variant="primary" loading={s.formSubmitting} onclick={handleCreateForm}>
			{$t('forms.createForm')}
		</Button>
	</div>
</section>
