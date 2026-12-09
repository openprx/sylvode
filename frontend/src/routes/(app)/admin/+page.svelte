<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import { goto } from '$app/navigation';
	import { authApi } from '#lib/api/auth.js';
	import { workspacesApi } from '#lib/api/workspaces.js';
	import { projectsApi } from '#lib/api/projects.js';
	import { issuesApi } from '#lib/api/issues.js';
	import { membersApi } from '#lib/api/members.js';
	import { toast } from '#lib/stores/toast.js';
	import { isAdminUser } from '#lib/utils/auth.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import Card from '#lib/components/Card.svelte';

	interface SystemStats {
		users: number;
		workspaces: number;
		projects: number;
		issues: number;
	}

	type HealthState = 'checking' | 'healthy' | 'unreachable';

	let loading = $state(true);
	let stats = $state<SystemStats>({ users: 0, workspaces: 0, projects: 0, issues: 0 });
	let healthState = $state<HealthState>('checking');
	let healthCheckedAt = $state<Date | null>(null);
	let healthHttpStatus = $state<number | null>(null);

	onMount(async () => {
		const meResponse = await authApi.me();
		if (meResponse.code !== 0 || !isAdminUser(meResponse.data?.user ?? null)) {
			toast.error(get(t)('admin.adminOnlyPage'));
			goto(resolve('/(app)/workspace'));
			return;
		}

		await Promise.all([loadStats(), probeHealth()]);
	});

	async function probeHealth() {
		healthState = 'checking';
		try {
			const response = await fetch('/health', { cache: 'no-store' });
			healthHttpStatus = response.status;
			healthState = response.ok ? 'healthy' : 'unreachable';
		} catch {
			healthHttpStatus = null;
			healthState = 'unreachable';
		}
		healthCheckedAt = new Date();
	}

	function formatCheckedAt(date: Date | null): string {
		if (!date) return '-';
		return date.toLocaleString(get(locale) === 'en' ? 'en-US' : 'zh-CN', {
			year: 'numeric',
			month: '2-digit',
			day: '2-digit',
			hour: '2-digit',
			minute: '2-digit',
			second: '2-digit'
		});
	}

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
			id: 'manage-users',
			label: $t('uxGuardrails.admin.manageUsers'),
			kind: 'primary',
			run: () => void goto(resolve('/(app)/admin/users'))
		}}
		secondary={[
			{
				id: 'create-user',
				label: $t('admin.createUser'),
				kind: 'secondary',
				run: () => {
					const href = `${resolve('/(app)/admin/users')}?create=1`;
					// eslint-disable-next-line svelte/no-navigation-without-resolve -- resolved route with query string
					void goto(href);
				}
			},
			{
				id: 'system-settings',
				label: $t('admin.systemSettings'),
				kind: 'secondary',
				run: () => void goto(resolve('/(app)/admin/settings'))
			}
		]}
	/>

	{#if loading}
		<div class="space-y-4" role="status" aria-label={$t('common.loading')}>
			<div class="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
				{#each Array(4)}
					<div class="space-y-2 rounded-card border border-line bg-raised p-5">
						<Skeleton width="45%" height="14px" />
						<Skeleton width="35%" height="32px" />
					</div>
				{/each}
			</div>
			<div class="space-y-2 rounded-card border border-line bg-raised p-5">
				<Skeleton width="25%" height="20px" />
				<Skeleton width="40%" height="24px" />
			</div>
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
			<div class="flex flex-wrap items-center justify-between gap-3">
				<div>
					<h2 class="text-subhead font-semibold text-fg">
						{$t('uxGuardrails.admin.healthTitle')}
					</h2>
					<div class="mt-2 flex flex-wrap items-center gap-3">
						<span
							class="inline-flex rounded-full px-2.5 py-1 text-meta font-medium {healthState ===
							'healthy'
								? 'bg-success-soft text-success'
								: healthState === 'unreachable'
									? 'bg-danger-soft text-danger'
									: 'bg-surface text-fg-muted'}"
							title={healthHttpStatus ? `HTTP ${healthHttpStatus}` : undefined}
							data-testid="admin-api-health-status"
						>
							{#if healthState === 'healthy'}
								{$t('uxGuardrails.admin.healthHealthy')}
							{:else if healthState === 'unreachable'}
								{$t('uxGuardrails.admin.healthUnreachable')}
							{:else}
								{$t('uxGuardrails.admin.healthChecking')}
							{/if}
						</span>
						{#if healthCheckedAt}
							<span class="text-meta text-fg-muted">
								{$t('uxGuardrails.admin.healthCheckedAt', {
									values: { time: formatCheckedAt(healthCheckedAt) }
								})}
							</span>
						{/if}
					</div>
				</div>
				<Button
					variant="secondary"
					size="sm"
					loading={healthState === 'checking'}
					onclick={probeHealth}
				>
					{$t('uxGuardrails.admin.healthRecheck')}
				</Button>
			</div>
		</Card>
	{/if}
</div>
