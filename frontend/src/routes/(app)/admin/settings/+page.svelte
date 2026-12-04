<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { goto } from '$app/navigation';
	import { authApi } from '#lib/api/auth.js';
	import { toast } from '#lib/stores/toast.js';
	import { isAdminUser } from '#lib/utils/auth.js';
	import ConnectedAppsAdmin from '#lib/oauth/ConnectedAppsAdmin.svelte';
	import TestEmailControl from '#lib/notifications/TestEmailControl.svelte';

	onMount(async () => {
		const meResponse = await authApi.me();
		if (meResponse.code !== 0 || !isAdminUser(meResponse.data?.user ?? null)) {
			toast.error(get(t)('admin.settingsAdminOnly'));
			goto(resolve('/(app)/workspace'));
		}
	});
</script>

<div class="mx-auto max-w-5xl space-y-6">
	<PageHeader
		flush
		title={$t('admin.systemSettings')}
		description={$t('admin.settingsDescription')}
	/>

	<TestEmailControl />

	<ConnectedAppsAdmin />

	<div class="rounded-card border border-line bg-surface px-4 py-3 space-y-1">
		<p class="text-support font-medium text-fg">
			{$t('uxGuardrails.admin.serverConfigTitle')}
		</p>
		<p class="text-support text-fg-muted">
			{$t('uxGuardrails.admin.serverConfigNote')}
		</p>
	</div>
</div>
