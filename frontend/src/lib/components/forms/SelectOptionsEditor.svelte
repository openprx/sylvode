<svelte:options runes />

<script lang="ts">
	import { tick } from 'svelte';
	import { t } from 'svelte-i18n';
	import { MoreHorizontal, Plus, X } from '@lucide/svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Popover from './Popover.svelte';
	import {
		createSelectOptionRow,
		OPTION_SWATCH_PRESETS,
		parseSelectOptionRows,
		selectOptionTextSignature,
		serializeSelectOptionRows,
		type SelectOptionRow,
		type SelectOptionTextFields
	} from '#lib/forms/select-options.js';

	interface Props extends SelectOptionTextFields {
		fieldKey?: string;
		onchange: (patch: SelectOptionTextFields) => void;
	}

	let {
		fieldKey = '',
		optionsText,
		optionColorsText,
		optionDisabledText,
		optionArchivedText,
		optionDescriptionsText,
		optionGroupsText,
		onchange
	}: Props = $props();

	let rows = $state<SelectOptionRow[]>([]);
	let lastSignature = '';
	let expandedRowId = $state<string | null>(null);
	let colorRowId = $state<string | null>(null);
	let colorAnchor = $state<HTMLElement | null>(null);

	$effect(() => {
		const incoming: SelectOptionTextFields = {
			optionsText,
			optionColorsText,
			optionDisabledText,
			optionArchivedText,
			optionDescriptionsText,
			optionGroupsText
		};
		const signature = selectOptionTextSignature(incoming);
		if (signature !== lastSignature) {
			lastSignature = signature;
			rows = parseSelectOptionRows(incoming);
			expandedRowId = null;
			colorRowId = null;
		}
	});

	function commit(nextRows: SelectOptionRow[]) {
		rows = nextRows;
		const serialized = serializeSelectOptionRows(nextRows);
		lastSignature = selectOptionTextSignature(serialized);
		onchange(serialized);
	}

	function updateRow(id: string, patch: Partial<SelectOptionRow>) {
		commit(rows.map((row) => (row.id === id ? { ...row, ...patch } : row)));
	}

	function removeRow(id: string) {
		if (expandedRowId === id) expandedRowId = null;
		if (colorRowId === id) colorRowId = null;
		commit(rows.filter((row) => row.id !== id));
	}

	async function addOption() {
		const nextRow = createSelectOptionRow();
		rows = [...rows, nextRow];
		await tick();
		document
			.querySelector<HTMLInputElement>(`[data-select-option-input="${CSS.escape(nextRow.id)}"]`)
			?.focus();
	}

	function openColorPicker(id: string, event: MouseEvent) {
		const target = event.currentTarget as HTMLElement;
		if (colorRowId === id) {
			colorRowId = null;
			colorAnchor = null;
			return;
		}
		colorRowId = id;
		colorAnchor = target;
	}

	const activeColorRow = $derived(rows.find((row) => row.id === colorRowId) ?? null);
</script>

