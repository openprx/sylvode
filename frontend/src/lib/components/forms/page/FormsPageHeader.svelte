<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { Plus, RefreshCw } from '@lucide/svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import ProjectPluginSettingsLink from '#lib/components/plugins/ProjectPluginSettingsLink.svelte';
	import { getFormsPageContext } from '#lib/forms/state/context.js';

	const fp = getFormsPageContext();
	const s = fp.state;
	const { loadForms } = fp.loaders;

	const compactDataChrome = $derived(
		Boolean(s.selectedForm && s.activeMode === 'data' && !s.showCreateForm)
	);
</script>

{#if compactDataChrome}
	<div
		class="flex flex-wrap items-center justify-end gap-2 text-support text-fg-muted empty:hidden"
	>
		<ProjectPluginSettingsLink workspaceId={s.workspaceId} projectId={s.projectId} />
	</div>
{:else}
	<div
		class="flex flex-col gap-3 border-b border-line pb-4 sm:flex-row sm:items-center sm:justify-between"
	>
		<div>
			<h1 class="text-page font-semibold text-fg">
				{$t('forms.title')}
			</h1>
		</div>

		<div class="flex flex-wrap items-center gap-2">
			<ProjectPluginSettingsLink workspaceId={s.workspaceId} projectId={s.projectId} />
			{#if s.selectedForm}
				<Button variant="secondary" onclick={() => loadForms()}>
					<RefreshCw class="h-4 w-4" aria-hidden="true" />
					{$t('forms.refresh')}
				</Button>
			{/if}

			<Button variant="primary" onclick={() => (s.showCreateForm = !s.showCreateForm)}>
				<Plus class="h-4 w-4" aria-hidden="true" />
				{$t('forms.newForm')}
			</Button>
		</div>
	</div>
{/if}
