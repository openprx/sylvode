<svelte:options runes />

<script lang="ts">
	import { resolve } from '$app/paths';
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
	<div class="flex flex-wrap items-center justify-between gap-2 text-support text-fg-muted">
		<nav aria-label={$t('forms.title')}>
			<a href={resolve('/(app)/workspace')} class="hover:text-fg">{$t('forms.workspace')}</a>
			<span class="mx-1 text-fg-muted">/</span>
			<a
				href={resolve('/(app)/workspace/[workspaceId]/projects', { workspaceId: s.workspaceId })}
				class="hover:text-fg">{$t('forms.projects')}</a
			>
			<span class="mx-1 text-fg-muted">/</span>
			<a
				href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]', {
					workspaceId: s.workspaceId,
					projectId: s.projectId
				})}
				class="hover:text-fg">{s.project?.name ?? $t('forms.projectFallback')}</a
			>
			<span class="mx-1 text-fg-muted">/</span>
			<span class="font-medium text-fg">{$t('forms.title')}</span>
		</nav>

		<ProjectPluginSettingsLink workspaceId={s.workspaceId} projectId={s.projectId} />
	</div>
{:else}
	<div
		class="flex flex-col gap-3 border-b border-line pb-4 sm:flex-row sm:items-center sm:justify-between"
	>
		<div>
			<div class="text-support text-fg-muted">
				<a href={resolve('/(app)/workspace')} class="hover:text-fg">{$t('forms.workspace')}</a>
				<span class="mx-1 text-fg-muted">/</span>

				<a
					href={resolve('/(app)/workspace/[workspaceId]/projects', { workspaceId: s.workspaceId })}
					class="hover:text-fg">{$t('forms.projects')}</a
				>

				<span class="mx-1 text-fg-muted">/</span>

				<a
					href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]', {
						workspaceId: s.workspaceId,
						projectId: s.projectId
					})}
					class="hover:text-fg">{s.project?.name ?? $t('forms.projectFallback')}</a
				>
			</div>

			<h1 class="mt-2 text-page font-semibold text-fg">
				{$t('forms.title')}
			</h1>
		</div>

		<div class="flex flex-wrap gap-2">
			<ProjectPluginSettingsLink workspaceId={s.workspaceId} projectId={s.projectId} />
			<Button variant="secondary" onclick={() => loadForms()}>
				<RefreshCw class="mr-2 h-4 w-4" aria-hidden="true" />
				{$t('forms.refresh')}
			</Button>

			<Button variant="primary" onclick={() => (s.showCreateForm = !s.showCreateForm)}>
				<Plus class="mr-2 h-4 w-4" aria-hidden="true" />
				{$t('forms.newForm')}
			</Button>
		</div>
	</div>
{/if}
