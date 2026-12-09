<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { trustApi, type TrustScoreRank } from '#lib/api/trust.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { groupProjectOptionsByWorkspace } from '#lib/utils/project-options.js';
	import { directoryName } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';

	let loading = $state(false);
	let items = $state<TrustScoreRank[]>([]);
	let membersById = $state<Record<string, WorkspaceMember>>({});
	let selectedDomain = $state('global');
	let projectId = $state('');
	let page = $state(1);
	let totalPages = $state(1);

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

	const domains = $derived.by(() => {
		const set = new Set(items.map((item) => item.domain));
		const ordered = Array.from(set).sort((a, b) => a.localeCompare(b));
		if (!ordered.includes('global')) {
			ordered.unshift('global');
		}
		return ordered;
	});

	const filteredItems = $derived.by(() => {
		return items
			.filter((item) => item.domain === selectedDomain)
			.sort((a, b) => b.score - a.score || b.vote_weight - a.vote_weight);
	});

	onMount(() => {
		void init();
	});

	async function init() {
		const loadedProjects = await projectOptionsStore.ensureLoaded();
		void loadMembers(loadedProjects.map((project) => project.workspace_id));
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

	async function load() {
		loading = true;
		const res = await trustApi.listTrustScores({
			project_id: projectId.trim() || undefined,
			domain: 'all',
			page,
			per_page: 100
		});
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('trustBoard.loadFailed')));
			items = [];
			totalPages = 1;
			loading = false;
			return;
		}
		items = res.data.items;
		totalPages = Math.max(1, res.data.total_pages || 1);
		if (domains.length > 0 && !domains.includes(selectedDomain)) {
			selectedDomain = domains[0];
		}
		loading = false;
	}

	async function search() {
		page = 1;
		await load();
	}

	async function prevPage() {
		if (page <= 1 || loading) return;
		page -= 1;
		await load();
	}

	async function nextPage() {
		if (page >= totalPages || loading) return;
		page += 1;
		await load();
	}

	function scoreTone(rank: number): string {
		if (rank <= 3) return 'bg-surface border-line';
		return 'bg-raised border-line';
	}

	function levelTone(level: string): string {
		switch (level) {
			case 'vetoer':
				return 'bg-warning-soft text-warning';
			default:
				return 'bg-surface text-fg';
		}
	}

	function trendMeta(item: TrustScoreRank): { label: string; className: string } {
		if (item.consecutive_rejections >= 2) {
			return {
				label: get(t)('trustBoard.trend.down'),
				className: 'text-danger'
			};
		}
		const updated = new Date(item.updated_at).getTime();
		if (Number.isFinite(updated) && Date.now() - updated <= 7 * 24 * 3600 * 1000) {
			return {
				label: get(t)('trustBoard.trend.up'),
				className: 'text-success'
			};
		}
		return {
			label: get(t)('trustBoard.trend.stable'),
			className: 'text-fg-muted'
		};
	}

	function levelLabel(level: string): string {
		return get(t)(`trustCommon.level.${level}`) || level;
	}

	function domainLabel(domain: string): string {
		if (domain === 'global') return get(t)('governanceUi.trust.globalDomain');
		return domain;
	}

	function memberName(userId: string): string {
		if (userId && userId === meId && meName) return meName;
		const member = userId ? membersById[userId] : undefined;
		if (member) return directoryName(member, get(t));
		return get(t)('governanceUi.trust.memberFallback');
	}

	function projectName(id: string): string {
		return projectNameById[id] || get(t)('governanceUi.trust.projectFallback');
	}
</script>

<svelte:head>
	<title>{$t('pageTitle.trustBoard')}</title>
</svelte:head>

