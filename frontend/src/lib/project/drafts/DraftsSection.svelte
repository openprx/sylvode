<svelte:options runes />

<script lang="ts">
	import { getContext, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { locale, t } from 'svelte-i18n';
	import { describeResult } from '#lib/i18n/describe.js';
	import { nameOrSomeone } from '#lib/people/display.js';
	import { PLUGIN_ADMIN_CONTEXT } from '#lib/plugins/context.js';
	import ProjectSettingsShell from '#lib/project/settings/ProjectSettingsShell.svelte';
	import Segmented from '#lib/ui/segmented/Segmented.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import { draftsApi } from './api';
	import DraftReviewDialog from './DraftReviewDialog.svelte';
	import { STATUS_FILTERS, statusTone, targetLine, type Words } from './view';
	import type { DraftKind, DraftStatus, DraftSummary } from './wire';

	/**
	 * Drafts written by agents for one project. A person who administers the workspace opens a
	 * pending draft to review it; everyone else can read the list. With `siteId` the list is that
	 * site's page and title drafts, and the page heading is left to the caller. With `workspaceId`
	 * and `kind` the list is the workspace's drafts of that kind (package uploads), under a smaller heading.
	 */
	let {
		projectId,
		siteId,
		workspaceId,
		kind,
		hideWhenEmpty = false
	}: {
		projectId?: string;
		siteId?: string;
		workspaceId?: string;
		kind?: DraftKind;
		hideWhenEmpty?: boolean;
	} = $props();

	const isProjectSettings = $derived(Boolean(projectId) && !siteId && !workspaceId);
	const words: Words = (key, values) => $t(key, { values });

	// Whether the viewer administers the workspace; the server decides again on every approval.
	const adminGate = getContext<(() => boolean) | undefined>(PLUGIN_ADMIN_CONTEXT);
	const isAdmin = $derived(adminGate?.() ?? false);

	let status = $state<DraftStatus>('pending');
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let items = $state.raw<DraftSummary[]>([]);
	let hasAnyDrafts = $state<boolean | null>(null);
	let problem = $state('');
	// A notification or the MCP review link names the draft to open: `?draft=<id>`.
	let openId = $state<string | null>(null);
	let loadGen = 0;
	$effect(() => {
		const fromUrl = page.url.searchParams.get('draft');
		if (fromUrl) openId = fromUrl;
	});

	async function load(silent = false): Promise<void> {
		const gen = ++loadGen;
		if (!silent) phase = 'loading';
		const [result, anyResult] = await Promise.all([
			workspaceId
				? draftsApi.listWorkspace(workspaceId, { status, kind })
				: draftsApi.list(
						projectId ?? '',
						siteId ? { status, kind: 'site_page', perPage: 200 } : { status }
					),
			hideWhenEmpty
				? workspaceId
					? draftsApi.listWorkspace(workspaceId, { kind, perPage: 1 })
					: draftsApi.list(
							projectId ?? '',
							siteId ? { kind: 'site_page', perPage: 200 } : { kind, perPage: 1 }
						)
				: Promise.resolve(null)
		]);
		if (gen !== loadGen) return;
		if (hideWhenEmpty) {
			if (anyResult && anyResult.code === 0 && anyResult.data) {
				const anyItems = siteId
					? anyResult.data.items.filter((draft) => draft.target.site_id === siteId)
					: anyResult.data.items;
				hasAnyDrafts = anyItems.length > 0 || (anyResult.data.total ?? 0) > 0;
			} else {
				hasAnyDrafts = false;
			}
		}
		if (result.code === 0 && result.data) {
			items = siteId
				? result.data.items.filter((draft) => draft.target.site_id === siteId)
				: result.data.items;
			phase = 'ready';
		} else {
			problem = describeResult(result);
			if (!silent) phase = 'failed';
		}
	}

	onMount(() => {
		void load();
	});

	function choose(next: string): void {
		status = next as DraftStatus;
		void load();
	}

	function when(iso: string): string {
		return new Date(iso).toLocaleString($locale ?? undefined);
	}

	function author(draft: DraftSummary): string {
		const name = nameOrSomeone(draft.author.name, $t);
		return draft.source
			? $t('drafts.review.byPlugin', { values: { plugin: draft.source.package_key, name } })
			: name;
	}

	function closed(changed: boolean): void {
		openId = null;
		if (page.url.searchParams.has('draft')) {
			const next = new URL(page.url.href);
			next.searchParams.delete('draft');
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- preserving current route while clearing ?draft=
			void goto(`${next.pathname}${next.search}${next.hash}`, { replaceState: true });
		}
		if (changed) void load(true);
	}
</script>

{#snippet body()}
	<Segmented
		label={$t('drafts.filter')}
		width="fill"
		overflow="scroll"
		value={status}
		options={STATUS_FILTERS.map((value) => ({ value, label: $t(`drafts.status.${value}`) }))}
		onchange={choose}
	/>

	{#if phase === 'loading'}
		<StateBlock kind="loading" thing={$t('drafts.thing')} />
	{:else if phase === 'failed'}
		<StateBlock
			kind="loadFailed"
			thing={$t('drafts.thing')}
			message={problem || undefined}
			action={{ run: () => void load() }}
		/>
	{:else if items.length === 0}
		<StateBlock kind="empty" thing={$t('drafts.thing')} />
	{:else}
		<div class="table-card">
			<table class="list" data-testid="drafts-list">
				<thead>
					<tr>
						<th scope="col">{$t('drafts.col.kind')}</th>
						<th scope="col">{$t('drafts.col.target')}</th>
						<th scope="col">{$t('drafts.col.author')}</th>
						<th scope="col">{$t('drafts.col.state')}</th>
						<th scope="col">{$t('drafts.col.created')}</th>
					</tr>
				</thead>
				<tbody>
					{#each items as draft (draft.id)}
						<tr data-draft-id={draft.id}>
							<td>
								<button type="button" class="open" onclick={() => (openId = draft.id)}>
									{$t(`drafts.kind.${draft.kind}`)}
								</button>
							</td>
							<td>{targetLine(draft, words)}</td>
							<td>{author(draft)}</td>
							<td>
								<div class="chips">
									<StatusChip tone={statusTone(draft.status)}>
										{$t(`drafts.status.${draft.status}`)}
									</StatusChip>
									{#if !draft.valid}
										<StatusChip tone="danger">{$t('drafts.invalid')}</StatusChip>
									{/if}
								</div>
							</td>
							<td class="time">{when(draft.created_at)}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
{/snippet}

{#if !hideWhenEmpty || hasAnyDrafts === true}
	{#if isProjectSettings}
		<ProjectSettingsShell
			title={$t('drafts.title')}
			description={$t('drafts.lead')}
			testId="drafts-section"
		>
			{@render body()}
		</ProjectSettingsShell>
	{:else}
		<div class="drafts" data-testid="drafts-section">
			{#if workspaceId && kind === 'package_upload'}
				<header class="head">
					<h2>{$t('drafts.uploads.title')}</h2>
					<p class="lead">{$t('drafts.uploads.lead')}</p>
				</header>
			{:else if workspaceId && kind === 'bot_write'}
				<header class="head">
					<h1>{$t('drafts.held.title')}</h1>
					<p class="lead">{$t('drafts.held.lead')}</p>
				</header>
			{:else if !siteId}
				<header class="head">
					<h1>{$t('drafts.title')}</h1>
					<p class="lead">{$t('drafts.lead')}</p>
				</header>
			{/if}
			{@render body()}
		</div>
	{/if}
{/if}

{#if openId}
	<DraftReviewDialog draftId={openId} {isAdmin} onclose={closed} />
{/if}

<style>
	.drafts {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		max-width: 920px;
	}
	h1,
	h2 {
		margin: 0;
		font-size: var(--rf-size-title);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.lead {
		margin: var(--rf-space-2) 0 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
	}
	.table-card {
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
		overflow-x: auto;
	}
	.list {
		width: 100%;
		border-collapse: collapse;
		font-size: var(--rf-size-secondary);
	}
	th,
	td {
		padding: var(--rf-space-5);
		text-align: start;
		border-bottom: var(--rf-border-width) solid var(--rf-line);
		vertical-align: middle;
	}
	tbody tr:last-child td {
		border-bottom: 0;
	}
	tbody tr:hover {
		background: var(--rf-bg);
	}
	th {
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
		background: var(--rf-bg);
	}
	.chips {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.time {
		color: var(--rf-secondary);
		white-space: nowrap;
	}
	.open {
		background: none;
		border: 0;
		padding: 0;
		color: var(--rf-text);
		font: inherit;
		font-weight: var(--rf-weight-medium);
		cursor: pointer;
		text-decoration: underline;
		text-underline-offset: 2px;
	}
</style>
