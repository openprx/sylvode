<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import {
		proposalsApi,
		type Proposal,
		type ProposalStatus,
		type ProposalType
	} from '#lib/api/proposals.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { groupProjectOptionsByWorkspace } from '#lib/utils/project-options.js';
	import { directoryName } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';

	let loading = $state(true);
	let items = $state<Proposal[]>([]);
	let searchQuery = $state('');
	let selectedProjectId = $state('');
	let statusFilter = $state<'all' | ProposalStatus>('all');
	let typeFilter = $state<'all' | ProposalType>('all');
	let domainFilter = $state('');
	let sort = $state('created_at:desc');
	let page = $state(1);
	let perPage = $state(20);
	let totalPages = $state(1);
	let total = $state(0);
	let nowTs = $state(Date.now());
	let membersById = $state<Record<string, WorkspaceMember>>({});

	let domainTimer: number | null = null;
	let searchTimer: number | null = null;

	const projectOptions = $derived($projectOptionsStore.items);
	const groupedProjectOptions = $derived.by(() => groupProjectOptionsByWorkspace(projectOptions));
	const selectedProject = $derived(
		projectOptions.find((project) => project.id === selectedProjectId) ?? null
	);
	const meId = $derived($authStore.user?.id || '');
	const meName = $derived($authStore.user?.name || '');

	const hasActiveFilters = $derived(
		Boolean(
			searchQuery.trim() ||
			selectedProjectId ||
			statusFilter !== 'all' ||
			typeFilter !== 'all' ||
			domainFilter.trim()
		)
	);

	const visibleItems = $derived.by(() => {
		const keyword = searchQuery.trim().toLowerCase();
		const targetWorkspaceId = selectedProject?.workspace_id || '';
		return items.filter((item) => {
			if (targetWorkspaceId && item.workspace_id && item.workspace_id !== targetWorkspaceId) {
				return false;
			}
			if (keyword) {
				const author = authorName(item.author_id).toLowerCase();
				const domainsText = item.domains.join(' ').toLowerCase();
				const matches =
					item.title.toLowerCase().includes(keyword) ||
					domainsText.includes(keyword) ||
					author.includes(keyword);
				if (!matches) return false;
			}
			return true;
		});
	});

	onMount(() => {
		void init();
		const timer = window.setInterval(() => {
			nowTs = Date.now();
		}, 1000);
		return () => {
			window.clearInterval(timer);
			if (domainTimer !== null) window.clearTimeout(domainTimer);
			if (searchTimer !== null) window.clearTimeout(searchTimer);
		};
	});

	async function init() {
		const projects = await projectOptionsStore.ensureLoaded();
		void loadMembers(projects.map((project) => project.workspace_id));
		await load();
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

	function authorName(authorId: string): string {
		if (authorId && authorId === meId && meName) return meName;
		const member = authorId ? membersById[authorId] : undefined;
		if (member) return directoryName(member, get(t));
		return get(t)('governanceUi.proposals.authorFallback');
	}

	async function load() {
		loading = true;
		const effectivePerPage = selectedProjectId || searchQuery.trim() ? 100 : perPage;
		const res = await proposalsApi.list({
			status: statusFilter === 'all' ? undefined : statusFilter,
			proposal_type: typeFilter === 'all' ? undefined : typeFilter,
			domain: domainFilter.trim() || undefined,
			sort,
			page,
			per_page: effectivePerPage
		});
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('governance.loadFailed')));
			items = [];
			total = 0;
			totalPages = 1;
		} else {
			items = res.data.items;
			total = res.data.total;
			totalPages = Math.max(1, res.data.total_pages);
		}
		loading = false;
	}

	async function applyFilters() {
		page = 1;
		await load();
	}

	function onSearchInput() {
		if (searchTimer !== null) window.clearTimeout(searchTimer);
		searchTimer = window.setTimeout(() => {
			void applyFilters();
		}, 250);
	}

	function onDomainInput() {
		if (domainTimer !== null) window.clearTimeout(domainTimer);
		domainTimer = window.setTimeout(() => {
			void applyFilters();
		}, 300);
	}

	async function resetFilters() {
		searchQuery = '';
		selectedProjectId = '';
		statusFilter = 'all';
		typeFilter = 'all';
		domainFilter = '';
		page = 1;
		await load();
	}

	async function goPage(next: number) {
		page = Math.max(1, Math.min(totalPages, next));
		await load();
	}

	function statusTone(status: ProposalStatus): string {
		switch (status) {
			case 'draft':
				return 'bg-surface text-fg';
			case 'open':
				return 'bg-surface text-fg';
			case 'voting':
				return 'bg-warning-soft text-warning';
			case 'approved':
				return 'bg-surface text-fg';
			case 'rejected':
				return 'bg-danger-soft text-danger';
			case 'vetoed':
				return 'bg-danger-soft text-danger';
			case 'archived':
				return 'bg-surface text-fg';
		}
	}

	function statusLabel(status: ProposalStatus): string {
		return get(t)(`governance.status.${status}`);
	}

	function typeLabel(type: ProposalType): string {
		return get(t)(`governance.type.${type}`);
	}

	function formatCountdown(target?: string): string {
		if (!target) return '-';
		const end = new Date(target).getTime();
		if (!Number.isFinite(end)) return '-';
		const diff = end - nowTs;
		if (diff <= 0) return get(t)('governance.countdown.ended');

		const totalSeconds = Math.floor(diff / 1000);
		const days = Math.floor(totalSeconds / 86400);
		const hours = Math.floor((totalSeconds % 86400) / 3600);
		const minutes = Math.floor((totalSeconds % 3600) / 60);

		const chunks: string[] = [];
		if (days > 0) chunks.push(get(t)('governanceUi.countdown.days', { values: { value: days } }));
		if (hours > 0 || days > 0)
			chunks.push(get(t)('governanceUi.countdown.hours', { values: { value: hours } }));
		chunks.push(get(t)('governanceUi.countdown.minutes', { values: { value: minutes } }));
		return get(t)('governance.countdown.remaining', { values: { time: chunks.join(' ') } });
	}