<div class="mx-auto max-w-6xl space-y-4">
	<div class="rounded-card border border-line bg-raised p-4">
		<div class="mb-4 flex flex-wrap items-end justify-between gap-3">
			<div>
				<h1 class="text-page font-semibold text-fg">
					{$t('trustBoard.title')}
				</h1>
				<p class="text-support text-fg-muted">{$t('trustBoard.subtitle')}</p>
			</div>
			<div class="w-full max-w-xs">
				<label for="trust-board-project" class="mb-1 block text-meta text-fg-muted"
					>{$t('impactReview.project')}</label
				>
				<select
					id="trust-board-project"
					bind:value={projectId}
					onchange={search}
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

		<div class="mb-4 flex flex-wrap gap-2">
			{#each domains as domain, index (index)}
				<button
					type="button"
					aria-pressed={selectedDomain === domain}
					onclick={() => (selectedDomain = domain)}
					class={`rounded-control border px-3 py-1.5 text-label ${
						selectedDomain === domain
							? 'border-fg bg-selected font-medium text-fg'
							: 'border-transparent bg-surface text-fg-muted hover:text-fg'
					}`}
				>
					{domainLabel(domain)}
				</button>
			{/each}
		</div>

		{#if loading}
			<div class="py-8 text-center text-fg-muted">{$t('common.loading')}</div>
		{:else if filteredItems.length === 0}
			<div class="py-8 text-center text-fg-muted">{$t('trustBoard.empty')}</div>
		{:else}
			<div class="space-y-2">
				{#each filteredItems as item, index (item.user_id + item.project_id + item.domain)}
					<div class={`rounded-card border p-3 ${scoreTone(index + 1)}`}>
						<div class="flex flex-wrap items-center justify-between gap-3">
							<div class="min-w-0 flex-1">
								<div class="flex items-center gap-2">
									<span
										class={`inline-flex h-6 min-w-6 items-center justify-center rounded-full px-1.5 text-meta font-semibold ${
											index < 3
												? 'bg-primary text-on-primary'
												: 'border border-line bg-surface text-fg-muted'
										}`}
									>
										#{index + 1}
									</span>
									<a
										href={resolve('/(app)/users/[id]/trust', { id: item.user_id })}
										class="truncate font-medium text-fg underline"
									>
										{memberName(item.user_id)}
									</a>
									<span class="rounded bg-surface px-2 py-0.5 text-meta text-fg-muted"
										>{item.user_type === 'ai'
											? $t('trustBoard.typeAi')
											: $t('trustBoard.typeHuman')}</span
									>
									{#if item.level === 'vetoer' || item.level === 'autonomous'}
										<span
											class="rounded bg-warning-soft px-1.5 py-0.5 text-caption font-medium text-warning"
											>{$t('trustBoard.hasVeto')}</span
										>
									{/if}
								</div>
								<div class="mt-1 text-meta text-fg-muted">
									{$t('trustBoard.projectLabel')}: {projectName(item.project_id)}
								</div>
							</div>

							<div class="flex items-center gap-4 text-support">
								<div class="text-right">
									<div class="text-meta text-fg-muted">{$t('trustBoard.score')}</div>
									<div class="font-semibold text-fg">{item.score}</div>
								</div>
								<div class="text-right">
									<div class="text-meta text-fg-muted">{$t('trustBoard.weight')}</div>
									<div class="font-semibold text-fg">
										{item.vote_weight.toFixed(2)}x
									</div>
								</div>
								<div class="text-right">
									<div class="text-meta text-fg-muted">{$t('trustBoard.level')}</div>
									<span class={`rounded px-2 py-0.5 text-meta font-medium ${levelTone(item.level)}`}
										>{levelLabel(item.level)}</span
									>
								</div>
								<div class="text-right">
									<div class="text-meta text-fg-muted">{$t('trustBoard.trendLabel')}</div>
									{#key item.updated_at + item.consecutive_rejections}
										{@const trend = trendMeta(item)}
										<div class={`font-medium ${trend.className}`}>{trend.label}</div>
									{/key}
								</div>
							</div>
						</div>
					</div>
				{/each}
			</div>
		{/if}

		<div class="mt-4 flex items-center justify-end gap-2 text-support text-fg-muted">
			<span
				>{$t('trustBoard.pagination', {
					values: { total: filteredItems.length, page, pages: totalPages }
				})}</span
			>
			<Button size="sm" variant="secondary" onclick={prevPage} disabled={loading || page <= 1}
				>{$t('trustBoard.prevPage')}</Button
			>
			<Button
				size="sm"
				variant="secondary"
				onclick={nextPage}
				disabled={loading || page >= totalPages}>{$t('trustBoard.nextPage')}</Button
			>
		</div>
	</div>
</div>
