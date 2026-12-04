<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import Button from '#lib/ui/button/Button.svelte';
	import FormPluginToolbar from '#lib/components/plugins/FormPluginToolbar.svelte';
	import Popover from '#lib/components/forms/Popover.svelte';
	import type { FormWorkflowMode } from '#lib/components/forms/FormWorkflowTabs.svelte';
	import {
		ChevronDown,
		FileText,
		FileUp,
		KeyRound,
		Plus,
		RefreshCw,
		Settings,
		Shield,
		TableProperties
	} from '@lucide/svelte';
	import { getFormsPageContext } from '#lib/forms/state/context.js';

	const fp = getFormsPageContext();
	const s = fp.state;
	const { loadForms } = fp.loaders;
	const { handleFormChange, openRecordCreateDrawer, handleModeChange } = fp.records;

	let settingsOpen = $state(false);
	let settingsButton = $state<HTMLButtonElement | null>(null);

	function chooseMode(mode: FormWorkflowMode) {
		settingsOpen = false;
		handleModeChange(mode);
	}

	const menuItemClass =
		'flex min-h-9 w-full items-center gap-2 rounded-row px-2.5 py-1.5 text-left text-support text-fg hover:bg-surface focus:bg-surface';
</script>

<section class="rounded-card border border-line bg-raised px-3 py-2.5" data-form-data-list-toolbar>
	<div class="flex flex-wrap items-center justify-between gap-2">
		<div class="flex min-w-0 flex-wrap items-center gap-2">
			<label class="sr-only" for="form-switcher">{$t('forms.dataTableSwitcher')}</label>
			<select
				id="form-switcher"
				aria-label={$t('forms.dataTableSwitcher')}
				value={s.selectedFormId}
				onchange={handleFormChange}
				class="h-8 min-w-44 max-w-xs rounded-control border border-input bg-field px-2.5 text-label font-semibold text-fg"
			>
				{#each s.forms as form (form.id)}
					<option value={form.id}>{form.name}</option>
				{/each}
			</select>

			<span class="rounded-control bg-surface px-2 py-0.5 text-meta text-fg-muted">
				{#if s.recordsLoading}
					{$t('common.loading')}
				{:else if s.viewRecords.length === s.records.length}
					{$t('forms.rows', { values: { count: s.records.length } })}
				{:else}
					{$t('forms.filteredRows', {
						values: { visible: s.viewRecords.length, total: s.records.length }
					})}
				{/if}
			</span>
		</div>

		<div class="flex flex-wrap items-center gap-2">
			<FormPluginToolbar
				workspaceId={s.workspaceId}
				projectId={s.projectId}
				form={s.selectedForm}
			/>

			<Button variant="secondary" size="sm" onclick={() => (s.showCreateForm = !s.showCreateForm)}>
				<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('forms.newForm')}
			</Button>

			<button
				type="button"
				bind:this={settingsButton}
				class="inline-flex h-8 items-center gap-1.5 rounded-control border border-input bg-raised px-2.5 text-label font-medium text-fg hover:bg-surface"
				aria-haspopup="menu"
				aria-expanded={settingsOpen}
				aria-controls="form-settings-menu"
				data-form-settings-trigger
				onclick={() => (settingsOpen = !settingsOpen)}
			>
				<Settings class="h-3.5 w-3.5" aria-hidden="true" />
				<span>{$t('forms.ux.formSettings')}</span>
				<ChevronDown class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
			</button>

			<Popover
				open={settingsOpen}
				anchor={settingsButton}
				onclose={() => (settingsOpen = false)}
				role="menu"
				label={$t('forms.ux.formSettings')}
				align="end"
				width={220}
				id="form-settings-menu"
				testId="form-settings-menu"
			>
				<div class="space-y-0.5" data-form-settings-menu role="none">
					<button
						type="button"
						role="menuitem"
						class={menuItemClass}
						data-form-settings-mode="design"
						onclick={() => chooseMode('design')}
					>
						<TableProperties class="h-4 w-4 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.modes.design')}</span>
					</button>

					<button
						type="button"
						role="menuitem"
						class={menuItemClass}
						data-form-settings-mode="layout"
						onclick={() => chooseMode('layout')}
					>
						<FileText class="h-4 w-4 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.modes.layout')}</span>
					</button>

					<button
						type="button"
						role="menuitem"
						class={menuItemClass}
						data-form-settings-mode="permissions"
						onclick={() => chooseMode('permissions')}
					>
						<Shield class="h-4 w-4 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.modes.permissions')}</span>
					</button>

					<button
						type="button"
						role="menuitem"
						class={menuItemClass}
						data-form-settings-mode="importExport"
						onclick={() => chooseMode('importExport')}
					>
						<FileUp class="h-4 w-4 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.modes.importExport')}</span>
					</button>

					{#if s.canEditReveal && s.secretFields.length > 0}
						<button
							type="button"
							role="menuitem"
							class={menuItemClass}
							data-secret-audit-open
							data-form-settings-mode="secretAudit"
							onclick={() => chooseMode('secretAudit')}
						>
							<KeyRound class="h-4 w-4 text-fg-muted" aria-hidden="true" />
							<span>{$t('forms.modes.secretAudit')}</span>
						</button>
					{/if}

					<div class="my-1 border-t border-line" role="separator"></div>

					<button
						type="button"
						role="menuitem"
						class={menuItemClass}
						onclick={() => {
							settingsOpen = false;
							void loadForms();
						}}
					>
						<RefreshCw class="h-4 w-4 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.refresh')}</span>
					</button>
				</div>
			</Popover>

			<Button variant="primary" size="sm" onclick={openRecordCreateDrawer}>
				<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('forms.newRecordAction')}
			</Button>
		</div>
	</div>
</section>
