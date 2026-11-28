<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { goto } from '$app/navigation';
	import { authApi } from '#lib/api/auth.js';
	import { workspacesApi } from '#lib/api/workspaces.js';
	import { projectsApi } from '#lib/api/projects.js';
	import { issuesApi } from '#lib/api/issues.js';
	import { membersApi } from '#lib/api/members.js';
	import { toast } from '#lib/stores/toast.js';
	import { isAdminUser } from '#lib/utils/auth.js';
	import Card from '#lib/components/Card.svelte';

	interface SystemStats {
		users: number;
		workspaces: number;
		projects: number;
		issues: number;
	}

	let loading = $state(true);
	let stats = $state<SystemStats>({ users: 0, workspaces: 0, projects: 0, issues: 0 });
	const statusItems = $derived([
		{
			label: $t('admin.apiService'),
			value: $t('admin.statusOk'),
			color: 'text-fg bg-surface'
		},
		{
			label: $t('admin.databaseConnection'),
			value: $t('admin.statusOk'),
			color: 'text-fg bg-surface'
		},
		{
			label: $t('admin.webhookJobs'),
			value: $t('admin.statusMonitoring'),
			color: 'text-fg bg-surface'
		}
	]);

	onMount(async () => {
		const meResponse = await authApi.me();
		if (meResponse.code !== 0 || !isAdminUser(meResponse.data?.user ?? null)) {
			toast.error(get(t)('admin.adminOnlyPage'));
			goto(resolve('/(app)/workspace'));
			return;
		}

		await loadStats();
	});

	async function loadStats() {
		loading = true;

		const workspaceResponse = await workspacesApi.list();
		if (workspaceResponse.code !== 0 || !workspaceResponse.data) {
			toast.error(describeResult(workspaceResponse, get(t)('admin.loadOverviewFailed')));
			loading = false;
			return;
		}

		const workspaces = workspaceResponse.data.items ?? [];
		let projectCount = 0;
		let issueCount = 0;
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection, not reactive state
		const userIdSet = new Set<string>();

		for (const workspace of workspaces) {
			const [memberResponse, projectResponse] = await Promise.all([
				membersApi.list(workspace.id),
				projectsApi.list(workspace.id, { page: 1, per_page: 100 })
			]);

			if (memberResponse.data) {
				for (const member of memberResponse.data.items ?? []) {
					userIdSet.add(member.user_id);
				}
			}

			if (projectResponse.data) {
				projectCount += projectResponse.data.total;
				for (const project of projectResponse.data.items ?? []) {
					const issueResponse = await issuesApi.list(project.id, { page: 1, per_page: 1 });
					if (issueResponse.data) {
						issueCount += issueResponse.data.total;
					}
				}
			}
		}

		stats = {
			users: userIdSet.size,
			workspaces: workspaces.length,
			projects: projectCount,
			issues: issueCount
		};

		loading = false;
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<PageHeader
		flush
		title={$t('admin.dashboard')}
		description={$t('admin.overview')}
		primary={{
			id: 'recent-activity',
			label: $t('admin.viewRecentActivity'),
			kind: 'primary',
			run: () => void goto(resolve('/(app)/inbox'))
		}}
		secondary={[
			{
				id: 'create-user',
				label: $t('admin.createUser'),
				kind: 'secondary',
				run: () => void goto(resolve('/(app)/admin/users'))
			}
		]}
	/>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
			{$t('common.loading')}
		</div>
	{:else}
		<div class="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
			<Card>
				<p class="text-support text-fg-muted">{$t('admin.totalUsers')}</p>
				<p class="mt-2 text-metric font-semibold text-fg">{stats.users}</p>
			</Card>
			<Card>
				<p class="text-support text-fg-muted">{$t('admin.totalWorkspaces')}</p>
				<p class="mt-2 text-metric font-semibold text-fg">{stats.workspaces}</p>
			</Card>
			<Card>
				<p class="text-support text-fg-muted">{$t('admin.totalProjects')}</p>
				<p class="mt-2 text-metric font-semibold text-fg">{stats.projects}</p>
			</Card>
			<Card>
				<p class="text-support text-fg-muted">{$t('admin.totalIssues')}</p>
				<p class="mt-2 text-metric font-semibold text-fg">{stats.issues}</p>
			</Card>
		</div>

		<Card>
			<h2 class="text-subhead font-semibold text-fg">
				{$t('admin.systemStatus')}
			</h2>
			<div class="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-3">
				{#each statusItems as item, index (index)}
					<div class="rounded-control border border-line p-3">
						<p class="text-support text-fg-muted">{item.label}</p>
						<span
							class="mt-2 inline-flex rounded-full px-2.5 py-1 text-meta font-medium {item.color}"
						>
							{item.value}
						</span>
					</div>
				{/each}
			</div>
		</Card>
	{/if}
</div>
