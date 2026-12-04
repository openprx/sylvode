<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { trustApi, type Appeal, type UserTrustScore } from '#lib/api/trust.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { groupProjectOptionsByWorkspace } from '#lib/utils/project-options.js';
	import { directoryName } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';

	const userId = $derived(page.params.id || '');
	const projects = $derived($projectOptionsStore.items);
	const groupedProjects = $derived.by(() => groupProjectOptionsByWorkspace(projects));
	const projectNameById = $derived(
		Object.fromEntries(projects.map((project) => [project.id, project.name])) as Record<
			string,
			string
		>
	);
	const meId = $derived($authStore.user?.id || '');
	const meName = $derived($authStore.user?.name || '');

	let loading = $state(false);
	let loadingAppeals = $state(false);
	let projectId = $state('');
	let scores = $state<UserTrustScore[]>([]);
	let appeals = $state<Appeal[]>([]);
	let membersById = $state<Record<string, WorkspaceMember>>({});
	let userType = $state<'human' | 'ai'>('human');

	const profileName = $derived.by(() => {
		if (userId && userId === meId && meName) return meName;
		const member = userId ? membersById[userId] : undefined;
		if (member) return directoryName(member, get(t));
		return get(t)('governanceUi.trust.memberFallback');
	});

	const globalScore = $derived(scores.find((item) => item.domain === 'global'));
	const domainScores = $derived(
		scores.filter((item) => item.domain !== 'global').sort((a, b) => b.score - a.score)
	);

	const totalDomainScore = $derived(
		domainScores.reduce((sum, item) => sum + Math.max(item.score, 0), 0)
	);

	const timeline = $derived(
		scores
			.slice()
			.sort((a, b) => new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime())
			.slice(0, 30)
	);

	const relatedAppeals = $derived(
		appeals
			.filter((item) => item.appellant_id === userId)
			.sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime())
	);

	onMount(() => {
		void init();
	});

	async function init() {
		const loadedProjects = await projectOptionsStore.ensureLoaded();
		void loadMembers(loadedProjects.map((project) => project.workspace_id));
		await loadAll();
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

	async function loadAll() {
		await Promise.all([loadTrust(), loadAppeals()]);
	}

	async function loadTrust() {
		loading = true;
		const res = await trustApi.getUserTrust(userId, projectId.trim() || undefined);
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('trustProfile.loadFailed')));
			scores = [];
			loading = false;
			return;
		}
		scores = res.data.scores;
		userType = res.data.user_type;
		loading = false;
	}

	async function loadAppeals() {
		loadingAppeals = true;
		const res = await trustApi.listAppeals({ mine: false });
		if (res.code !== 0 || !res.data) {
			loadingAppeals = false;
			return;
		}
		appeals = res.data.items;
		loadingAppeals = false;
	}

	function levelTone(level: string): string {
		switch (level) {
			case 'vetoer':
				return 'bg-warning-soft text-warning';
			default:
				return 'bg-surface text-fg';
		}
	}

	function appealTone(status: string): string {
		switch (status) {
			case 'accepted':
				return 'bg-surface text-fg';
			case 'rejected':
				return 'bg-danger-soft text-danger';
			default:
				return 'bg-warning-soft text-warning';
		}
	}

	function barWidth(score: number): string {
		if (totalDomainScore <= 0) {
			return '0%';
		}
		const pct = Math.max(0, Math.min(100, (score / totalDomainScore) * 100));
		return `${pct.toFixed(1)}%`;
	}

	function levelLabel(level: string): string {
		return get(t)(`trustCommon.level.${level}`) || level;
	}

	function domainLabel(domain: string): string {
		if (domain === 'global') return get(t)('governanceUi.trust.globalDomain');
		return domain;
	}

	function projectName(id: string): string {
		return projectNameById[id] || get(t)('governanceUi.trust.projectFallback');
	}

	function appealStatusLabel(status: Appeal['status']): string {
		return get(t)(`appeals.status.${status}`) || status;
	}
</script>

<svelte:head>
	<title>{$t('governanceUi.trust.profileTitle', { values: { name: profileName } })}</title>
</svelte:head>