<div class="space-y-2" data-select-options-editor={fieldKey}>
	<div class="flex items-center justify-between gap-2">
		<span class="text-meta font-medium text-fg-muted">{$t('forms.optionList')}</span>
		<span class="text-caption text-fg-muted">{rows.length}</span>
	</div>

	{#if rows.length === 0}
		<p
			class="rounded-control border border-dashed border-line bg-surface px-3 py-2 text-meta text-fg-muted"
		>
			{$t('forms.ux.noOptionsYet')}
		</p>
	{:else}
		<div class="space-y-1.5">
			{#each rows as row, index (row.id)}
				{@const hasAdvanced = Boolean(
					row.group.trim() || row.description.trim() || row.disabled || row.archived
				)}
				<div
					class="rounded-control border border-line bg-raised p-1.5"
					data-select-option-row={index}
				>
					<div class="flex items-center gap-1.5">
						<button
							type="button"
							class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-control border border-input bg-field hover:bg-surface"
							aria-label={$t('forms.ux.optionColorPicker')}
							title={$t('forms.ux.optionColorPicker')}
							data-select-option-color={index}
							onclick={(event) => openColorPicker(row.id, event)}
						>
							{#if row.color}
								<span
									class="h-4 w-4 rounded-full ring-1 ring-line"
									style={`background-color: ${row.color};`}
									aria-hidden="true"
								></span>
							{:else}
								<span
									class="h-4 w-4 rounded-full border border-dashed border-fg-muted"
									aria-hidden="true"
								></span>
							{/if}
						</button>

						<input
							type="text"
							class="min-w-0 flex-1 rounded-control border border-input bg-field px-2.5 py-1.5 text-support text-fg"
							value={row.label}
							placeholder={$t('forms.ux.optionLabelPlaceholder')}
							aria-label={$t('forms.ux.optionLabelPlaceholder')}
							data-select-option-input={row.id}
							oninput={(event) => updateRow(row.id, { label: event.currentTarget.value })}
						/>

						<button
							type="button"
							class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg {expandedRowId ===
								row.id || hasAdvanced
								? 'bg-surface text-fg'
								: ''}"
							aria-label={$t('forms.ux.optionMoreSettings')}
							aria-expanded={expandedRowId === row.id}
							title={$t('forms.ux.optionMoreSettings')}
							data-select-option-more={index}
							onclick={() => (expandedRowId = expandedRowId === row.id ? null : row.id)}
						>
							<MoreHorizontal class="h-4 w-4" aria-hidden="true" />
						</button>

						<button
							type="button"
							class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-control text-fg-muted hover:bg-danger-soft hover:text-danger"
							aria-label={$t('forms.ux.removeOption')}
							title={$t('forms.ux.removeOption')}
							data-select-option-remove={index}
							onclick={() => removeRow(row.id)}
						>
							<X class="h-4 w-4" aria-hidden="true" />
						</button>
					</div>

					{#if hasAdvanced && expandedRowId !== row.id}
						<div class="mt-1.5 flex flex-wrap items-center gap-1.5 pl-9 text-caption text-fg-muted">
							{#if row.group.trim()}
								<span class="rounded-control bg-surface px-1.5 py-0.5">{row.group.trim()}</span>
							{/if}
							{#if row.disabled}
								<span class="rounded-control bg-warning-soft px-1.5 py-0.5 text-warning"
									>{$t('forms.ux.optionDisabledTag')}</span
								>
							{/if}
							{#if row.archived}
								<span class="rounded-control bg-surface px-1.5 py-0.5"
									>{$t('forms.ux.optionArchivedTag')}</span
								>
							{/if}
						</div>
					{/if}

					{#if expandedRowId === row.id}
						<div
							class="mt-2 space-y-2 border-t border-line pt-2 text-meta"
							data-select-option-advanced={index}
						>
							<div class="grid gap-2 sm:grid-cols-2">
								<label class="space-y-1">
									<span class="text-caption font-medium text-fg-muted"
										>{$t('forms.ux.optionGroupLabel')}</span
									>
									<input
										type="text"
										class="w-full rounded-control border border-input bg-field px-2.5 py-1 text-meta text-fg"
										value={row.group}
										placeholder={$t('forms.ux.optionGroupPlaceholder')}
										oninput={(event) => updateRow(row.id, { group: event.currentTarget.value })}
									/>
								</label>

								<label class="space-y-1">
									<span class="text-caption font-medium text-fg-muted"
										>{$t('forms.ux.optionDescriptionLabel')}</span
									>
									<input
										type="text"
										class="w-full rounded-control border border-input bg-field px-2.5 py-1 text-meta text-fg"
										value={row.description}
										placeholder={$t('forms.ux.optionDescriptionPlaceholder')}
										oninput={(event) =>
											updateRow(row.id, { description: event.currentTarget.value })}
									/>
								</label>
							</div>

							<div class="space-y-1.5">
								<label class="flex items-center gap-2 text-meta text-fg">
									<input
										type="checkbox"
										class="h-4 w-4 rounded border-input accent-primary"
										checked={row.disabled}
										onchange={(event) =>
											updateRow(row.id, { disabled: event.currentTarget.checked })}
									/>
									<span>{$t('forms.ux.optionDisableLabel')}</span>
								</label>

								<label class="flex items-center gap-2 text-meta text-fg">
									<input
										type="checkbox"
										class="h-4 w-4 rounded border-input accent-primary"
										checked={row.archived}
										onchange={(event) =>
											updateRow(row.id, { archived: event.currentTarget.checked })}
									/>
									<span>{$t('forms.ux.optionArchiveLabel')}</span>
								</label>
							</div>
						</div>
					{/if}
				</div>
			{/each}
		</div>
	{/if}

	<Button size="sm" variant="secondary" onclick={addOption} data-select-option-add>
		<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
		{$t('forms.ux.addOption')}
	</Button>

	<Popover
		open={Boolean(activeColorRow)}
		anchor={colorAnchor}
		onclose={() => (colorRowId = null)}
		role="dialog"
		label={$t('forms.ux.optionColorPicker')}
		width={220}
		testId="option-color-popover"
	>
		{#if activeColorRow}
			<div class="space-y-2.5 p-1">
				<div class="grid grid-cols-4 gap-1.5">
					{#each OPTION_SWATCH_PRESETS as preset (preset.key)}
						<button
							type="button"
							class="flex h-8 items-center justify-center rounded-control border hover:bg-surface {activeColorRow.color.toLowerCase() ===
							preset.hex.toLowerCase()
								? 'border-fg ring-1 ring-fg'
								: 'border-line'}"
							aria-label={$t(`forms.ux.swatchColors.${preset.key}`)}
							title={$t(`forms.ux.swatchColors.${preset.key}`)}
							onclick={() => {
								updateRow(activeColorRow.id, { color: preset.hex });
								colorRowId = null;
							}}
						>
							<span
								class="h-4 w-4 rounded-full"
								style={`background-color: ${preset.hex};`}
								aria-hidden="true"
							></span>
						</button>
					{/each}
				</div>

				<div class="flex items-center justify-between gap-2 border-t border-line pt-2">
					<label class="inline-flex cursor-pointer items-center gap-1.5 text-meta text-fg">
						<input
							type="color"
							class="h-6 w-6 cursor-pointer rounded border border-input bg-field p-0.5"
							value={activeColorRow.color || OPTION_SWATCH_PRESETS[0].hex}
							oninput={(event) =>
								updateRow(activeColorRow.id, { color: event.currentTarget.value })}
						/>
						<span>{$t('forms.ux.optionColorCustom')}</span>
					</label>

					{#if activeColorRow.color}
						<button
							type="button"
							class="rounded-control px-2 py-1 text-caption font-medium text-fg-muted hover:bg-surface hover:text-fg"
							onclick={() => {
								updateRow(activeColorRow.id, { color: '' });
								colorRowId = null;
							}}
						>
							{$t('forms.ux.optionColorClear')}
						</button>
					{/if}
				</div>
			</div>
		{/if}
	</Popover>
</div>
