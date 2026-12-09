<svelte:options runes />

<script lang="ts">
	import { getContext } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { locale, t } from 'svelte-i18n';
	import { describeResult } from '#lib/i18n/describe.js';
	import { nameOrSomeone } from '#lib/people/display.js';
	import { PLUGIN_ADMIN_CONTEXT } from '#lib/plugins/context.js';
	import { draftsApi } from '#lib/project/drafts/api.js';
	import DraftReviewDialog from '#lib/project/drafts/DraftReviewDialog.svelte';
	import { STATUS_FILTERS, statusTone, targetLine, type Words } from '#lib/project/drafts/view.js';
	import type { DraftKind, DraftStatus, DraftSummary } from '#lib/project/drafts/wire.js';
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import Segmented from '#lib/ui/segmented/Segmented.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	type ApprovalCategory = 'all' | 'bot_write' | 'form_layout' | 'site_page' | 'package_upload';

	const CATEGORIES: readonly ApprovalCategory[] = [
		'all',
		'bot_write',
		'form_layout',
		'site_page',
		'package_upload'
	];

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const adminGate = getContext<(() => boolean) | undefined>(PLUGIN_ADMIN_CONTEXT);
	const isAdmin = $derived(adminGate?.() ?? false);
	const words: Words = (key, values) => $t(key, { values });

	let status = $state<DraftStatus>('pending');
	let category = $state<ApprovalCategory>('all');
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let items = $state.raw<DraftSummary[]>([]);
	let problem = $state('');
	let openId = $state<string | null>(null);
	let loadGen = 0;

	$effect(() => {
		const fromUrl = page.url.searchParams.get('draft');
		if (fromUrl) openId = fromUrl;
	});

	function matchesCategory(kind: DraftKind, selected: ApprovalCategory): boolean {
		if (selected === 'all') return true;
		if (selected === 'bot_write') return kind === 'bot_write';
		if (selected === 'form_layout') return kind === 'form_schema' || kind === 'layout';
		if (selected === 'site_page') return kind === 'site_page';
		if (selected === 'package_upload')
			return kind === 'package_upload' || kind === 'package_install';
		return true;
	}

	const categoryCounts = $derived.by(() => {
		const counts: Record<ApprovalCategory, number> = {
			all: items.length,
			bot_write: 0,
			form_layout: 0,
			site_page: 0,
			package_upload: 0
		};
		for (const draft of items) {
			if (draft.kind === 'bot_write') counts.bot_write += 1;
			else if (draft.kind === 'form_schema' || draft.kind === 'layout') counts.form_layout += 1;
			else if (draft.kind === 'site_page') counts.site_page += 1;
			else if (draft.kind === 'package_upload' || draft.kind === 'package_install')
				counts.package_upload += 1;
		}
		return counts;
	});

	const visibleItems = $derived(items.filter((draft) => matchesCategory(draft.kind, category)));

	async function load(silent = false): Promise<void> {
		const gen = ++loadGen;
		if (!silent) phase = 'loading';
		problem = '';
		const result = await draftsApi.listWorkspace(workspaceId, { status, perPage: 200 });
		if (gen !== loadGen) return;
		if (result.code === 0 && result.data) {
			items = result.data.items;
			phase = 'ready';
		} else {
			problem = describeResult(result);
			if (!silent) phase = 'failed';
		}
	}

	$effect(() => {
		void workspaceId;
		void load();
	});

	function chooseStatus(next: string): void {
		status = next as DraftStatus;
		void load();
	}

	function when(iso: string): string {
		return new Date(iso).toLocaleString($locale ?? undefined);
	}

	function authorLabel(draft: DraftSummary): string {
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

<div class="approval-center" data-testid="workspace-approval-center">
	<PageHeader
		flush
		title={$t('uxP4.approvals.title')}
		description={$t('uxP4.approvals.description')}
	/>

	<div class="category-bar" role="group" aria-label={$t('uxP4.approvals.categoryLabel')}>
		{#each CATEGORIES as cat (cat)}
			<button
				type="button"
				class="cat-pill"
				class:active={category === cat}
				aria-pressed={category === cat}
				data-approval-category={cat}
				onclick={() => (category = cat)}
			>
				<span>{$t(`uxP4.approvals.categories.${cat}`)}</span>
				{#if phase === 'ready'}
					<span class="cat-count">{categoryCounts[cat]}</span>
				{/if}
			</button>
		{/each}
	</div>

	<Segmented
		label={$t('drafts.filter')}
		width="fill"
		overflow="scroll"
		value={status}
		options={STATUS_FILTERS.map((value) => ({ value, label: $t(`drafts.status.${value}`) }))}
		onchange={chooseStatus}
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
	{:else if visibleItems.length === 0}
		<StateBlock
			kind="empty"
			title={status === 'pending'
				? $t('uxP4.approvals.emptyTitle')
				: $t('uxP4.approvals.emptyStatusTitle')}
			message={category === 'all'
				? status === 'pending'
					? $t('uxP4.approvals.emptyBody')
					: $t('uxP4.approvals.emptyStatusBody')
				: $t('uxP4.approvals.emptyFiltered')}
		/>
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
					{#each visibleItems as draft (draft.id)}
						<tr data-draft-id={draft.id}>
							<td>
								<button type="button" class="open" onclick={() => (openId = draft.id)}>
									{$t(`drafts.kind.${draft.kind}`)}
								</button>
							</td>
							<td>{targetLine(draft, words)}</td>
							<td>{authorLabel(draft)}</td>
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
</div>

{#if openId}
	<DraftReviewDialog draftId={openId} {isAdmin} onclose={closed} />
{/if}

<style>
	.approval-center {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		max-width: 960px;
	}
	.category-bar {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.cat-pill {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		padding: var(--rf-space-2) var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-full);
		background: var(--rf-surface-white);
		color: var(--rf-secondary);
		font-family: inherit;
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
		cursor: pointer;
		transition:
			background-color var(--rf-duration-fast) var(--rf-ease-standard),
			color var(--rf-duration-fast) var(--rf-ease-standard),
			border-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.cat-pill:hover {
		background: var(--rf-hover);
		color: var(--rf-text);
	}
	.cat-pill.active {
		border-color: var(--rf-primary);
		background: var(--rf-selected);
		color: var(--rf-text);
	}
	.cat-count {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 20px;
		padding: 0 var(--rf-space-2);
		border-radius: var(--rf-radius-full);
		background: var(--rf-bg);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		font-variant-numeric: tabular-nums;
	}
	.cat-pill.active .cat-count {
		background: var(--rf-primary);
		color: var(--rf-on-primary);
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
