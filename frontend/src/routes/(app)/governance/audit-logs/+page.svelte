<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { governanceApi, type GovernanceAuditLog } from '#lib/api/governance.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { directoryName } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { groupProjectOptionsByWorkspace } from '#lib/utils/project-options.js';

	const KNOWN_ACTIONS = [
		'proposal.created',
		'proposal.updated',
		'proposal.deleted',
		'proposal.submitted',
		'proposal.voting_started',
		'proposal.archived',
		'proposal.voted',
		'proposal.vote_withdrawn',
		'proposal.issue_linked',
		'proposal.issue_unlinked',
		'proposal.created_from_check_result',
		'proposal_template.created',
		'proposal_template.updated',
		'proposal_template.deleted',
		'governance.config.initialized',
		'governance.config.updated',
		'veto.exercised',
		'veto.withdrawn',
		'veto.escalated',
		'veto.overturned',
		'trust_score.updated',
		'check_result.created'
	] as const;

	const KNOWN_RESOURCE_TYPES = [
		'proposal',
		'proposal_template',
		'governance_config',
		'veto_event',
		'trust_score',
		'impact_review',
		'check_result',
		'appeal'
	] as const;

	let loading = $state(true);
	const projects = $derived($projectOptionsStore.items);
	const groupedProjects = $derived.by(() => groupProjectOptionsByWorkspace(projects));
	const meId = $derived($authStore.user?.id || '');
	const meName = $derived($authStore.user?.name || '');

	let logs = $state<GovernanceAuditLog[]>([]);
	let membersById = $state<Record<string, WorkspaceMember>>({});
	let selectedProjectId = $state('');
	let action = $state('');
	let resourceType = $state('');
	let startAt = $state('');
	let endAt = $state('');
	let page = $state(1);
	let perPage = $state(20);
	let total = $state(0);
	let totalPages = $state(0);

	onMount(() => {
		void init();
	});

	async function init() {
		loading = true;
		const loadedProjects = await projectOptionsStore.ensureLoaded();
		if (loadedProjects.length > 0) {
			selectedProjectId = loadedProjects[0].id;
		}
		void loadMembers(loadedProjects.map((project) => project.workspace_id));
		await loadLogs();
		loading = false;
	}

	async function loadMembers(workspaceIds: string[]) {
		const uniqueIds = Array.from(new Set(workspaceIds.filter(Boolean)));
		if (uniqueIds.length === 0) return;
		const results = await Promise.all(uniqueIds.map((wsId) => membersApi.list(wsId)));
		const next: Record<string, WorkspaceMember> = {};
		for (const res of results) {
			if (res.code !== 0 || !res.data) continue;
			for (const member of res.data.items ?? []) {
				if (member.user_id) next[member.user_id] = member;
			}
		}
		membersById = next;
	}

	async function loadLogs() {
		const res = await governanceApi.listAuditLogs({
			project_id: selectedProjectId || undefined,
			action: action.trim() || undefined,
			resource_type: resourceType.trim() || undefined,
			start_at: startAt ? new Date(startAt).toISOString() : undefined,
			end_at: endAt ? new Date(endAt).toISOString() : undefined,
			page,
			per_page: perPage
		});
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('governanceAuditLogs.loadFailed')));
			logs = [];
			total = 0;
			totalPages = 0;
			return;
		}
		logs = res.data.items ?? [];
		total = res.data.total;
		totalPages = res.data.total_pages;
	}

	const hasActiveFilters = $derived(
		Boolean(selectedProjectId || action || resourceType || startAt || endAt)
	);

	async function resetFilters() {
		selectedProjectId = '';
		action = '';
		resourceType = '';
		startAt = '';
		endAt = '';
		page = 1;
		await loadLogs();
	}

	async function onFilterChange() {
		page = 1;
		await loadLogs();
	}

	async function prevPage() {
		if (page <= 1) return;
		page -= 1;
		await loadLogs();
	}

	async function nextPage() {
		if (totalPages === 0 || page >= totalPages) return;
		page += 1;
		await loadLogs();
	}

	function actionLabel(value: string): string {
		const key = `governanceUi.audit.actions.${value}`;
		const translated = get(t)(key);
		return translated === key ? value : translated;
	}

	function resourceTypeLabel(value: string): string {
		const key = `governanceUi.audit.resourceTypes.${value}`;
		const translated = get(t)(key);
		return translated === key ? value : translated;
	}

	function actorLabel(actorId?: string): string {
		if (!actorId) return get(t)('governanceUi.audit.actorSystem');
		if (actorId === meId && meName) return meName;
		const member = membersById[actorId];
		if (member) return directoryName(member, get(t));
		return get(t)('governanceUi.trust.memberFallback');
	}

	function hasDiff(item: GovernanceAuditLog): boolean {
		return item.old_value != null || item.new_value != null;
	}

	function formatJson(value: unknown): string {
		if (value === null || value === undefined) return '-';
		try {
			return JSON.stringify(value, null, 2);
		} catch {
			return '-';
		}
	}
