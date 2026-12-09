<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import EmptyState from '#lib/components/EmptyState.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { governanceExtApi, type DecisionAnalytics } from '#lib/api/governance-ext.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { toast } from '#lib/stores/toast.js';
	import { groupProjectOptionsByWorkspace } from '#lib/utils/project-options.js';

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	const projects = $derived($projectOptionsStore.items);
	const groupedProjects = $derived.by(() => groupProjectOptionsByWorkspace(projects));
	let selectedProjectId = $state('');
	let startAt = $state('');
	let endAt = $state('');
	let analytics = $state<DecisionAnalytics | null>(null);

	onMount(() => {
		void init();
	});

	async function init() {
		loading = true;
		await projectOptionsStore.ensureLoaded();
		await loadAnalytics();
		loading = false;
	}

	async function loadAnalytics() {
		loadError = null;
		const res = await governanceExtApi.getDecisionAnalytics({
			project_id: selectedProjectId || undefined,
			start_at: startAt ? new Date(startAt).toISOString() : undefined,
			end_at: endAt ? new Date(endAt).toISOString() : undefined
		});
		if (res.code !== 0 || !res.data) {
			const msg = describeResult(res, get(t)('governanceExt.analyticsLoadFailed'));
			loadError = msg;
			toast.error(msg);
			analytics = null;
			return;
		}
		analytics = res.data;
	}

	function pct(value: number): string {
		return `${(value * 100).toFixed(1)}%`;
	}

	function bar(value: number): string {
		return `width: ${Math.max(0, Math.min(100, value * 100))}%`;
	}

	function proposalTypeLabel(type?: string): string {
		if (!type) return '-';
		const key = `governance.type.${type}`;
		const translated = get(t)(key);
		return translated === key ? type : translated;
	}

	function domainLabel(domain?: string): string {
		if (!domain) return '-';
		if (domain === 'global') return get(t)('governanceUi.trust.globalDomain');
		return domain;
	}
</script>

<svelte:head>
	<title>{$t('pageTitle.decisionAnalytics')}</title>
</svelte:head>

