<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { workspacesApi, type Workspace } from '#lib/api/workspaces.js';
	import { isNotEnabled, oauthApi } from '#lib/api/oauth.js';
	import { toast } from '#lib/stores/toast.js';
	import DestructiveDialog from '#lib/ui/dialog/DestructiveDialog.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import Card from '#lib/components/Card.svelte';
	import Input from '#lib/components/Input.svelte';
	import Textarea from '#lib/components/Textarea.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import ConnectedAppsWorkspace from '#lib/oauth/ConnectedAppsWorkspace.svelte';
	import GlobalSettingsPanel from '#lib/enterprise/GlobalSettingsPanel.svelte';
	import SsoSettingsPanel from '#lib/enterprise/SsoSettingsPanel.svelte';
	import GdprCompliancePanel from '#lib/enterprise/GdprCompliancePanel.svelte';

	const workspaceId = requireRouteParam(page.params.workspaceId, 'workspaceId');

	let loading = $state(true);
	let saving = $state(false);
	let deleting = $state(false);
	let deleteDialogOpen = $state(false);
	let deleteConfirmInput = $state('');
	let workspace = $state<Workspace | null>(null);
	let oauthEnabled = $state(false);
	let form = $state({ name: '', slug: '', description: '' });

	const deleteNameMatched = $derived(
		Boolean(workspace && deleteConfirmInput.trim() === workspace.name)
	);

	onMount(async () => {
		await loadWorkspace();
	});

	async function loadWorkspace() {
		loading = true;
		const [response, oauthProbe] = await Promise.all([
			workspacesApi.get(workspaceId),
			oauthApi.getWorkspaceSetting(workspaceId).catch(() => null)
		]);
		oauthEnabled = Boolean(
			oauthProbe &&
			(oauthProbe.ok ||
				(!isNotEnabled(oauthProbe.failure) &&
					oauthProbe.failure.status !== 403 &&
					oauthProbe.failure.status !== 404))
		);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else if (response.data) {
			workspace = response.data;
			form = {
				name: response.data.name,
				slug: response.data.slug,
				description: response.data.description ?? ''
			};
		}
		loading = false;
	}

	async function saveWorkspace() {
		if (saving) return;
		if (!form.name.trim()) {
			toast.error(get(t)('workspace.enterName'));
			return;
		}
		saving = true;
		const response = await workspacesApi.update(workspaceId, {
			name: form.name.trim(),
			description: form.description.trim() || undefined
		});
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('workspace.settingsSaved'));
			await loadWorkspace();
		}
		saving = false;
	}

	function openDeleteDialog() {
		if (!workspace) return;
		deleteConfirmInput = '';
		deleteDialogOpen = true;
	}

	function closeDeleteDialog() {
		if (deleting) return;
		deleteDialogOpen = false;
		deleteConfirmInput = '';
	}

	async function confirmDeleteWorkspace() {
		if (!workspace || !deleteNameMatched || deleting) return;

		deleting = true;
		const response = await workspacesApi.delete(workspaceId);
		if (response.code !== 0) {
			toast.error(describeResult(response));
			deleting = false;
			return;
		}

		deleteDialogOpen = false;
		deleteConfirmInput = '';
		toast.success(get(t)('workspace.deleteSuccess'));
		goto(resolve('/(app)/workspace'));
	}
</script>

<div class="mx-auto max-w-5xl space-y-6">
	<PageHeader
		flush
		title={$t('workspace.settingsTitle')}
		description={$t('workspace.settingsSubtitle')}
	/>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
			{$t('common.loading')}
		</div>
	{:else}
		<Card>
			<h2 class="text-subhead font-semibold text-fg">
				{$t('workspace.basicInfo')}
			</h2>
			<div class="mt-4 grid grid-cols-1 gap-4">
				<Input label={$t('workspace.name')} bind:value={form.name} required />
				<Input
					label={$t('uxP4.workspaceSettings.slugLabel')}
					bind:value={form.slug}
					readonly
					helperText={$t('workspace.slugReadonlyHint')}
				/>
				<Textarea
					label={$t('workspace.description')}
					placeholder={$t('uxP4.workspaceSettings.descriptionPlaceholder')}
					bind:value={form.description}
					rows={4}
				/>
			</div>
			<div class="mt-4 flex justify-end">
				<Button variant="primary" loading={saving} onclick={saveWorkspace}
					>{$t('settings.save')}</Button
				>
			</div>
		</Card>

		{#if oauthEnabled}
			<ConnectedAppsWorkspace {workspaceId} workspaceName={workspace?.name ?? ''} />
		{/if}

		<GlobalSettingsPanel {workspaceId} />

		<SsoSettingsPanel {workspaceId} />

		<GdprCompliancePanel {workspaceId} />

		<Card>
			<h2 class="text-subhead font-semibold text-danger">{$t('workspace.dangerZone')}</h2>
			<p class="mt-2 text-support text-fg-muted">{$t('workspace.deleteDesc')}</p>
			<div class="mt-4">
				<Button variant="danger-quiet" loading={deleting} onclick={openDeleteDialog}
					>{$t('workspace.deleteWorkspace')}</Button
				>
			</div>
		</Card>
	{/if}
</div>

{#if workspace}
	<DestructiveDialog
		open={deleteDialogOpen}
		title={$t('workspace.deleteTitle', { values: { name: workspace.name } })}
		confirmLabel={$t('workspace.deleteAction', { values: { name: workspace.name } })}
		busy={deleting}
		confirmDisabled={!deleteNameMatched}
		confirmDisabledReason={!deleteNameMatched
			? $t('uxGuardrails.workspaceDelete.mismatchHint')
			: undefined}
		onconfirm={confirmDeleteWorkspace}
		onclose={closeDeleteDialog}
		testId="workspace-delete-dialog"
	>
		<div class="space-y-4">
			<p class="text-support text-fg-muted">{$t('workspace.deleteBody')}</p>
			<p class="text-support font-medium text-fg">
				{$t('uxGuardrails.workspaceDelete.typeNamePrompt', { values: { name: workspace.name } })}
			</p>
			<Input
				label={$t('uxGuardrails.workspaceDelete.inputLabel')}
				placeholder={$t('uxGuardrails.workspaceDelete.inputPlaceholder', {
					values: { name: workspace.name }
				})}
				bind:value={deleteConfirmInput}
				autocomplete="off"
			/>
		</div>
	</DestructiveDialog>
{/if}
