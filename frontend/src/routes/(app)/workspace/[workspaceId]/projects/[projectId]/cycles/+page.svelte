<svelte:options runes />

<script lang="ts">
	import { page } from '$app/state';
	import CyclesWorkspace from '#lib/cycles/CyclesWorkspace.svelte';
	import { authStore } from '#lib/stores/auth.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	const workspace = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const project = $derived(requireRouteParam(page.params.projectId, 'projectId'));
</script>

{#key workspace + project + ($authStore.user?.id ?? '')}<CyclesWorkspace
		{workspace}
		{project}
	/>{/key}