<div class="mx-auto max-w-7xl space-y-4">
	<PageHeader
		flush
		title={$t('governanceExt.analyticsTitle')}
		description={$t('governanceExt.analyticsSubtitle')}
	/>

	<div class="grid grid-cols-1 gap-3 rounded-card border border-line bg-raised p-4 md:grid-cols-3">
		<div>
			<label for="analytics-project" class="mb-1 block text-support text-fg-muted"
				>{$t('impactReview.project')}</label
			>
			<select
				id="analytics-project"
				bind:value={selectedProjectId}
				onchange={loadAnalytics}
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
			>
				<option value="">{$t('governanceUi.trust.allProjects')}</option>
				{#each groupedProjects as group, index (index)}
					<optgroup label={group.workspaceName}>
						{#each group.items as project (project.id)}
							<option value={project.id}>{project.name}</option>
						{/each}
					</optgroup>
				{/each}
			</select>
		</div>
		<div>
			<label for="analytics-start" class="mb-1 block text-support text-fg-muted"
				>{$t('governanceAuditLogs.startAt')}</label
			>
			<input
				id="analytics-start"
				bind:value={startAt}
				onchange={loadAnalytics}
				type="datetime-local"
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
			/>
		</div>
		<div>
			<label for="analytics-end" class="mb-1 block text-support text-fg-muted"
				>{$t('governanceAuditLogs.endAt')}</label
			>
			<input
				id="analytics-end"
				bind:value={endAt}
				onchange={loadAnalytics}
				type="datetime-local"
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
			/>
		</div>
	</div>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-support text-fg-muted">
			{$t('common.loading')}
		</div>
	{:else if loadError}
		<div class="rounded-card border border-line bg-raised">
			<StateBlock
				kind="loadFailed"
				message={loadError}
				action={{ run: () => void loadAnalytics() }}
			/>
		</div>
	{:else if analytics}
		<div class="grid grid-cols-1 gap-4 md:grid-cols-4">
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governanceExt.totalDecisions')}</p>
				<p class="mt-1 text-page font-semibold text-fg">
					{analytics.overview.total_decisions}
				</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governanceExt.passRate')}</p>
				<p class="mt-1 text-page font-semibold text-success">
					{pct(analytics.overview.pass_rate)}
				</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governanceExt.avgCycleHours')}</p>
				<p class="mt-1 text-page font-semibold text-fg">
					{$t('governanceUi.analytics.hoursValue', {
						values: { value: (analytics.overview.avg_cycle_hours ?? 0).toFixed(1) }
					})}
				</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governanceExt.vetoedCount')}</p>
				<p class="mt-1 text-page font-semibold text-danger">{analytics.overview.vetoed_count}</p>
			</div>
		</div>

		<div class="rounded-card border border-line bg-raised p-5">
			<h2 class="mb-3 text-support font-semibold text-fg">
				{$t('governanceExt.approvalChart')}
			</h2>
			<div class="space-y-2 text-meta">
				<div>
					<div class="mb-1 flex items-center justify-between">
						<span>{$t('governance.status.approved')}</span>
						<span>{analytics.overview.approved_count}</span>
					</div>
					<div class="h-2 rounded bg-surface">
						<div
							class="h-2 rounded bg-chart-1"
							style={bar(
								analytics.overview.total_decisions > 0
									? analytics.overview.approved_count / analytics.overview.total_decisions
									: 0
							)}
						></div>
					</div>
				</div>
				<div>
					<div class="mb-1 flex items-center justify-between">
						<span>{$t('governance.status.rejected')}</span>
						<span>{analytics.overview.rejected_count}</span>
					</div>
					<div class="h-2 rounded bg-surface">
						<div
							class="h-2 rounded bg-chart-2"
							style={bar(
								analytics.overview.total_decisions > 0
									? analytics.overview.rejected_count / analytics.overview.total_decisions
									: 0
							)}
						></div>
					</div>
				</div>
				<div>
					<div class="mb-1 flex items-center justify-between">
						<span>{$t('governance.status.vetoed')}</span>
						<span>{analytics.overview.vetoed_count}</span>
					</div>
					<div class="h-2 rounded bg-surface">
						<div
							class="h-2 rounded bg-[var(--rf-cat-3)]"
							style={bar(
								analytics.overview.total_decisions > 0
									? analytics.overview.vetoed_count / analytics.overview.total_decisions
									: 0
							)}
						></div>
					</div>
				</div>
			</div>
		</div>

		<div class="grid grid-cols-1 gap-4 lg:grid-cols-2">
			<div class="rounded-card border border-line bg-raised p-4">
				<h2 class="mb-3 text-support font-semibold text-fg">
					{$t('governanceExt.byType')}
				</h2>
				{#if analytics.by_type.length === 0}
					<EmptyState
						icon="clipboard"
						title={$t('governanceUi.analytics.emptyByTypeTitle')}
						description={$t('governanceUi.analytics.emptyByTypeDesc')}
					/>
				{:else}
					<div class="overflow-x-auto">
						<table class="min-w-full text-left text-meta">
							<thead>
								<tr class="border-b border-line text-fg-muted">
									<th class="px-2 py-2">{$t('governance.typeLabel')}</th>
									<th class="px-2 py-2">{$t('common.total')}</th>
									<th class="px-2 py-2">{$t('governanceExt.passRate')}</th>
									<th class="px-2 py-2">{$t('governanceExt.avgCycleHours')}</th>
								</tr>
							</thead>
							<tbody>
								{#each analytics.by_type as row, index (index)}
									<tr class="border-b border-line">
										<td class="px-2 py-2">{proposalTypeLabel(row.proposal_type)}</td>
										<td class="px-2 py-2">{row.total_decisions}</td>
										<td class="px-2 py-2">{pct(row.pass_rate)}</td>
										<td class="px-2 py-2"
											>{$t('governanceUi.analytics.hoursValue', {
												values: { value: (row.avg_cycle_hours ?? 0).toFixed(1) }
											})}</td
										>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
				{/if}
			</div>

			<div class="rounded-card border border-line bg-raised p-4">
				<h2 class="mb-3 text-support font-semibold text-fg">
					{$t('governanceExt.byDomain')}
				</h2>
				{#if analytics.by_domain.length === 0}
					<EmptyState
						icon="clipboard"
						title={$t('governanceUi.analytics.emptyByDomainTitle')}
						description={$t('governanceUi.analytics.emptyByDomainDesc')}
					/>
				{:else}
					<div class="overflow-x-auto">
						<table class="min-w-full text-left text-meta">
							<thead>
								<tr class="border-b border-line text-fg-muted">
									<th class="px-2 py-2">{$t('governance.domainLabel')}</th>
									<th class="px-2 py-2">{$t('common.total')}</th>
									<th class="px-2 py-2">{$t('governanceExt.passRate')}</th>
									<th class="px-2 py-2">{$t('governanceExt.avgCycleHours')}</th>
								</tr>
							</thead>
							<tbody>
								{#each analytics.by_domain as row, index (index)}
									<tr class="border-b border-line">
										<td class="px-2 py-2">{domainLabel(row.domain)}</td>
										<td class="px-2 py-2">{row.total_decisions}</td>
										<td class="px-2 py-2">{pct(row.pass_rate)}</td>
										<td class="px-2 py-2"
											>{$t('governanceUi.analytics.hoursValue', {
												values: { value: (row.avg_cycle_hours ?? 0).toFixed(1) }
											})}</td
										>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
				{/if}
			</div>
		</div>
	{/if}
</div>
