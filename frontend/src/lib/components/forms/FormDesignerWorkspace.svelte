<svelte:options runes />

<script lang="ts">
	import {
		AlertTriangle,
		ArrowDown,
		ArrowUp,
		Copy,
		PanelLeftOpen,
		Plus,
		Save,
		ShieldCheck,
		SlidersHorizontal,
		Trash2,
		X
	} from '@lucide/svelte';
	import { locale, t } from 'svelte-i18n';
	import { onMount } from 'svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';
	import { focusTrap } from '#lib/ui/foundations/focus-trap.js';
	import type {
		FormFieldDependency,
		FormFieldErrorItem,
		FormFieldType,
		FormFieldUsage,
		FormSchemaIssue,
		UniversalForm
	} from '#lib/api/forms.js';
	import CommerceFieldSettings from './CommerceFieldSettings.svelte';
	import SelectOptionsEditor from './SelectOptionsEditor.svelte';
	import type { CommerceCapabilities } from '#lib/forms/commerce.js';
	import { humanizeKey } from '#lib/forms/ux-helpers.js';
	import FieldRulesEditor from '#lib/components/forms/FieldRulesEditor.svelte';

	const DEPENDENCY_SOURCE_KEYS: Readonly<Record<string, string>> = {
		title_template: 'forms.ux.dependencySources.title_template',
		detail_layout: 'forms.ux.dependencySources.detail_layout',
		schema_field: 'forms.ux.dependencySources.schema_field',
		view: 'forms.ux.dependencySources.view',
		rule: 'forms.ux.dependencySources.rule',
		relation: 'forms.ux.dependencySources.relation',
		site_projection: 'forms.ux.dependencySources.site_projection'
	};

	function dependencySourceLabel(sourceType: string): string {
		const key = DEPENDENCY_SOURCE_KEYS[sourceType];
		return key ? $t(key) : humanizeKey(sourceType) || sourceType;
	}
	import { parseFields, parseOptionsText } from '#lib/forms/designer-schema.js';
	import { errorMessage } from '#lib/forms/field-errors.js';
	import { fieldLabel } from '#lib/forms/field-options.js';
	import type { FieldDraft } from '#lib/forms/page-types.js';
	import type { CheckContext } from '#lib/forms/record-checks.js';
	import { checkDefaultCel, type DefaultMode } from '#lib/forms/rule-drafts.js';
	import { loadSecretSwitches } from '#lib/forms/secret.js';
	import { uniqueSlugKey } from '#lib/forms/ux-helpers.js';

	interface Props {
		form: UniversalForm;
		forms?: UniversalForm[];
		caps: CommerceCapabilities;
		onValidateSchema: () => Promise<void>;
		fieldDrafts: FieldDraft[];
		fieldTypeOptions: FormFieldType[];
		selectedIndex: number;
		selectedFieldUsage?: FormFieldUsage | null;
		selectedFieldDependencies?: FormFieldDependency[];
		hiddenFieldKeys?: string[];
		lockedFieldKeys?: string[];
		usageLoading?: boolean;
		saving?: boolean;
		/** The field drafts differ from the saved schema. */
		dirty?: boolean;
		/** Issues of the last refused schema save, by field key (`''` for the schema). */
		schemaIssues?: Record<string, FormSchemaIssue[]>;
		checkContext: () => CheckContext;
		onCheckOnServer?: (
			values: Record<string, unknown>
		) => Promise<{ errors: FormFieldErrorItem[] } | { failure: string }>;
		onSelectField?: (index: number) => void;
		onAppendField?: (type?: FormFieldType) => void;
		onUpdateField?: (index: number, patch: Partial<FieldDraft>) => void;
		/** Changes a field's type; asks first when the change touches a saved secret field. */
		onChangeFieldType?: (index: number, type: FormFieldType) => void;
		onDuplicateField?: (index: number) => void;
		onRemoveField?: (index: number) => void;
		onMoveField?: (index: number, direction: -1 | 1) => void;
		onSave?: () => void;
		onDiscard?: () => void;
	}

	let {
		form,
		forms = [],
		fieldDrafts,
		caps,
		onValidateSchema,
		fieldTypeOptions,
		selectedIndex,
		selectedFieldUsage = null,
		selectedFieldDependencies = [],
		hiddenFieldKeys = [],
		lockedFieldKeys = [],
		usageLoading = false,
		saving = false,
		dirty = false,
		schemaIssues = {},
		checkContext,
		onCheckOnServer,
		onSelectField,
		onAppendField,
		onUpdateField,
		onChangeFieldType,
		onDuplicateField,
		onRemoveField,
		onMoveField,
		onSave,
		onDiscard
	}: Props = $props();

	const selectedField = $derived(fieldDrafts[selectedIndex] ?? fieldDrafts[0] ?? null);
	let manualKeyRows = $state<string[]>([]);
	let validatingSchema = $state(false);

	async function handleValidateSchema() {
		validatingSchema = true;
		try {
			await onValidateSchema();
		} finally {
			validatingSchema = false;
		}
	}
	const relationTargetForm = $derived(
		selectedField?.relationFormKey
			? (forms.find((item) => item.key === selectedField.relationFormKey) ?? null)
			: null
	);
	const relationTargetFields = $derived(
		relationTargetForm ? parseFields(relationTargetForm.schema) : []
	);
	const selectedValueCount = $derived(selectedFieldUsage?.value_count ?? 0);
	const selectedIndexedCount = $derived(selectedFieldUsage?.indexed_count ?? 0);
	const selectedDependencyCount = $derived(selectedFieldDependencies.length);
	const selectedBlockingDependencyCount = $derived(
		selectedFieldDependencies.filter((dependency) => dependency.blocking).length
	);
	const selectedSafetyWarning = $derived(selectedValueCount > 0 || selectedDependencyCount > 0);
	const hiddenFieldKeySet = $derived(new Set(hiddenFieldKeys));
	const lockedFieldKeySet = $derived(new Set(lockedFieldKeys));
	const selectedFieldHidden = $derived(
		Boolean(selectedField?.key && hiddenFieldKeySet.has(selectedField.key))
	);
	const selectedFieldLocked = $derived(
		Boolean(selectedField?.key && lockedFieldKeySet.has(selectedField.key))
	);
	const removeDisabledReason = $derived(
		fieldDrafts.length === 1
			? $t('forms.removeDisabledLast')
			: selectedBlockingDependencyCount > 0
				? $t('forms.deleteBlockedByDependencies')
				: null
	);
	let mobilePanel = $state<'library' | 'inspector' | null>(null);
	// Below `md` the library and inspector are drawers over the page: they behave as modal
	// dialogs (role, focus trap, Escape, focus return). From `md` up they are plain columns.
	let narrow = $state(false);
	let drawerOpener: Element | null = null;
	const drawer = $derived(narrow ? mobilePanel : null);

	// Secret fields need a server key ring; until the switches are known the type stays offered.
	let secretConfigured = $state(true);
	const secretUnavailableReason = $derived(
		secretConfigured ? undefined : $t('lowcode.forms.secret.designer.typeDisabled')
	);

	onMount(() => {
		void loadSecretSwitches().then((switches) => (secretConfigured = switches.configured));
		const query = window.matchMedia('(max-width: 767.98px)');
		const sync = () => {
			narrow = query.matches;
			if (!narrow) mobilePanel = null;
		};
		sync();
		query.addEventListener('change', sync);
		return () => query.removeEventListener('change', sync);
	});

	function openPanel(panel: 'library' | 'inspector') {
		drawerOpener = document.activeElement;
		mobilePanel = panel;
	}

	function closePanel() {
		mobilePanel = null;
		const opener = drawerOpener;
		drawerOpener = null;
		if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
	}

	function onDrawerKeydown(event: KeyboardEvent) {
		if (event.key !== 'Escape' || !drawer || event.defaultPrevented) return;
		event.preventDefault();
		closePanel();
	}
	const lang = $derived($locale === 'en' ? 'en' : 'zh');
	const defaultCelProblem = $derived(
		selectedField?.defaultMode === 'cel' && selectedField.defaultCel.trim()
			? checkDefaultCel(selectedField.defaultCel)
			: null
	);

	const fieldGroups = $derived([
		{
			label: $t('forms.fieldGroups.basic'),
			types: [
				'text',
				'phone',
				'email',
				'address',
				'location',
				'textarea',
				'number',
				'integer',
				'date',
				'datetime',
				'boolean'
			] as FormFieldType[]
		},
		{
			label: $t('forms.fieldGroups.choice'),
			types: ['single_select', 'multi_select'] as FormFieldType[]
		},
		{
			label: $t('forms.fieldGroups.business'),
			types: [
				'amount',
				'rating',
				'progress',
				'scan',
				'signature',
				'autonumber',
				'member',
				'attachment',
				'image',
				...(caps.payment ? ['payment'] : []),
				'secret'
			] as FormFieldType[]
		},
		{
			label: $t('forms.fieldGroups.relation'),
			types: ['relation', 'lookup', 'child_table', 'owner'] as FormFieldType[]
		},
		{
			label: $t('forms.fieldGroups.automation'),
			types: ['computed', 'formula', 'ai_summary'] as FormFieldType[]
		}
	]);

	const fieldTypeSelectOptions = $derived(
		[...fieldTypeOptions, ...(caps.payment ? ['payment' as const] : [])].map((type) => ({
			value: type,
			label: $t(`forms.fieldTypes.${type}`),
			...(type === 'secret' && !secretConfigured && selectedField?.type !== 'secret'
				? { disabled: true, disabledReason: $t('lowcode.forms.secret.designer.typeDisabled') }
				: {})
		}))
	);
	// Schema issues of the selected field that belong to one control are shown under it; the rest
	// stay in the validation section.
	const controlPaths = [
		'/label',
		'/key',
		'/type',
		'/amount/scale',
		'/computed/cel',
		'/computed/result'
	];
	const selectedIssues = $derived(selectedField ? (schemaIssues[selectedField.key] ?? []) : []);
	const otherIssues = $derived(
		selectedIssues.filter((issue) => !controlPaths.includes(issue.path))
	);
	function issueText(path: string): string | undefined {
		const issue = selectedIssues.find((item) => item.path === path);
		return issue ? errorMessage(undefined, issue, $t, lang) : undefined;
	}
	const defaultModeOptions = $derived<{ value: DefaultMode; label: string }[]>([
		{ value: 'value', label: $t('lowcode.forms.designer.defaultFixed') },
		{ value: 'cel', label: $t('lowcode.forms.designer.defaultCel') }
	]);
	const formulaOpOptions = $derived(
		[
			'add',
			'sum',
			'subtract',
			'multiply',
			'divide',
			'min',
			'max',
			'count',
			'child_sum',
			'child_count',
			'child_min',
			'child_max',
			'rollup_sum',
			'rollup_count',
			'rollup_min',
			'rollup_max'
		].map((op) => ({ value: op, label: $t(`forms.ux.formulaOps.${op}`) }))
	);

	function updateSelected(patch: Partial<FieldDraft>) {
		if (!selectedField) return;
		onUpdateField?.(selectedIndex, patch);
	}

	function handleSelectedLabelInput(nextLabel: string) {
		if (!selectedField) return;
		const rowId = fieldRowKey(selectedField, selectedIndex);
		if (!selectedField.field_id && !manualKeyRows.includes(rowId)) {
			const siblingKeys = fieldDrafts
				.filter((_, itemIndex) => itemIndex !== selectedIndex)
				.map((item) => item.key);
			const nextKey = nextLabel.trim()
				? uniqueSlugKey(nextLabel, siblingKeys, selectedField.type || 'field')
				: '';
			updateSelected({ label: nextLabel, key: nextKey });
			return;
		}
		updateSelected({ label: nextLabel });
	}

	function handleSelectedKeyInput(nextKey: string) {
		if (!selectedField) return;
		const rowId = fieldRowKey(selectedField, selectedIndex);
		if (!manualKeyRows.includes(rowId)) {
			manualKeyRows = [...manualKeyRows, rowId];
		}
		updateSelected({ key: nextKey });
	}

	/** Saved fields keep their row across moves; unsaved ones have no id yet and key by position. */
	function fieldRowKey(field: FieldDraft, index: number): string {
		return field.field_id ? `id:${field.field_id}` : `new:${index}`;
	}

	function fieldHidden(field: FieldDraft): boolean {
		return Boolean(field.key && hiddenFieldKeySet.has(field.key));
	}

	function fieldLocked(field: FieldDraft): boolean {
		return Boolean(field.key && lockedFieldKeySet.has(field.key));
	}
