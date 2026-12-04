<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { myApi, type MyIssue } from '#lib/api/my.js';
	import { toast } from '#lib/stores/toast.js';
	import { goto } from '$app/navigation';
	import Card from '#lib/components/Card.svelte';
	import EmptyState from '#lib/components/EmptyState.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import { timeAgo } from '#lib/utils/timeago.js';

	const CORE_STATUSES = ['backlog', 'todo', 'in_progress', 'done'] as const;

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let myIssues = $state<MyIssue[]>([]);

	const groupedIssues = $derived.by(() => {
		const groups: Record<string, MyIssue[]> = {
			backlog: [],
			todo: [],
			in_progress: [],
			done: [],
			other: []
		};
		myIssues.forEach((issue) => {
			if (
				issue.status === 'backlog' ||
				issue.status === 'todo' ||
				issue.status === 'in_progress' ||
				issue.status === 'done'
			) {
				groups[issue.status].push(issue);
			} else {
				groups.other.push(issue);
			}
		});
		return groups;
	});

	const visibleStatuses = $derived<string[]>(
		groupedIssues.other.length > 0 ? [...CORE_STATUSES, 'other'] : [...CORE_STATUSES]
	);

	onMount(async () => {
		await loadMyIssues();
	});

	async function loadMyIssues() {
		loading = true;
		loadError = null;
		const response = await myApi.getMyIssues({ page: 1, per_page: 100 });

		if (response.code !== 0) {
			const msg = describeResult(response);
			loadError = msg;
			toast.error(msg);
		} else if (response.data) {
			myIssues = response.data.items ?? [];
		}

		loading = false;
	}

	function goToIssue(workspaceId: string, projectId: string, issueId: string) {
		goto(
			resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
				workspaceId,
				projectId,
				issueId
			})
		);
	}

	function formatRelativeTime(dateText: string): string {
		return timeAgo(dateText);
	}

	function formatStatus(status: string): string {
		const map: Record<string, string> = {
			backlog: get(t)('issue.backlog'),
			todo: get(t)('issue.todo'),
			in_progress: get(t)('issue.inProgress'),
			done: get(t)('issue.done'),
			cancelled: get(t)('uxGuardrails.myWork.cancelled'),
			other: get(t)('uxGuardrails.myWork.otherClosed')
		};
		return map[status] || status;
	}

	function formatPriority(priority: string): string {
		const map: Record<string, string> = {
			low: get(t)('issue.low'),
			medium: get(t)('issue.medium'),
			high: get(t)('issue.high'),
			urgent: get(t)('issue.urgent')
		};
		return map[priority] || priority;
	}

	function getPriorityClass(priority: string): string {
		const map: Record<string, string> = {
			low: 'bg-surface text-fg',
			medium: 'bg-surface text-fg',
			high: 'bg-warning-soft text-warning',
			urgent: 'bg-danger-soft text-danger'
		};
		return map[priority] || 'bg-surface text-fg';
	}

	function getStatusIcon(status: string): string {
		const map: Record<string, string> = {
			backlog:
				'M9 12h6m-6 4h6m2 5H7a2 2 0 01-2-2V5a2 2 0 012-2h5.586a1 1 0 01.707.293l5.414 5.414a1 1 0 01.293.707V19a2 2 0 01-2 2z',
			todo: 'M9 5H7a2 2 0 00-2 2v12a2 2 0 002 2h10a2 2 0 002-2V7a2 2 0 00-2-2h-2M9 5a2 2 0 002 2h2a2 2 0 002-2M9 5a2 2 0 012-2h2a2 2 0 012 2',
			in_progress: 'M13 10V3L4 14h7v7l9-11h-7z',
			done: 'M9 12l2 2 4-4m6 2a9 9 0 11-18 0 9 9 0 0118 0z',
			other: 'M5 8h14M5 8a2 2 0 110-4h14a2 2 0 110 4M5 8v10a2 2 0 002 2h10a2 2 0 002-2V8m-9 4h4'
		};
		return (
			map[status] ||
			'M9 12h6m-6 4h6m2 5H7a2 2 0 01-2-2V5a2 2 0 012-2h5.586a1 1 0 01.707.293l5.414 5.414a1 1 0 01.293.707V19a2 2 0 01-2 2z'
		);
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<!-- Header -->
	<PageHeader flush title={$t('workspace.myWork')} description={$t('workspace.myWorkDesc')} />

	<!-- Loading State -->
	{#if loading}
		<div
			class="grid grid-cols-1 gap-6 lg:grid-cols-2 xl:grid-cols-4"
			role="status"
			aria-label={$t('common.loading')}
		>
			{#each CORE_STATUSES as status (status)}
				<Card>
					<div class="space-y-3">
						<Skeleton height="20px" width="55%" />
						<Skeleton height="72px" />
						<Skeleton height="72px" />
					</div>
				</Card>
			{/each}
		</div>

		<!-- Error State -->
	{:else if loadError}
		<div class="rounded-card border border-line bg-raised">
			<StateBlock
				kind="loadFailed"
				thing={$t('uxGuardrails.myWork.things')}
				message={loadError}
				action={{ run: () => void loadMyIssues() }}
				data-testid="my-work-load-failed"
			/>
		</div>

		<!-- Empty State -->
	{:else if myIssues.length === 0}
		<EmptyState
			icon="clipboard"
			title={$t('workspace.noWork')}
			description={$t('workspace.noWorkDesc')}
		></EmptyState>

		<!-- Issues by Status -->
	{:else}
		<div class="grid grid-cols-1 gap-6 lg:grid-cols-2 xl:grid-cols-4">
			{#each visibleStatuses as status (status)}
				{@const issues = groupedIssues[status]}
				{@const fullWidth = status === 'other'}
				<div class={fullWidth ? 'lg:col-span-2 xl:col-span-4' : ''}>
					<Card>
						<div class="mb-4 flex items-center justify-between">
							<h3 class="flex items-center gap-2 text-subhead font-semibold text-fg">
								<svg
									class="h-5 w-5 text-fg-muted"
									fill="none"
									stroke="currentColor"
									viewBox="0 0 24 24"
								>
									<path
										stroke-linecap="round"
										stroke-linejoin="round"
										stroke-width="2"
										d={getStatusIcon(status)}
									></path>
								</svg>
								{formatStatus(status)}
							</h3>
							<span class="rounded-full bg-surface px-2 py-1 text-meta font-medium text-fg-muted">
								{issues.length}
							</span>
						</div>

						{#if issues.length === 0}
							<div class="py-8 text-center text-support text-fg-muted">
								{$t('common.noItems')}
							</div>
						{:else}
							<div
								class={fullWidth
									? 'grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-4'
									: 'space-y-3'}
							>
								{#each issues as issue (issue.id)}
									<button
										class="w-full rounded-card border border-line bg-raised p-3 text-left motion-safe:transition-all hover:border-line-strong"
										onclick={() => goToIssue(issue.workspace_id, issue.project_id, issue.id)}
									>
										<div class="mb-2 flex items-start justify-between gap-2">
											<p class="line-clamp-2 text-support font-medium text-fg">
												{issue.title}
											</p>
										</div>
										<div class="mb-2 text-meta text-fg-muted">
											{issue.project_name}
										</div>
										<div class="flex flex-wrap items-center gap-2">
											{#if status === 'other'}
												<span class="rounded-full bg-surface px-2 py-1 text-meta text-fg-muted">
													{formatStatus(issue.status)}
												</span>
											{/if}
											<span
												class={`rounded-full px-2 py-1 text-meta ${getPriorityClass(issue.priority)}`}
											>
												{formatPriority(issue.priority)}
											</span>
											<span class="text-meta text-fg-muted">
												{formatRelativeTime(issue.updated_at)}
											</span>
										</div>
									</button>
								{/each}
							</div>
						{/if}
					</Card>
				</div>
			{/each}
		</div>
	{/if}
</div>