</script>

<svelte:head>
	<title>{$t('pageTitle.governanceAuditLogs')}</title>
</svelte:head>

<div class="mx-auto max-w-7xl space-y-4">
	<PageHeader
		flush
		title={$t('governanceAuditLogs.title')}
		description={$t('governanceAuditLogs.subtitle')}
	/>

	<div class="grid grid-cols-1 gap-3 rounded-card border border-line bg-raised p-4 md:grid-cols-6">
		<div class="md:col-span-2">
			<label for="audit-log-project" class="mb-1 block text-support text-fg-muted"
				>{$t('impactReview.project')}</label
			>
			<select
				id="audit-log-project"
				bind:value={selectedProjectId}
				onchange={onFilterChange}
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
			<label for="audit-log-action" class="mb-1 block text-support text-fg-muted"
				>{$t('governanceAuditLogs.action')}</label
			>
			<select
				id="audit-log-action"
				bind:value={action}
				onchange={onFilterChange}
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
			>
				<option value="">{$t('governanceUi.audit.allActions')}</option>
				{#each KNOWN_ACTIONS as act (act)}
					<option value={act}>{actionLabel(act)}</option>
				{/each}
			</select>
		</div>
		<div>
			<label for="audit-log-resource-type" class="mb-1 block text-support text-fg-muted"
				>{$t('governanceAuditLogs.resourceType')}</label
			>
			<select
				id="audit-log-resource-type"
				bind:value={resourceType}
				onchange={onFilterChange}
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
			>
				<option value="">{$t('governanceUi.audit.allResourceTypes')}</option>
				{#each KNOWN_RESOURCE_TYPES as resType (resType)}
					<option value={resType}>{resourceTypeLabel(resType)}</option>
				{/each}
			</select>
		</div>
		<div>
			<label for="audit-log-start-at" class="mb-1 block text-support text-fg-muted"
				>{$t('governanceAuditLogs.startAt')}</label
			>
			<input
				id="audit-log-start-at"
				bind:value={startAt}
				onchange={onFilterChange}
				type="datetime-local"
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
			/>
		</div>
		<div>
			<label for="audit-log-end-at" class="mb-1 block text-support text-fg-muted"
				>{$t('governanceAuditLogs.endAt')}</label
			>
			<input
				id="audit-log-end-at"
				bind:value={endAt}
				onchange={onFilterChange}
				type="datetime-local"
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
			/>
		</div>
		{#if hasActiveFilters}
			<div class="flex items-end md:col-span-6">
				<button
					type="button"
					onclick={resetFilters}
					class="rounded-control border border-line bg-surface px-3 py-1.5 text-meta text-fg hover:bg-raised"
				>
					{$t('governanceUi.proposals.clearFilters')}
				</button>
			</div>
		{/if}
	</div>

	<div class="rounded-card border border-line bg-raised p-4">
		{#if loading}
			<p class="text-support text-fg-muted">{$t('common.loading')}</p>
		{:else if logs.length === 0}
			<p class="text-support text-fg-muted">{$t('governanceAuditLogs.empty')}</p>
		{:else}
			<div class="overflow-x-auto">
				<table class="min-w-full text-left text-support">
					<thead>
						<tr class="border-b border-line text-meta text-fg-muted">
							<th class="px-2 py-2">{$t('common.createdAt')}</th>
							<th class="px-2 py-2">{$t('governanceAuditLogs.action')}</th>
							<th class="px-2 py-2">{$t('governanceAuditLogs.resourceType')}</th>
							<th class="px-2 py-2">{$t('governanceAuditLogs.actor')}</th>
							<th class="px-2 py-2">{$t('governanceAuditLogs.changes')}</th>
						</tr>
					</thead>
					<tbody>
						{#each logs as item (item.id)}
							<tr class="border-b border-line align-top">
								<td class="whitespace-nowrap px-2 py-2 text-meta text-fg-muted"
									>{new Date(item.created_at).toLocaleString()}</td
								>
								<td class="px-2 py-2 text-meta">
									<span class="rounded bg-surface px-2 py-0.5 font-medium text-fg">
										{actionLabel(item.action)}
									</span>
								</td>
								<td class="px-2 py-2 text-meta">
									<span class="rounded border border-line bg-surface px-2 py-0.5 text-fg-muted">
										{resourceTypeLabel(item.resource_type)}
									</span>
								</td>
								<td class="px-2 py-2 text-meta text-fg">{actorLabel(item.actor_id)}</td>
								<td class="max-w-xl px-2 py-2 text-meta text-fg-muted">
									{#if hasDiff(item)}
										<details class="rounded-control border border-line bg-surface p-2">
											<summary class="cursor-pointer text-meta font-medium text-fg">
												{$t('governanceUi.audit.viewDiff')}
											</summary>
											<div class="mt-2 space-y-2">
												{#if item.old_value != null}
													<div>
														<p class="font-medium text-fg-muted">{$t('governanceAuditLogs.old')}</p>
														<pre
															class="mt-1 max-h-48 overflow-auto rounded bg-raised p-2 font-mono text-meta text-fg">{formatJson(
																item.old_value
															)}</pre>
													</div>
												{/if}
												{#if item.new_value != null}
													<div>
														<p class="font-medium text-fg-muted">{$t('governanceAuditLogs.new')}</p>
														<pre
															class="mt-1 max-h-48 overflow-auto rounded bg-raised p-2 font-mono text-meta text-fg">{formatJson(
																item.new_value
															)}</pre>
													</div>
												{/if}
											</div>
										</details>
									{:else}
										<span>{$t('governanceUi.audit.noChanges')}</span>
									{/if}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}

		<div class="mt-4 flex items-center justify-between border-t border-line pt-3 text-support">
			<p class="text-fg-muted">
				{$t('governance.pagination', { values: { total, page, pages: totalPages || 1 } })}
			</p>
			<div class="flex gap-2">
				<button
					type="button"
					onclick={prevPage}
					class="rounded border border-fg bg-raised px-3 py-1.5 text-meta hover:bg-surface disabled:cursor-not-allowed disabled:bg-surface disabled:text-fg-muted"
					disabled={page <= 1}
				>
					{$t('governance.prevPage')}
				</button>
				<button
					type="button"
					onclick={nextPage}
					class="rounded border border-fg bg-raised px-3 py-1.5 text-meta hover:bg-surface disabled:bg-surface disabled:text-fg-muted disabled:cursor-not-allowed"
					disabled={totalPages === 0 || page >= totalPages}
				>
					{$t('governance.nextPage')}
				</button>
			</div>
		</div>
	</div>
</div>
