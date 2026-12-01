<svelte:options runes />

<script lang="ts">
	import { page } from '$app/state';
	import DraftsSection from '#lib/project/drafts/DraftsSection.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
</script>

{#key workspaceId}
	<DraftsSection {workspaceId} kind="bot_write" />
{/key}
