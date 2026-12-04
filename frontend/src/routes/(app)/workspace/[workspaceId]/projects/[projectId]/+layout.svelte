<script lang="ts">
	import { getContext, type Snippet } from 'svelte';
	import { page } from '$app/state';
	import { PLUGIN_ADMIN_CONTEXT } from '#lib/plugins/context.js';
	import ProjectWorkspaceNav from '#lib/components/overview/ProjectWorkspaceNav.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	let { children }: { children: Snippet } = $props();

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));
	const isAdminFn = getContext<(() => boolean) | undefined>(PLUGIN_ADMIN_CONTEXT);
	const isAdmin = $derived(isAdminFn ? isAdminFn() : false);

	const showProjectNav = $derived.by(() => {
		const routeId = page.route.id ?? '';
		if (routeId.includes('/settings')) return false;
		if (routeId.includes('/issues/[issueId]')) return false;
		if (routeId.includes('/forms/records/[recordId]')) return false;
		if (routeId.includes('/audit-reports/[id]')) return false;
		return true;
	});
</script>

{#if showProjectNav}
	<div class="mx-auto max-w-7xl">
		<ProjectWorkspaceNav {workspaceId} {projectId} {isAdmin} />
	</div>
{/if}

{@render children()}
