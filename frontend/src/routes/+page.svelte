<script lang="ts">
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import { onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { workspacesApi } from '#lib/api/workspaces.js';
	import { browserStorage, parseShellFile, readJson, shellStateKey } from '#lib/shell/storage.js';
	import { PERSONAL_SCOPE } from '#lib/shell/destinations.js';
	import { get } from 'svelte/store';

	onMount(async () => {
		const user = get(authStore).user;
		if (!user) {
			await goto(resolve('/(auth)/auth/login'), { replaceState: true });
			return;
		}

		// Smart landing: resume the last visited workspace if still accessible,
		// or enter the sole workspace directly instead of stopping at a selector screen.
		const shellFile = parseShellFile(readJson(browserStorage('local'), shellStateKey(user.id)));
		const preferredId =
			shellFile.scope !== PERSONAL_SCOPE ? shellFile.scope : shellFile.lastWorkspaceId;

		try {
			const res = await workspacesApi.list();
			const list = res.code === 0 && res.data ? (res.data.items ?? []) : [];
			if (preferredId && list.some((w) => w.id === preferredId)) {
				await goto(resolve('/(app)/workspace/[workspaceId]', { workspaceId: preferredId }), {
					replaceState: true
				});
				return;
			}
			if (list.length === 1) {
				await goto(resolve('/(app)/workspace/[workspaceId]', { workspaceId: list[0].id }), {
					replaceState: true
				});
				return;
			}
		} catch {
			// Fall back cleanly to the Personal Hall.
		}

		await goto(resolve('/(app)/workspace'), { replaceState: true });
	});
</script>

<div class="container">
	<p class="status">{$t('landing.redirecting')}</p>
</div>

<style>
	.container {
		display: flex;
		align-items: center;
		justify-content: center;
		min-height: 100vh;
		text-align: center;
	}

	.status {
		font-size: var(--rf-size-body);
		color: var(--rf-secondary);
	}
</style>