<div class="mx-auto max-w-6xl space-y-4">
	<div class="rounded-card border border-line bg-raised p-4">
		<div class="mb-3">
			<a
				href={resolve('/(app)/trust-board')}
				class="inline-flex items-center text-meta text-fg-muted hover:text-fg hover:underline"
			>
				{$t('governanceUi.trust.backToBoard')}
			</a>
		</div>
		<div class="mb-4 flex flex-wrap items-end justify-between gap-3">
			<div>
				<h1 class="text-page font-semibold text-fg">
					{$t('governanceUi.trust.profileTitle', { values: { name: profileName } })}
				</h1>
				<p class="text-support text-fg-muted">
					{$t('governanceUi.trust.profileSubtitle')}
				</p>
			</div>
			<div class="w-full max-w-xs">
				<label for="user-trust-project" class="mb-1 block text-meta text-fg-muted"
					>{$t('impactReview.project')}</label
				>
				<select
					id="user-trust-project"
					bind:value={projectId}
					onchange={loadAll}
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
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
		</div>

		{#if loading}
			<div class="py-8 text-center text-fg-muted">{$t('common.loading')}</div>
		{:else if scores.length === 0}
			<div class="py-8 text-center text-fg-muted">{$t('trustProfile.empty')}</div>
		{:else}
			<div class="grid grid-cols-1 gap-4 lg:grid-cols-3">
				<div class="rounded-card border border-line p-4 lg:col-span-1">
					<div class="text-meta text-fg-muted">
						{$t('trustProfile.globalSummary')}
					</div>
					<div class="mt-2 text-support text-fg-muted">
						{$t('trustProfile.userType')}: {userType === 'ai'
							? $t('trustBoard.typeAi')
							: $t('trustBoard.typeHuman')}
					</div>
					<div class="mt-3 text-metric font-semibold text-fg">
						{globalScore?.score ?? 0}
					</div>
					<div class="mt-1 text-support text-fg-muted">
						{$t('trustProfile.weightLabel')}: {(globalScore?.vote_weight ?? 1).toFixed(2)}x
					</div>
					<div class="mt-2">
						<span
							class={`rounded px-2 py-0.5 text-meta font-medium ${levelTone(globalScore?.level ?? 'observer')}`}
							>{levelLabel(globalScore?.level ?? 'observer')}</span
						>
					</div>
				</div>

				<div class="rounded-card border border-line p-4 lg:col-span-2">
					<div class="mb-3 text-meta text-fg-muted">
						{$t('trustProfile.domainDistribution')}
					</div>
					{#if domainScores.length === 0}
						<div class="text-support text-fg-muted">{$t('trustProfile.noDomainData')}</div>
					{:else}
						<div class="space-y-2">
							{#each domainScores as item (item.project_id + item.domain)}
								<div>
									<div class="mb-1 flex items-center justify-between text-meta text-fg-muted">
										<span>{domainLabel(item.domain)} · {projectName(item.project_id)}</span>
										<span>{item.score}</span>
									</div>
									<div class="h-2 rounded bg-surface">
										<div
											class="h-2 rounded bg-chart-1"
											style={`width:${barWidth(item.score)}`}
										></div>
									</div>
								</div>
							{/each}
						</div>
					{/if}
				</div>
			</div>

			<div class="mt-4 grid grid-cols-1 gap-4 lg:grid-cols-2">
				<div class="rounded-card border border-line p-4">
					<h2 class="text-support font-semibold text-fg">
						{$t('trustProfile.historyTitle')}
					</h2>
					<div class="mt-3 space-y-2">
						{#each timeline as item (item.project_id + item.domain + item.updated_at)}
							<div class="rounded border border-line px-3 py-2 text-support">
								<div class="flex items-center justify-between gap-2">
									<div class="font-medium text-fg">
										{domainLabel(item.domain)} · {projectName(item.project_id)}
									</div>
									<div class="text-meta text-fg-muted">
										{new Date(item.updated_at).toLocaleString()}
									</div>
								</div>
								<div class="mt-1 text-meta text-fg-muted">
									{$t('trustProfile.historyMeta', {
										values: {
											score: item.score,
											level: levelLabel(item.level),
											weight: item.vote_weight.toFixed(2)
										}
									})}
								</div>
							</div>
						{/each}
					</div>
				</div>

				<div class="rounded-card border border-line p-4">
					<h2 class="text-support font-semibold text-fg">
						{$t('governanceUi.trust.relatedAppealsTitle')}
					</h2>
					{#if loadingAppeals}
						<div class="mt-3 text-support text-fg-muted">{$t('common.loading')}</div>
					{:else if relatedAppeals.length === 0}
						<div class="mt-3 text-support text-fg-muted">{$t('trustProfile.noChangeLog')}</div>
					{:else}
						<div class="mt-3 space-y-2">
							{#each relatedAppeals as item (item.id)}
								<div class="rounded border border-line px-3 py-2 text-support">
									<div class="flex items-center justify-between gap-2">
										<div class="font-medium text-fg">
											{$t('trustProfile.appealWithLog', { values: { id: item.log_id } })}
										</div>
										<span class={`rounded px-2 py-0.5 text-meta ${appealTone(item.status)}`}
											>{appealStatusLabel(item.status)}</span
										>
									</div>
									<p class="mt-1 text-meta text-fg-muted">{item.reason}</p>
									<p class="mt-1 text-meta text-fg-muted">
										{new Date(item.created_at).toLocaleString()}
									</p>
								</div>
							{/each}
						</div>
					{/if}
				</div>
			</div>
		{/if}
	</div>
</div>
