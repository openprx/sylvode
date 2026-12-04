<svelte:options runes />

<script lang="ts">
	import { FileDown, FileUp } from '@lucide/svelte';
	import { t } from 'svelte-i18n';
	import Button from '#lib/ui/button/Button.svelte';
	import { getFormsPageContext } from '#lib/forms/state/context.js';

	type ExportFormat = 'csv' | 'json' | 'attachments_zip';

	const fp = getFormsPageContext();
	const s = fp.state;
	const { exportCurrentView, exportCurrentViewJson, exportAttachmentPackage } = fp.exporter;
	const { openImportRecords, exportImportTemplate } = fp.importer;

	let exportFormat = $state<ExportFormat>('csv');

	const formatOptions = $derived<
		Array<{ value: ExportFormat; label: string; description: string }>
	>([
		{
			value: 'csv',
			label: $t('forms.ux.exportFormatCsv'),
			description: $t('forms.ux.exportFormatCsvDesc')
		},
		{
			value: 'json',
			label: $t('forms.ux.exportFormatJson'),
			description: $t('forms.ux.exportFormatJsonDesc')
		},
		{
			value: 'attachments_zip',
			label: $t('forms.ux.exportFormatAttachmentsZip'),
			description: $t('forms.ux.exportFormatAttachmentsZipDesc')
		}
	]);

	function handleExport() {
		if (exportFormat === 'csv') {
			void exportCurrentView();
		} else if (exportFormat === 'json') {
			void exportCurrentViewJson();
		} else {
			void exportAttachmentPackage();
		}
	}
</script>

<section class="grid gap-4 md:grid-cols-2" data-form-mode="import-export">
	<div
		class="flex flex-col justify-between gap-4 rounded-card border border-line bg-raised p-5"
		data-import-card
	>
		<div class="space-y-2">
			<div class="flex items-center gap-2">
				<span
					class="inline-flex h-8 w-8 items-center justify-center rounded-control bg-surface text-fg"
				>
					<FileUp class="h-4 w-4" aria-hidden="true" />
				</span>
				<h3 class="text-body font-semibold text-fg">
					{$t('forms.ux.importCardTitle')}
				</h3>
			</div>
			<p class="text-support text-fg-muted">
				{$t('forms.ux.importCardDescription')}
			</p>
		</div>

		<div class="flex flex-wrap items-center gap-2 pt-2">
			<Button variant="primary" size="sm" onclick={openImportRecords} data-import-open-wizard>
				<FileUp class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('forms.ux.openImportWizard')}
			</Button>

			<Button
				variant="secondary"
				size="sm"
				disabled={!s.selectedForm || s.visibleFields.length === 0}
				onclick={exportImportTemplate}
				data-import-template-export
				data-import-template-exported={s.exportedImportTemplate ? 'true' : undefined}
			>
				<FileDown class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('forms.downloadImportTemplate')}
			</Button>
		</div>
	</div>

	<div
		class="flex flex-col justify-between gap-4 rounded-card border border-line bg-raised p-5"
		data-export-card
	>
		<div class="space-y-3">
			<div class="space-y-2">
				<div class="flex items-center gap-2">
					<span
						class="inline-flex h-8 w-8 items-center justify-center rounded-control bg-surface text-fg"
					>
						<FileDown class="h-4 w-4" aria-hidden="true" />
					</span>
					<h3 class="text-body font-semibold text-fg">
						{$t('forms.ux.exportCardTitle')}
					</h3>
				</div>
				<p class="text-support text-fg-muted">
					{$t('forms.ux.exportCardDescription')}
				</p>
			</div>

			<fieldset class="space-y-2">
				<legend class="sr-only">{$t('forms.ux.exportFormatLabel')}</legend>
				{#each formatOptions as option (option.value)}
					<label
						class="flex cursor-pointer items-start gap-2.5 rounded-control border p-2.5 transition-colors {exportFormat ===
						option.value
							? 'border-fg bg-selected'
							: 'border-line bg-nav hover:bg-surface'}"
						data-export-format-option={option.value}
					>
						<input
							type="radio"
							name="form-export-format"
							class="mt-0.5 h-4 w-4 accent-primary"
							value={option.value}
							checked={exportFormat === option.value}
							onchange={() => (exportFormat = option.value)}
						/>
						<span class="min-w-0">
							<span class="block text-support font-medium text-fg">{option.label}</span>
							<span class="block text-meta text-fg-muted">{option.description}</span>
						</span>
					</label>
				{/each}
			</fieldset>
		</div>

		<div class="flex justify-end pt-1">
			<Button
				variant="primary"
				size="sm"
				loading={s.exportingRecords}
				disabled={s.exportingRecords}
				onclick={handleExport}
				data-export-download-action
			>
				<FileDown class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('forms.ux.downloadExport')}
			</Button>
		</div>
	</div>
</section>