</script>

{#if mobilePanel}
	<button
		type="button"
		class="fixed inset-0 z-30 bg-scrim md:hidden"
		aria-label={$t('common.close')}
		tabindex="-1"
		onclick={closePanel}
	></button>
{/if}

<section
	class="grid min-w-0 items-start gap-4 xl:grid-cols-[200px_minmax(0,1fr)_300px] 2xl:grid-cols-[240px_minmax(0,1fr)_340px]"
>
	<div class="grid grid-cols-2 gap-2 md:hidden" data-mobile-field-design-toolbar>
		<Button size="sm" variant="secondary" onclick={() => openPanel('library')}>
			<PanelLeftOpen class="mr-2 h-4 w-4" aria-hidden="true" />
			{$t('forms.fieldLibrary')}
		</Button>
		<Button size="sm" variant="secondary" onclick={() => openPanel('inspector')}>
			<SlidersHorizontal class="mr-2 h-4 w-4" aria-hidden="true" />
			{$t('forms.properties')}
		</Button>
	</div>

	<!-- eslint-disable-next-line svelte/no-unused-svelte-ignore -- svelte-check still reports the conditional tabindex -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -- the drawer is a dialog (tabindex -1) below md -->
	<aside
		class="{mobilePanel === 'library'
			? 'fixed inset-x-3 bottom-3 top-20 z-40 flex max-h-[calc(100vh-6rem)] flex-col overflow-hidden shadow-overlay'
			: 'hidden'} rounded-float border border-overlay-line bg-overlay md:static md:z-auto md:flex md:max-h-none md:flex-col md:overflow-visible md:shadow-none xl:sticky xl:top-4 xl:max-h-[calc(100vh-7rem)] xl:overflow-hidden"
		data-mobile-field-library-drawer={mobilePanel === 'library' ? 'open' : 'closed'}
		role={drawer === 'library' ? 'dialog' : undefined}
		aria-modal={drawer === 'library' ? 'true' : undefined}
		aria-labelledby={drawer === 'library' ? 'designer-library-title' : undefined}
		tabindex={drawer === 'library' ? -1 : undefined}
		use:focusTrap={{ active: drawer === 'library' }}
		onkeydown={onDrawerKeydown}
	>
		<div class="flex items-center justify-between gap-3 border-b border-line px-4 py-3">
			<h3 id="designer-library-title" class="text-support font-semibold text-fg">
				{$t('forms.fieldLibrary')}
			</h3>
			<button
				type="button"
				class="rounded-control p-1.5 text-fg-muted hover:bg-surface md:hidden"
				aria-label={$t('common.close')}
				onclick={closePanel}
			>
				<X class="h-4 w-4" aria-hidden="true" />
			</button>
		</div>
		<div class="space-y-4 overflow-y-auto p-3 xl:max-h-[calc(100vh-11rem)]">
			{#each fieldGroups as group, idx (idx)}
				<div>
					<p class="px-1 text-meta font-medium text-fg-muted">
						{group.label}
					</p>
					<div class="mt-2 grid gap-1">
						{#each group.types as type, idx (idx)}
							<button
								type="button"
								class="flex min-h-10 items-center justify-between gap-2 rounded-row px-3 text-left text-label text-fg hover:bg-surface disabled:text-fg-muted disabled:hover:bg-transparent"
								data-field-library-type={type}
								disabled={type === 'secret' && !secretConfigured}
								title={type === 'secret' ? secretUnavailableReason : undefined}
								onclick={() => {
									onAppendField?.(type);
									if (mobilePanel) closePanel();
								}}
							>
								<span class="min-w-0"
									>{$t(`forms.fieldTypes.${type}`)}
									{#if type === 'secret' && secretUnavailableReason}
										<span class="block text-meta text-fg-muted">{secretUnavailableReason}</span>
									{/if}
								</span>
								<span
									class="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-card border border-line text-fg-muted"
								>
									<Plus class="h-4 w-4" aria-hidden="true" />
								</span>
							</button>
						{/each}
					</div>
				</div>
			{/each}
		</div>
	</aside>

	<section class="min-w-0 rounded-card border border-line bg-raised" data-field-designer-canvas>
		<div
			class="flex flex-col gap-3 border-b border-line px-4 py-3 sm:flex-row sm:items-center sm:justify-between"
		>
			<div>
				<h3 class="text-body font-semibold text-fg">{form.name}</h3>
				<p class="mt-0.5 font-mono text-meta text-fg-muted">
					{form.key} · v{form.schema_version} · {$t('forms.fieldCount', {
						values: { count: fieldDrafts.length }
					})}
				</p>
			</div>
			<div class="flex flex-wrap items-center gap-2">
				<span
					class="text-meta {dirty ? 'text-warning' : 'text-fg-muted'}"
					role="status"
					data-designer-save-state={saving ? 'saving' : dirty ? 'unsaved' : 'saved'}
				>
					{saving
						? $t('forms.designState.saving')
						: dirty
							? $t('forms.designState.unsaved')
							: $t('forms.designState.saved')}
				</span>
				{#if dirty && !saving}
					<Button variant="secondary" size="sm" onclick={onDiscard} data-designer-discard>
						{$t('forms.designState.discard')}
					</Button>
				{/if}
				<Button variant="primary" size="sm" loading={saving} onclick={onSave}>
					<Save class="mr-2 h-4 w-4" aria-hidden="true" />
					{$t('forms.saveDesign')}
				</Button>
			</div>
		</div>
		{#if (schemaIssues['']?.length ?? 0) > 0}
			<ul
				class="space-y-1 border-b border-line bg-danger-soft px-4 py-2 text-meta text-danger"
				role="alert"
			>
				{#each schemaIssues[''] ?? [] as issue, index (index)}
					<li data-schema-issue={issue.code}>
						<span class="font-mono">{issue.path || '/'}</span>
						{errorMessage(undefined, issue, $t, lang)}
					</li>
				{/each}
			</ul>
		{/if}
		<div class="min-h-[520px] bg-surface p-4">
			{#if fieldDrafts.length === 0}
				<div class="rounded-card border border-dashed border-line bg-raised p-8 text-center">
					<p class="text-support text-fg-muted">{$t('forms.emptyCanvas')}</p>
				</div>
			{:else}
				<ul class="mx-auto grid max-w-3xl gap-2" aria-label={$t('forms.fieldList')}>
					{#each fieldDrafts as field, index (fieldRowKey(field, index))}
						<li
							class="group grid min-h-16 grid-cols-[minmax(0,1fr)_auto] items-center gap-3 rounded-card border bg-raised px-3 py-2 text-left transition-colors {index ===
							selectedIndex
								? 'border-fg bg-selected'
								: 'border-line hover:bg-surface'}"
							data-designer-field-key={field.key}
							data-designer-field-type={field.type}
						>
							<button
								type="button"
								class="flex min-w-0 items-center rounded-control text-left"
								aria-current={index === selectedIndex ? 'true' : undefined}
								onclick={() => onSelectField?.(index)}
							>
								<span class="min-w-0">
									<span
										class="flex min-w-0 flex-wrap items-center gap-1.5 text-support font-medium text-fg"
									>
										<span class="truncate">
											{field.label || field.key || $t('forms.unnamedField')}
											{#if field.required}<span class="text-danger">*</span>{/if}
										</span>
										{#if fieldHidden(field)}
											<span
												class="rounded-[var(--radius-sm)] bg-warning-soft px-1.5 py-0.5 text-caption font-medium text-warning"
												data-designer-field-permission-hidden={field.key}
											>
												{$t('forms.fieldHiddenBadge')}
											</span>
										{/if}
										{#if fieldLocked(field)}
											<span
												class="rounded-[var(--radius-sm)] bg-surface px-1.5 py-0.5 text-caption font-medium text-fg-muted"
												data-designer-field-permission-locked={field.key}
											>
												{$t('forms.fieldLockedBadge')}
											</span>
										{/if}
									</span>
									<span class="mt-0.5 block truncate font-mono text-meta text-fg-muted">
										{field.key || $t('forms.ux.fieldKeyPlaceholder')} · {$t(
											`forms.fieldTypes.${field.type}`
										)}
									</span>
								</span>
							</button>
							<span class="flex items-center gap-1">
								<button
									type="button"
									class="inline-flex h-8 w-8 items-center justify-center rounded-control border border-line text-fg-muted hover:bg-surface disabled:text-fg-muted"
									disabled={index === 0}
									onclick={() => onMoveField?.(index, -1)}
									aria-label={$t('forms.moveFieldUp')}
									data-designer-field-move-up={field.key || index}
								>
									<ArrowUp class="h-3.5 w-3.5" aria-hidden="true" />
								</button>
								<button
									type="button"
									class="inline-flex h-8 w-8 items-center justify-center rounded-control border border-line text-fg-muted hover:bg-surface disabled:text-fg-muted"
									disabled={index === fieldDrafts.length - 1}
									onclick={() => onMoveField?.(index, 1)}
									aria-label={$t('forms.moveFieldDown')}
									data-designer-field-move-down={field.key || index}
								>
									<ArrowDown class="h-3.5 w-3.5" aria-hidden="true" />
								</button>
							</span>
						</li>
					{/each}
				</ul>
			{/if}
		</div>
	</section>

	<!-- eslint-disable-next-line svelte/no-unused-svelte-ignore -- svelte-check still reports the conditional tabindex -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex -- the drawer is a dialog (tabindex -1) below md -->
	<aside
		class="{mobilePanel === 'inspector'
			? 'fixed inset-x-3 bottom-3 top-20 z-40 flex max-h-[calc(100vh-6rem)] flex-col overflow-hidden shadow-overlay'
			: 'hidden'} rounded-float border border-overlay-line bg-overlay md:static md:z-auto md:flex md:max-h-none md:flex-col md:overflow-visible md:shadow-none xl:sticky xl:top-4 xl:max-h-[calc(100vh-7rem)] xl:overflow-hidden"
		data-mobile-field-inspector-drawer={mobilePanel === 'inspector' ? 'open' : 'closed'}
		role={drawer === 'inspector' ? 'dialog' : undefined}
		aria-modal={drawer === 'inspector' ? 'true' : undefined}
		aria-labelledby={drawer === 'inspector' ? 'designer-inspector-title' : undefined}
		tabindex={drawer === 'inspector' ? -1 : undefined}
		use:focusTrap={{ active: drawer === 'inspector' }}
		onkeydown={onDrawerKeydown}
	>
		<div class="flex items-center justify-between gap-3 border-b border-line px-4 py-3">
			<div class="min-w-0">
				<p id="designer-inspector-title" class="text-support font-semibold text-fg">
					{$t('forms.properties')}
				</p>
				{#if selectedField}
					<p class="mt-0.5 truncate font-mono text-meta text-fg-muted">
						{selectedField.key || $t('forms.ux.fieldKeyPlaceholder')} · {$t(
							`forms.fieldTypes.${selectedField.type}`
						)}
					</p>
				{/if}
			</div>
			<button
				type="button"
				class="rounded-control p-1.5 text-fg-muted hover:bg-surface md:hidden"
				aria-label={$t('common.close')}
				onclick={closePanel}
			>
				<X class="h-4 w-4" aria-hidden="true" />
			</button>
		</div>
		{#if selectedField}
			<div class="space-y-4 overflow-y-auto p-4 xl:max-h-[calc(100vh-11rem)]">
				{#if selectedFieldHidden || selectedFieldLocked}
					<div class="flex flex-wrap items-center gap-1.5">
						{#if selectedFieldHidden}
							<span
								class="rounded-[var(--radius-sm)] bg-warning-soft px-1.5 py-0.5 text-caption font-medium text-warning"
								data-designer-property-permission-hidden={selectedField.key}
							>
								{$t('forms.fieldHiddenBadge')}
							</span>
						{/if}
						{#if selectedFieldLocked}
							<span
								class="rounded-[var(--radius-sm)] bg-surface px-1.5 py-0.5 text-caption font-medium text-fg-muted"
								data-designer-property-permission-locked={selectedField.key}
							>
								{$t('forms.fieldLockedBadge')}
							</span>
						{/if}
					</div>
				{/if}
				<TextField
					label={$t('forms.fieldLabel')}
					error={issueText('/label')}
					value={selectedField.label}
					oninput={(event) => handleSelectedLabelInput(event.currentTarget.value)}
				/>
				<Select
					label={$t('forms.fieldType')}
					error={issueText('/type')}
					options={fieldTypeSelectOptions}
					value={selectedField.type}
					onchange={(next) => {
						if (next === null) return;
						if (onChangeFieldType) onChangeFieldType(selectedIndex, next as FormFieldType);
						else updateSelected({ type: next as FormFieldType });
					}}
				/>
				{#if selectedField.type === 'secret'}
					<p
						class="rounded-card border border-line bg-surface px-3 py-2 text-meta text-fg-muted"
						data-secret-designer-help
					>
						{$t('lowcode.forms.secret.designer.help')}
						{$t('lowcode.forms.secret.designer.unsupported')}
					</p>
				{/if}
				<label class="flex items-center gap-2 text-support text-fg">
					<input
						type="checkbox"
						class="h-4 w-4 rounded-control border-input text-fg"
						checked={selectedField.required}
						onchange={(event) =>
							updateSelected({
								required:
									event.currentTarget instanceof HTMLInputElement
										? event.currentTarget.checked
										: false
							})}
					/>
					{$t('forms.required')}
				</label>
				<details
					class="rounded-card border border-line bg-nav p-2.5"
					open={Boolean(issueText('/key'))}
					data-field-inspector-advanced-key
				>
					<summary
						class="flex cursor-pointer items-center justify-between gap-2 text-meta font-medium text-fg-muted"
					>
						<span>{$t('forms.ux.advancedFieldSettings')}</span>
						<span class="truncate font-mono text-caption"
							>{selectedField.key || $t('forms.ux.fieldKeyPlaceholder')}</span
						>
					</summary>
					<div class="mt-2.5 space-y-1.5">
						<TextField
							label={$t('forms.fieldKey')}
							error={issueText('/key')}
							style="font-family: var(--font-mono)"
							value={selectedField.key}
							oninput={(event) => handleSelectedKeyInput(event.currentTarget.value)}
						/>
						{#if !selectedField.field_id}
							<p class="text-caption text-fg-muted">{$t('forms.ux.autoGeneratedKeyHint')}</p>
						{/if}
					</div>
				</details>
				{#if selectedField.type === 'single_select' || selectedField.type === 'multi_select'}
					<SelectOptionsEditor
						fieldKey={selectedField.key}
						optionsText={selectedField.optionsText}
						optionColorsText={selectedField.optionColorsText}
						optionDisabledText={selectedField.optionDisabledText}
						optionArchivedText={selectedField.optionArchivedText}
						optionDescriptionsText={selectedField.optionDescriptionsText}
						optionGroupsText={selectedField.optionGroupsText}
						onchange={(patch) => updateSelected(patch)}
					/>
				{/if}
				{#if selectedField.type === 'amount'}
					<div class="grid grid-cols-2 gap-3">
						<TextField
							label={$t('forms.currency')}
							style="text-transform: uppercase"
							maxlength={3}
							value={selectedField.currency}
							oninput={(event) => updateSelected({ currency: event.currentTarget.value })}
						/>
						<TextField
							label={$t('forms.scale')}
							type="number"
							min="0"
							max="8"
							error={issueText('/amount/scale')}
							value={selectedField.scale}
							oninput={(event) => updateSelected({ scale: event.currentTarget.value })}
						/>
					</div>
				{/if}
				{#if ['formula', 'amount', 'number', 'integer'].includes(selectedField.type)}
					<div class="space-y-3 rounded-card border border-line p-3">
						<p class="text-meta font-semibold text-fg-muted">
							{$t('forms.formulaConfig')}
						</p>
						<Select
							label={$t('forms.formulaOp')}
							options={formulaOpOptions.filter(
								(op) => selectedField?.type === 'formula' || !op.value.startsWith('rollup_')
							)}
							value={selectedField.formulaOp}
							onchange={(next) => next !== null && updateSelected({ formulaOp: next })}
						/>
						{#if selectedField.formulaOp.startsWith('rollup_')}
							<TextField
								label={$t('forms.commerce.reverseKey')}
								value={selectedField.rollupReverse ?? ''}
								oninput={(e) => updateSelected({ rollupReverse: e.currentTarget.value })}
							/>
							{#if selectedField.formulaOp !== 'rollup_count'}
								<TextField
									label={$t('forms.commerce.field')}
									value={selectedField.formulaChildField}
									oninput={(e) => updateSelected({ formulaChildField: e.currentTarget.value })}
								/>
							{/if}
							<TextField
								label={$t('forms.commerce.where')}
								value={selectedField.rollupWhere ?? ''}
								oninput={(e) => updateSelected({ rollupWhere: e.currentTarget.value })}
							/>
						{:else if selectedField.formulaOp.startsWith('child_')}
							<div class="grid grid-cols-2 gap-3">
								<TextField
									label={$t('forms.relationKey')}
									style="font-family: var(--font-mono)"
									value={selectedField.formulaRelationKey}
									oninput={(event) =>
										updateSelected({ formulaRelationKey: event.currentTarget.value })}
								/>
								<TextField
									label={$t('forms.childField')}
									style="font-family: var(--font-mono)"
									value={selectedField.formulaChildField}
									oninput={(event) =>
										updateSelected({ formulaChildField: event.currentTarget.value })}
								/>
							</div>
						{:else}
							<Textarea
								label={$t('forms.formulaArgs')}
								rows={4}
								style="font-family: var(--font-mono)"
								value={selectedField.formulaArgsText}
								oninput={(event) => updateSelected({ formulaArgsText: event.currentTarget.value })}
							/>
						{/if}
						{#if selectedField.type === 'formula'}
							<TextField
								label={$t('forms.scale')}
								type="number"
								min="0"
								max="8"
								value={selectedField.formulaScale}
								oninput={(event) => updateSelected({ formulaScale: event.currentTarget.value })}
							/>
						{/if}
					</div>
				{/if}
				{#if selectedField.type === 'computed'}
					<Textarea
						label={$t('forms.commerce.expression')}
						error={issueText('/computed/cel')}
						rows={3}
						value={selectedField.computedCel ?? ''}
						oninput={(event) => updateSelected({ computedCel: event.currentTarget.value })}
					/>
					<Select
						label={$t('forms.computedResult')}
						options={['int', 'decimal', 'string', 'bool', 'timestamp'].map((value) => ({
							value,
							label: $t(`forms.ux.computedResults.${value}`)
						}))}
						error={issueText('/computed/result')}
						value={selectedField.computedResult ?? 'string'}
						onchange={(next) => next !== null && updateSelected({ computedResult: next })}
					/>
					<Button
						size="sm"
						variant="secondary"
						loading={validatingSchema}
						onclick={handleValidateSchema}>{$t('forms.commerce.validate')}</Button
					>
				{/if}
				{#if selectedField.type === 'relation' || selectedField.type === 'child_table'}
					<div class="space-y-3 rounded-card border border-line p-3">
						<p class="text-meta font-semibold text-fg-muted">
							{$t('forms.relationConfig')}
						</p>
						<div class="grid grid-cols-2 gap-3">
							{#if forms.length > 0}
								<label class="space-y-1">
									<span class="block text-meta font-medium text-fg-muted"
										>{$t('forms.targetForm')}</span
									>
									<select
										class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
										value={selectedField.relationFormKey}
										onchange={(event) =>
											updateSelected({ relationFormKey: event.currentTarget.value })}
									>
										<option value="">{$t('forms.ux.selectTargetForm')}</option>
										{#each forms as item (item.id)}
											<option value={item.key}>{item.name}</option>
										{/each}
										{#if selectedField.relationFormKey && !forms.some((item) => item.key === selectedField.relationFormKey)}
											<option value={selectedField.relationFormKey}>
												{selectedField.relationFormKey}
											</option>
										{/if}
									</select>
								</label>
							{:else}
								<TextField
									label={$t('forms.targetForm')}
									style="font-family: var(--font-mono)"
									value={selectedField.relationFormKey}
									oninput={(event) =>
										updateSelected({ relationFormKey: event.currentTarget.value })}
								/>
							{/if}
							<Select
								label={$t('forms.relationType')}
								options={[
									{ value: 'relation', label: $t('forms.ux.relationTypes.relation') },
									{ value: 'parent_child', label: $t('forms.ux.relationTypes.parent_child') }
								]}
								value={selectedField.type === 'child_table'
									? 'parent_child'
									: selectedField.relationType}
								disabled={selectedField.type === 'child_table'}
								onchange={(next) => next !== null && updateSelected({ relationType: next })}
							/>
						</div>
						<div class="grid grid-cols-2 gap-3">
							{#if relationTargetFields.length > 0}
								<label class="space-y-1">
									<span class="block text-meta font-medium text-fg-muted"
										>{$t('forms.displayField')}</span
									>
									<select
										class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
										value={selectedField.relationDisplayField}
										onchange={(event) =>
											updateSelected({ relationDisplayField: event.currentTarget.value })}
									>
										<option value="">{$t('forms.ux.selectDisplayField')}</option>
										{#each relationTargetFields as targetField (targetField.key)}
											<option value={targetField.key}>{fieldLabel(targetField)}</option>
										{/each}
										{#if selectedField.relationDisplayField && !relationTargetFields.some((item) => item.key === selectedField.relationDisplayField)}
											<option value={selectedField.relationDisplayField}>
												{selectedField.relationDisplayField}
											</option>
										{/if}
									</select>
								</label>
							{:else}
								<TextField
									label={$t('forms.displayField')}
									style="font-family: var(--font-mono)"
									value={selectedField.relationDisplayField}
									oninput={(event) =>
										updateSelected({ relationDisplayField: event.currentTarget.value })}
								/>
							{/if}
							<TextField
								label={$t('forms.relationKey')}
								style="font-family: var(--font-mono)"
								value={selectedField.relationKey}
								oninput={(event) => updateSelected({ relationKey: event.currentTarget.value })}
							/>
						</div>
					</div>
				{/if}
				<CommerceFieldSettings
					field={selectedField}
					{caps}
					{forms}
					fields={fieldDrafts}
					selectOptions={parseOptionsText(selectedField.optionsText)}
					update={updateSelected}
				/>
				{#if selectedField.type === 'attachment' || selectedField.type === 'image'}
					<div class="space-y-3 rounded-card border border-line p-3">
						<p class="text-meta font-semibold text-fg-muted">
							{$t('forms.attachmentConfig')}
						</p>
						<Textarea
							label={$t('forms.acceptedTypes')}
							rows={3}
							style="font-family: var(--font-mono)"
							value={selectedField.attachmentAcceptText}
							oninput={(event) =>
								updateSelected({ attachmentAcceptText: event.currentTarget.value })}
						/>
						<TextField
							label={$t('forms.maxSizeMb')}
							type="number"
							min="1"
							value={selectedField.attachmentMaxSizeMb}
							oninput={(event) =>
								updateSelected({ attachmentMaxSizeMb: event.currentTarget.value })}
						/>
						<div class="grid grid-cols-2 gap-2">
							{#if selectedField.type === 'attachment'}<label
									class="flex items-center gap-2 text-support text-fg"
								>
									<input
										type="checkbox"
										class="h-4 w-4 rounded-control border-input text-fg"
										checked={selectedField.attachmentMultiple}
										onchange={(event) =>
											updateSelected({
												attachmentMultiple:
													event.currentTarget instanceof HTMLInputElement
														? event.currentTarget.checked
														: false
											})}
									/>
									{$t('forms.multipleFiles')}
								</label>{/if}
							<label class="flex items-center gap-2 text-support text-fg">
								<input
									type="checkbox"
									class="h-4 w-4 rounded-control border-input text-fg"
									checked={selectedField.attachmentPreview}
									onchange={(event) =>
										updateSelected({
											attachmentPreview:
												event.currentTarget instanceof HTMLInputElement
													? event.currentTarget.checked
													: false
										})}
								/>
								{$t('forms.previewFiles')}
							</label>
						</div>
						<details
							class="rounded-control border border-line bg-nav p-2.5"
							data-attachment-advanced-storage
						>
							<summary class="cursor-pointer text-meta font-medium text-fg-muted">
								{$t('forms.ux.advancedStorageSettings')}
							</summary>
							<div class="mt-2.5 grid grid-cols-1 gap-2">
								<Select
									label={$t('forms.thumbnailFormat')}
									options={[
										{ value: 'png', label: 'PNG' },
										{ value: 'jpeg', label: 'JPEG' },
										{ value: 'webp', label: 'WebP' }
									]}
									value={selectedField.attachmentThumbnailFormat}
									onchange={(next) =>
										next !== null && updateSelected({ attachmentThumbnailFormat: next })}
								/>
								<Select
									label={$t('forms.previewFormat')}
									options={[
										{ value: 'png', label: 'PNG' },
										{ value: 'jpeg', label: 'JPEG' },
										{ value: 'webp', label: 'WebP' }
									]}
									value={selectedField.attachmentPreviewFormat}
									onchange={(next) =>
										next !== null && updateSelected({ attachmentPreviewFormat: next })}
								/>
								<div>
									<Textarea
										label={$t('forms.variantPolicies')}
										rows={3}
										style="font-family: var(--font-mono)"
										value={selectedField.attachmentVariantsText}
										placeholder={$t('forms.variantPolicyPlaceholder')}
										data-attachment-variants={selectedField.key}
										oninput={(event) =>
											updateSelected({ attachmentVariantsText: event.currentTarget.value })}
									/>
								</div>
								<Select
									label={$t('forms.storagePolicy')}
									options={[
										{ value: 'local', label: $t('forms.storagePolicyLocal') },
										{ value: 'private', label: $t('forms.storagePolicyPrivate') },
										{ value: 'external', label: $t('forms.storagePolicyExternal') }
									]}
									value={selectedField.attachmentStoragePolicy}
									onchange={(next) =>
										next !== null && updateSelected({ attachmentStoragePolicy: next })}
								/>
								<TextField
									label={$t('forms.retentionDays')}
									type="number"
									min="1"
									value={selectedField.attachmentRetentionDays}
									data-attachment-retention-days={selectedField.key}
									oninput={(event) =>
										updateSelected({ attachmentRetentionDays: event.currentTarget.value })}
								/>
								<TextField
									label={$t('forms.signedUrlTtlMinutes')}
									type="number"
									min="1"
									value={selectedField.attachmentSignedUrlTtlMinutes}
									data-attachment-signed-url-ttl={selectedField.key}
									oninput={(event) =>
										updateSelected({ attachmentSignedUrlTtlMinutes: event.currentTarget.value })}
								/>
							</div>
						</details>
					</div>
				{/if}
				<details
					class="rounded-card border border-line bg-raised"
					data-field-inspector-section="input-behavior"
				>
					<summary
						class="flex cursor-pointer list-none items-center justify-between gap-3 px-3 py-2 text-meta font-semibold text-fg-muted marker:hidden"
					>
						<span>{$t('forms.inputBehavior')}</span>
						<span class="font-normal normal-case text-fg-muted">
							{$t('forms.fieldInspectorAdvanced')}
						</span>
					</summary>
					<div class="space-y-3 border-t border-line p-3">
						{#if selectedField.type !== 'secret'}
							<TextField
								label={$t('forms.placeholder')}
								value={selectedField.placeholder}
								oninput={(event) => updateSelected({ placeholder: event.currentTarget.value })}
							/>
						{/if}
						<Textarea
							label={$t('forms.helpText')}
							rows={3}
							value={selectedField.helpText}
							oninput={(event) => updateSelected({ helpText: event.currentTarget.value })}
						/>
						{#if selectedField.type !== 'secret' && selectedField.defaultMode !== 'cel'}
							<TextField
								label={$t('forms.defaultValue')}
								value={selectedField.defaultValue}
								oninput={(event) => updateSelected({ defaultValue: event.currentTarget.value })}
							/>
						{/if}
						<div class="grid grid-cols-2 gap-2">
							<label class="flex items-center gap-2 text-support text-fg">
								<input
									type="checkbox"
									class="h-4 w-4 rounded-control border-input text-fg"
									checked={selectedField.listVisible}
									onchange={(event) =>
										updateSelected({
											listVisible:
												event.currentTarget instanceof HTMLInputElement
													? event.currentTarget.checked
													: true
										})}
								/>
								{$t('forms.listVisible')}
							</label>
							<label class="flex items-center gap-2 text-support text-fg">
								<input
									type="checkbox"
									class="h-4 w-4 rounded-control border-input text-fg"
									checked={selectedField.detailVisible}
									onchange={(event) =>
										updateSelected({
											detailVisible:
												event.currentTarget instanceof HTMLInputElement
													? event.currentTarget.checked
													: true
										})}
								/>
								{$t('forms.detailVisible')}
							</label>
							{#if selectedField.type !== 'secret'}
								<label class="col-span-2 flex items-center gap-2 text-support text-fg">
									<input
										type="checkbox"
										class="h-4 w-4 rounded-control border-input text-fg"
										checked={selectedField.readOnly}
										onchange={(event) =>
											updateSelected({
												readOnly:
													event.currentTarget instanceof HTMLInputElement
														? event.currentTarget.checked
														: false
											})}
									/>
									{$t('forms.readOnly')}
								</label>
							{/if}
						</div>
						<details
							class="rounded-control border border-line bg-nav p-2.5"
							open={selectedField.defaultMode === 'cel' ||
								Boolean(
									selectedField.conditionalHiddenWhenText.trim() ||
									selectedField.conditionalReadOnlyWhenText.trim()
								)}
							data-field-inspector-developer-conditions
						>
							<summary class="cursor-pointer text-meta font-medium text-fg-muted">
								{$t('forms.ux.advancedDeveloperRules')}
							</summary>
							<div class="mt-2.5 space-y-3">
								{#if selectedField.type !== 'secret'}
									<div class="space-y-2" data-field-default={selectedField.key}>
										<Select
											label={$t('lowcode.forms.designer.defaultMode')}
											options={defaultModeOptions}
											value={selectedField.defaultMode}
											onchange={(next) => next !== null && updateSelected({ defaultMode: next })}
										/>
										{#if selectedField.defaultMode === 'cel'}
											<TextField
												label={$t('lowcode.forms.designer.defaultCel')}
												style="font-family: var(--font-mono)"
												value={selectedField.defaultCel}
												placeholder={$t('forms.ux.defaultCelPlaceholder')}
												helper={defaultCelProblem
													? undefined
													: $t('lowcode.forms.designer.defaultCelHint')}
												error={defaultCelProblem
													? errorMessage(undefined, { code: defaultCelProblem }, $t, lang)
													: undefined}
												oninput={(event) =>
													updateSelected({ defaultCel: event.currentTarget.value })}
												data-field-default-cel
												data-field-default-problem={defaultCelProblem ?? undefined}
											/>
										{/if}
									</div>
								{/if}
								<div class="grid grid-cols-1 gap-3">
									<Textarea
										label={$t('forms.conditionalHiddenWhen')}
										rows={4}
										style="font-family: var(--font-mono)"
										value={selectedField.conditionalHiddenWhenText}
										placeholder={$t('forms.conditionalRulePlaceholder')}
										oninput={(event) =>
											updateSelected({ conditionalHiddenWhenText: event.currentTarget.value })}
										data-conditional-hidden-input={selectedField.key}
									/>
									<Textarea
										label={$t('forms.conditionalReadOnlyWhen')}
										rows={4}
										style="font-family: var(--font-mono)"
										value={selectedField.conditionalReadOnlyWhenText}
										placeholder={$t('forms.conditionalRulePlaceholder')}
										oninput={(event) =>
											updateSelected({ conditionalReadOnlyWhenText: event.currentTarget.value })}
										data-conditional-readonly-input={selectedField.key}
									/>
								</div>
							</div>
						</details>
					</div>
				</details>
				<details
					class="rounded-card border border-line bg-raised"
					data-field-inspector-section="validation"
					open={selectedField.rules.length > 0 || otherIssues.length > 0}
				>
					<summary
						class="flex cursor-pointer list-none items-center justify-between gap-3 px-3 py-2 text-meta font-semibold text-fg-muted marker:hidden"
					>
						<span>{$t('forms.validationRules')}</span>
						<span class="font-normal normal-case text-fg-muted">
							{$t('forms.fieldInspectorAdvanced')}
						</span>
					</summary>
					<div class="border-t border-line p-3">
						{#if selectedField.type === 'secret'}
							<p class="mb-2 text-meta text-fg-muted">
								{$t('lowcode.forms.secret.designer.rulesNote')}
							</p>
						{/if}
						{#key selectedField.field_id ?? selectedIndex}
							<FieldRulesEditor
								field={selectedField}
								fields={fieldDrafts}
								issues={otherIssues}
								{checkContext}
								onchange={updateSelected}
								oncheckserver={onCheckOnServer}
							/>
						{/key}
					</div>
				</details>
				<details
					data-field-safety="selected"
					data-field-safety-values={selectedValueCount}
					data-field-safety-dependencies={selectedDependencyCount}
					data-field-safety-blocking={selectedBlockingDependencyCount}
					open={selectedSafetyWarning || usageLoading}
					class="rounded-card border p-3 text-support {selectedBlockingDependencyCount > 0
						? 'border-danger bg-danger-soft text-danger'
						: selectedSafetyWarning
							? 'border-line bg-warning-soft text-warning'
							: 'border-line bg-success-soft text-success'}"
				>
					<summary
						class="flex cursor-pointer list-none items-center justify-between gap-3 marker:hidden"
					>
						<span class="flex items-center gap-2 font-medium">
							{#if selectedSafetyWarning || usageLoading}
								<AlertTriangle class="h-4 w-4 shrink-0" aria-hidden="true" />
							{:else}
								<ShieldCheck class="h-4 w-4 shrink-0" aria-hidden="true" />
							{/if}
							<span>{$t('forms.fieldSafetyTitle')}</span>
						</span>
						<span class="text-meta">
							{selectedSafetyWarning
								? $t('forms.fieldInspectorReview')
								: $t('forms.fieldInspectorClear')}
						</span>
					</summary>
					{#if usageLoading}
						<p class="mt-2 text-meta">{$t('forms.fieldSafetyLoading')}</p>
					{:else if selectedSafetyWarning}
						<div class="mt-2 grid grid-cols-2 gap-2 text-meta">
							<div>
								<span class="block">{$t('forms.valueUsage')}</span>
								<span class="font-mono font-semibold">{selectedValueCount}</span>
							</div>
							<div>
								<span class="block">{$t('forms.indexedUsage')}</span>
								<span class="font-mono font-semibold">{selectedIndexedCount}</span>
							</div>
							<div>
								<span class="block">{$t('forms.dependencyUsage')}</span>
								<span class="font-mono font-semibold">{selectedDependencyCount}</span>
							</div>
							<div>
								<span class="block">{$t('forms.blockingDependencies')}</span>
								<span class="font-mono font-semibold">{selectedBlockingDependencyCount}</span>
							</div>
						</div>
						{#if selectedFieldDependencies.length > 0}
							<ul class="mt-2 space-y-1 text-meta">
								{#each selectedFieldDependencies.slice(0, 4) as dependency, idx (idx)}
									<li class="break-words">
										<span class="font-medium">{dependencySourceLabel(dependency.source_type)}</span>
										{#if dependency.source_key}
											<span class="font-mono">/{dependency.source_key}</span>
										{/if}
										<span> · {dependency.reason}</span>
									</li>
								{/each}
							</ul>
						{/if}
					{:else}
						<p class="mt-2 text-meta">{$t('forms.fieldSafetyClear')}</p>
					{/if}
				</details>
				<div class="grid gap-2 pt-2">
					<Button size="md" variant="secondary" onclick={() => onDuplicateField?.(selectedIndex)}>
						<Copy class="mr-2 h-4 w-4" aria-hidden="true" />
						{$t('forms.duplicateField')}
					</Button>
					<Button
						size="md"
						variant="danger-quiet"
						disabled={removeDisabledReason !== null}
						disabledReason={removeDisabledReason ?? undefined}
						onclick={() => onRemoveField?.(selectedIndex)}
					>
						<Trash2 class="mr-2 h-4 w-4" aria-hidden="true" />
						{$t('forms.removeField')}
					</Button>
				</div>
			</div>
		{:else}
			<div class="p-4 text-support text-fg-muted">
				{$t('forms.noFieldSelected')}
			</div>
		{/if}
	</aside>
</section>
