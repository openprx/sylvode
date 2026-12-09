<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { t } from 'svelte-i18n';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));

	onMount(() => {
		const target = resolve('/(app)/workspace/[workspaceId]/spaces', { workspaceId });
		const query = page.url.search;
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- target resolved above
		void goto(`${target}${query}`, { replaceState: true });
	});
</script>

<div class="flex items-center justify-center py-12 text-support text-fg-muted">
	{$t('common.loading')}
</div>