</script>

<div class="mx-auto max-w-6xl space-y-4">
	<div class="rounded-card border border-line bg-raised p-4">
		<div class="mb-4">
			<PageHeader
				flush
				title={$t('governance.title')}
				description={$t('governance.subtitle')}
				primary={{
					id: 'create',
					label: $t('governance.createAction'),
					kind: 'primary',
					run: () => void goto(resolve('/(app)/proposals/new'))
				}}
			/>
		</div>

		<div class="mb-4 grid grid-cols-1 gap-2 md:grid-cols-6">
			<input
				type="search"
				bind:value={searchQuery}
				oninput={onSearchInput}
				placeholder={$t('governanceUi.proposals.searchPlaceholder')}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg md:col-span-2"
			/>
			<select
				bind:value={selectedProjectId}
				onchange={applyFilters}
				aria-label={$t('impactReview.project')}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="">{$t('governanceUi.proposals.allProjects')}</option>
				{#each groupedProjectOptions as group, index (index)}
					<optgroup label={group.workspaceName}>
						{#each group.items as project (project.id)}
							<option value={project.id}>{project.name}</option>
						{/each}
					</optgroup>
				{/each}
			</select>
			<select
				bind:value={statusFilter}
				onchange={applyFilters}
				aria-label={$t('common.status')}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="all">{$t('governance.status.all')}</option>
				<option value="draft">{$t('governance.status.draft')}</option>
				<option value="open">{$t('governance.status.open')}</option>
				<option value="voting">{$t('governance.status.voting')}</option>
				<option value="approved">{$t('governance.status.approved')}</option>
				<option value="rejected">{$t('governance.status.rejected')}</option>
				<option value="vetoed">{$t('governance.status.vetoed')}</option>
				<option value="archived">{$t('governance.status.archived')}</option>
			</select>
			<select
				bind:value={typeFilter}
				onchange={applyFilters}
				aria-label={$t('governance.typeLabel')}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="all">{$t('governance.type.all')}</option>
				<option value="feature">{$t('governance.type.feature')}</option>
				<option value="architecture">{$t('governance.type.architecture')}</option>
				<option value="priority">{$t('governance.type.priority')}</option>
				<option value="resource">{$t('governance.type.resource')}</option>
				<option value="governance">{$t('governance.type.governance')}</option>
				<option value="bugfix">{$t('governance.type.bugfix')}</option>
			</select>
			<select
				bind:value={sort}
				onchange={applyFilters}
				aria-label={$t('governanceUi.proposals.sortLabel')}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="created_at:desc">{$t('governance.sort.createdDesc')}</option>
				<option value="created_at:asc">{$t('governance.sort.createdAsc')}</option>
				<option value="title:asc">{$t('governance.sort.titleAsc')}</option>
				<option value="title:desc">{$t('governance.sort.titleDesc')}</option>
				<option value="status:asc">{$t('governance.sort.statusAsc')}</option>
				<option value="status:desc">{$t('governance.sort.statusDesc')}</option>
			</select>
			<input
				bind:value={domainFilter}
				oninput={onDomainInput}
				placeholder={$t('governance.domainPlaceholder')}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg md:col-span-2"
			/>
			{#if hasActiveFilters}
				<div class="flex items-center">
					<button
						type="button"
						onclick={resetFilters}
						class="rounded-control border border-line bg-surface px-3 py-2 text-meta text-fg hover:bg-raised"
					>
						{$t('governanceUi.proposals.clearFilters')}
					</button>
				</div>
			{/if}
		</div>

		{#if loading}
			<div class="py-8 text-center text-fg-muted">{$t('governance.loading')}</div>
		{:else if visibleItems.length === 0}
			<div class="py-8 text-center text-fg-muted">{$t('governance.empty')}</div>
		{:else}
			<div class="mb-4 grid grid-cols-1 gap-3 md:grid-cols-2">
				{#each visibleItems as item (item.id)}
					<a
						href={resolve('/(app)/proposals/[id]', { id: item.id })}
						class="block rounded-card border border-line bg-raised p-4 text-left hover:bg-surface motion-safe:transition"
					>
						<div class="mb-2 flex items-start justify-between gap-2">
							<h2 class="line-clamp-2 text-body font-semibold text-fg">
								{item.title}
							</h2>
							<span
								class={`shrink-0 rounded px-2 py-0.5 text-meta font-medium ${statusTone(item.status)}`}
								>{statusLabel(item.status)}</span
							>
						</div>
						<div class="space-y-1 text-meta text-fg-muted">
							<p>{$t('governance.typeLabel')}: {typeLabel(item.proposal_type)}</p>
							<p>{$t('governance.authorLabel')}: {authorName(item.author_id)}</p>
							<p>{$t('governance.domainLabel')}: {item.domains.join(', ') || '-'}</p>
							{#if item.status === 'voting'}
								<p>
									{$t('governance.votingDeadlineLabel')}: {formatCountdown(item.voting_ended_at)}
								</p>
							{/if}
							<p>{$t('governance.createdAtLabel')}: {new Date(item.created_at).toLocaleString()}</p>
						</div>
					</a>
				{/each}
			</div>
		{/if}

		<div class="flex items-center justify-between border-t border-line pt-3 text-support">
			<p class="text-fg-muted">
				{$t('governance.pagination', {
					values: {
						total: searchQuery.trim() || selectedProjectId ? visibleItems.length : total,
						page,
						pages: totalPages
					}
				})}
			</p>
			<div class="flex gap-2">
				<button
					type="button"
					onclick={() => goPage(page - 1)}
					disabled={page <= 1 || loading}
					class="rounded-control border border-fg bg-raised px-3 py-1 text-fg disabled:bg-surface disabled:text-fg-muted"
					>{$t('governance.prevPage')}</button
				>
				<button
					type="button"
					onclick={() => goPage(page + 1)}
					disabled={page >= totalPages || loading}
					class="rounded-control border border-fg bg-raised px-3 py-1 text-fg disabled:bg-surface disabled:text-fg-muted"
					>{$t('governance.nextPage')}</button
				>
			</div>
		</div>
	</div>
</div>
