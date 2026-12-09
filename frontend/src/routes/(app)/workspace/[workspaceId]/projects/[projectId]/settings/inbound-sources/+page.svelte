<svelte:options runes />

<script lang="ts">
	import { page } from '$app/state';
	import AlertsHub from '#lib/project/inbound/AlertsHub.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));
</script>

{#key projectId}
	<AlertsHub {workspaceId} {projectId} activeTab="sources" />
{/key}
