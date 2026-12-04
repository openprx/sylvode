<svelte:options runes />

<script lang="ts">
	import { page } from '$app/state';
	import SpacesWorkspacePage from '#lib/spaces/SpacesWorkspacePage.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
</script>

{#key workspaceId}
	<SpacesWorkspacePage {workspaceId} />
{/key}
