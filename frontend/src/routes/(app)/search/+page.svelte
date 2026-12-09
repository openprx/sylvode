<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import {
		searchApi,
		type CommentSearchResult,
		type IssueSearchResult,
		type ProjectSearchResult,
		type SearchResult
	} from '#lib/api/search.js';
	import { toast } from '#lib/stores/toast.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import { previewText } from '#lib/utils/search.js';

	let query = $state('');
	let submittedQuery = $state('');
	let searching = $state(false);
	let results = $state<SearchResult[]>([]);

	onMount(async () => {
		const initialQuery = page.url.searchParams.get('q');
		if (initialQuery) {
			query = initialQuery;
			await runSearch();
		}
	});

	const issues = $derived(
		results.filter((result): result is IssueSearchResult => result.type === 'issue')
	);
	const projects = $derived(
		results.filter((result): result is ProjectSearchResult => result.type === 'project')
	);
	const comments = $derived(
		results.filter((result): result is CommentSearchResult => result.type === 'comment')
	);

	const issueTitleById = $derived.by(() => {
		const record: Record<string, string> = {};
		for (const item of issues) {
			record[item.id] = item.title;
		}
		return record;
	});
	const projectNameById = $derived.by(() => {
		const record: Record<string, string> = {};
		for (const option of $projectOptionsStore.items) {
			record[option.id] = option.name;
		}
		for (const item of projects) {
			record[item.id] = item.name;
		}
		return record;
	});

	function commentContextLabel(item: CommentSearchResult): string {
		const issueTitle = issueTitleById[item.issue_id];
		const projectName = projectNameById[item.project_id];
		if (projectName && issueTitle) {
			return `${projectName} · ${issueTitle}`;
		}
		if (issueTitle) {
			return issueTitle;
		}
		if (projectName) {
			return get(t)('search.commentInProject', { values: { project: projectName } });
		}
		return get(t)('issue.comments');
	}

	async function runSearch() {
		const trimmed = query.trim();
		if (!trimmed) {
			submittedQuery = '';
			results = [];
			goto(resolve('/(app)/search'), { replaceState: true });
			return;
		}

		submittedQuery = trimmed;
		searching = true;
		goto(resolve(`/(app)/search?q=${encodeURIComponent(trimmed)}`), { replaceState: true });
		const response = await searchApi.search(trimmed);
		if (response.code !== 0) {
			toast.error(describeResult(response, get(t)('search.searchFailed')));
			results = [];
		} else if (response.data) {
			results = response.data.results ?? [];
		}
		searching = false;
	}

	function normalizeId(value: unknown): string {
		if (typeof value !== 'string') {
			return '';
		}
		const next = value.trim();
		if (!next || next === 'undefined' || next === 'null') {
			return '';
		}
		return next;
	}

	function resolveHref(result: SearchResult): string | null {
		const anyResult = result as unknown as Record<string, unknown>;
		const workspaceId = normalizeId(
			anyResult.workspace_id ?? anyResult.workspaceId ?? page.params.workspaceId
		);

		if (!workspaceId) {
			return null;
		}

		if (result.type === 'project') {
			const projectId = normalizeId(result.id);
			return projectId ? `/workspace/${workspaceId}/projects/${projectId}` : null;
		}
		if (result.type === 'issue') {
			const projectId = normalizeId(anyResult.project_id ?? anyResult.projectId);
			const issueId = normalizeId(result.id);
			return projectId && issueId
				? `/workspace/${workspaceId}/projects/${projectId}/issues/${issueId}`
				: null;
		}
		if (result.type === 'comment') {
			const projectId = normalizeId(anyResult.project_id ?? anyResult.projectId);
			const issueId = normalizeId(anyResult.issue_id ?? anyResult.issueId);
			return projectId && issueId
				? `/workspace/${workspaceId}/projects/${projectId}/issues/${issueId}`
				: null;
		}
		return null;
	}

	function handleResultClick(event: MouseEvent, result: SearchResult) {
		if (resolveHref(result)) {
			return;
		}
		event.preventDefault();
		toast.error(get(t)('search.missingWorkspace'));
	}
</script>

<div class="mx-auto max-w-6xl space-y-6">
	<PageHeader flush title={$t('search.title')} description={$t('search.helper')} />

	<form
		onsubmit={(event) => {
			event.preventDefault();
			runSearch();
		}}
		class="rounded-card border border-line bg-raised p-4"
	>
		<div class="flex gap-3">
			<input
				type="search"
				bind:value={query}
				placeholder={$t('search.placeholder')}
				class="flex-1 rounded-control border border-input bg-field px-3 py-2 text-label text-fg placeholder:text-fg-muted"
			/>
			<Button variant="primary" type="submit" loading={searching}>{$t('common.search')}</Button>
		</div>
	</form>

	{#if searching}
		<div
			class="rounded-card border border-line bg-raised p-4 space-y-3"
			role="status"
			aria-label={$t('search.searching')}
		>
			<Skeleton height="18px" width="28%" />
			<Skeleton height="56px" />
			<Skeleton height="56px" />
		</div>
	{:else if !submittedQuery}
		<div class="rounded-card border border-line bg-raised p-10 text-center">
			<p class="font-medium text-fg">{$t('search.emptyGuidanceTitle')}</p>
			<p class="mt-1 text-support text-fg-muted">{$t('search.emptyGuidanceHint')}</p>
		</div>
	{:else if results.length === 0}
		<div class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
			{$t('search.noResults')}
		</div>
	{:else if results.length > 0}
		<div class="space-y-4">
			{#if issues.length > 0}
				<section class="rounded-card border border-line bg-raised p-4">
					<h2 class="text-support font-semibold text-fg-muted">
						{$t('search.issuesHeading', { values: { count: issues.length } })}
					</h2>
					<div class="mt-3 space-y-2">
						{#each issues as item (item.id)}
							<!-- eslint-disable svelte/no-navigation-without-resolve -- in-app path built at runtime, or # when none -->
							<a
								href={resolveHref(item) ?? '#'}
								onclick={(event) => handleResultClick(event, item)}
								class="block rounded-control border border-line p-3 hover:bg-surface"
							>
								<p class="font-medium text-fg">{item.title}</p>
								{#if item.description}
									<p class="mt-1 text-support text-fg-muted line-clamp-2">
										{previewText(item.description, 100)}
									</p>
								{/if}
							</a>
							<!-- eslint-enable svelte/no-navigation-without-resolve -->
						{/each}
					</div>
				</section>
			{/if}

			{#if projects.length > 0}
				<section class="rounded-card border border-line bg-raised p-4">
					<h2 class="text-support font-semibold text-fg-muted">
						{$t('search.projectsHeading', { values: { count: projects.length } })}
					</h2>
					<div class="mt-3 space-y-2">
						{#each projects as item (item.id)}
							<!-- eslint-disable svelte/no-navigation-without-resolve -- in-app path built at runtime, or # when none -->
							<a
								href={resolveHref(item) ?? '#'}
								onclick={(event) => handleResultClick(event, item)}
								class="block rounded-control border border-line p-3 hover:bg-surface"
							>
								<p class="font-medium text-fg">{item.name}</p>
								{#if item.description}
									<p class="mt-1 text-support text-fg-muted line-clamp-2">
										{previewText(item.description, 100)}
									</p>
								{/if}
							</a>
							<!-- eslint-enable svelte/no-navigation-without-resolve -->
						{/each}
					</div>
				</section>
			{/if}

			{#if comments.length > 0}
				<section class="rounded-card border border-line bg-raised p-4">
					<h2 class="text-support font-semibold text-fg-muted">
						{$t('search.commentsHeading', { values: { count: comments.length } })}
					</h2>
					<div class="mt-3 space-y-2">
						{#each comments as item (item.id)}
							<!-- eslint-disable svelte/no-navigation-without-resolve -- in-app path built at runtime, or # when none -->
							<a
								href={resolveHref(item) ?? '#'}
								onclick={(event) => handleResultClick(event, item)}
								class="block rounded-control border border-line p-3 hover:bg-surface"
							>
								<p class="font-medium text-fg">{commentContextLabel(item)}</p>
								<p class="mt-1 text-support text-fg-muted line-clamp-2">
									{previewText(item.body, 100)}
								</p>
							</a>
							<!-- eslint-enable svelte/no-navigation-without-resolve -->
						{/each}
					</div>
				</section>
			{/if}
		</div>
	{/if}
</div>
