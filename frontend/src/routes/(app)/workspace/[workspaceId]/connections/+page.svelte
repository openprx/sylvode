<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { botsApi, type Bot } from '#lib/api/bots.js';
	import { isBotTransportSurface, surfaceLabelKey } from '#lib/bots/transport-surfaces.js';
	import {
		operationLogsApi,
		type BotOperationLog,
		type BotOperationOutcome
	} from '#lib/api/operation-logs.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import { toast } from '#lib/stores/toast.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';

	const workspaceId = requireRouteParam(page.params.workspaceId, 'workspaceId');
	const pageSize = 50;
	const ALL_BOTS = '__all__';

	const TOOL_PRESETS = [
		'issues.list',
		'issues.create',
		'issues.update',
		'form_records.list',
		'form_records.create',
		'flow.read',
		'flow.update',
		'sites.update',
		'drafts.create'
	];

	let logs = $state<BotOperationLog[]>([]);
	let bots = $state<Bot[]>([]);
	let loading = $state(true);
	let botIdFilter = $state(ALL_BOTS);
	let toolNameFilter = $state('');
	let outcomeFilter = $state<BotOperationOutcome | ''>('');
	let cursorHistory = $state<Array<string | null>>([null]);
	let pageIndex = $state(0);
	let nextCursor = $state<string | null>(null);

	const ALL_OUTCOMES = '__all__';
	const botOptions = $derived([
		{ value: ALL_BOTS, label: $t('uxP4.connections.allBots') },
		...bots.map((bot) => ({ value: bot.id, label: bot.name }))
	]);
	const outcomeOptions = $derived([
		{ value: ALL_OUTCOMES, label: $t('connections.allResults') },
		{ value: 'ok', label: $t('connections.resultOk') },
		{ value: 'error', label: $t('connections.resultError') }
	]);

	function surfaceLabel(surface: string): string {
		return isBotTransportSurface(surface) ? $t(surfaceLabelKey(surface)) : surface;
	}

	onMount(() => {
		void Promise.all([loadBots(), loadLogs()]);
	});

	async function loadBots() {
		const res = await botsApi.list(workspaceId);
		if (res.code === 0 && res.data) {
			bots = res.data;
		}
	}

	async function loadLogs(cursor: string | null = cursorHistory[pageIndex] ?? null) {
		loading = true;
		const effectiveBotId = botIdFilter === ALL_BOTS ? undefined : botIdFilter.trim() || undefined;
		const response = await operationLogsApi.list(workspaceId, {
			bot_id: effectiveBotId,
			tool_name: toolNameFilter.trim() || undefined,
			outcome: outcomeFilter || undefined,
			cursor: cursor || undefined,
			limit: pageSize
		});
		if (response.code !== 0 || !response.data) {
			logs = [];
			nextCursor = null;
			toast.error(describeResult(response));
		} else {
			logs = response.data.items;
			nextCursor = response.data.next_cursor;
		}
		loading = false;
	}

	function applyFilters() {
		cursorHistory = [null];
		pageIndex = 0;
		void loadLogs(null);
	}

	function resetFilters() {
		botIdFilter = ALL_BOTS;
		toolNameFilter = '';
		outcomeFilter = '';
		applyFilters();
	}

	function previousPage() {
		if (pageIndex === 0) return;
		pageIndex -= 1;
		void loadLogs(cursorHistory[pageIndex] ?? null);
	}

	function nextPage() {
		if (!nextCursor) return;
		cursorHistory = [...cursorHistory.slice(0, pageIndex + 1), nextCursor];
		pageIndex += 1;
		void loadLogs(nextCursor);
	}

	function formatDate(value: string): string {
		return new Date(value).toLocaleString($locale === 'en' ? 'en-US' : 'zh-CN');
	}

	function botLabel(log: BotOperationLog): string {
		return log.bot_name || get(t)('people.someone');
	}

	function actionSummary(log: BotOperationLog): string {
		const tr = get(t);
		const method = (log.method || '').toUpperCase();
		const isRead = method === 'GET' || method === 'HEAD';
		const subject = `${log.tool_name ?? ''} ${log.path ?? ''}`.toLowerCase();

		if (subject.includes('draft')) return tr('uxP4.connections.actionSummary.draftsAction');
		if (subject.includes('issue') || subject.includes('work_item')) {
			return isRead
				? tr('uxP4.connections.actionSummary.issuesRead')
				: tr('uxP4.connections.actionSummary.issuesWrite');
		}
		if (subject.includes('form') || subject.includes('record')) {
			return isRead
				? tr('uxP4.connections.actionSummary.formsRead')
				: tr('uxP4.connections.actionSummary.formsWrite');
		}
		if (subject.includes('flow')) {
			return isRead
				? tr('uxP4.connections.actionSummary.flowRead')
				: tr('uxP4.connections.actionSummary.flowWrite');
		}
		if (subject.includes('site')) {
			return isRead
				? tr('uxP4.connections.actionSummary.sitesRead')
				: tr('uxP4.connections.actionSummary.sitesWrite');
		}
		if (subject.includes('project')) {
			return isRead
				? tr('uxP4.connections.actionSummary.projectsRead')
				: tr('uxP4.connections.actionSummary.projectsWrite');
		}
		if (method === 'POST') return tr('uxP4.connections.actionSummary.fallbackPost');
		if (method === 'PUT') return tr('uxP4.connections.actionSummary.fallbackPut');
		if (method === 'PATCH') return tr('uxP4.connections.actionSummary.fallbackPatch');
		if (method === 'DELETE') return tr('uxP4.connections.actionSummary.fallbackDelete');
		return tr('uxP4.connections.actionSummary.fallbackGet');
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<PageHeader
		flush
		title={$t('connections.title')}
		description={$t('connections.subtitle')}
		secondary={[
			{
				id: 'refresh',
				label: $t('connections.refresh'),
				kind: 'secondary',
				run: () => {
					if (!loading) void loadLogs();
				}
			}
		]}
	/>

	<section class="rounded-card border border-line bg-raised p-4">
		<div class="grid gap-3 md:grid-cols-[1fr_1fr_180px_auto] md:items-end">
			<div>
				<Select
					label={$t('connections.bot')}
					value={botIdFilter}
					options={botOptions}
					placeholder={$t('uxP4.connections.botSelectPlaceholder')}
					searchable
					onchange={(v) => {
						botIdFilter = v ?? ALL_BOTS;
					}}
				/>
			</div>
			<div>
				<label for="operation-tool-filter" class="mb-1 block text-meta font-medium text-fg-muted"
					>{$t('connections.tool')}</label
				>
				<input
					id="operation-tool-filter"
					type="text"
					list="operation-tool-presets"
					bind:value={toolNameFilter}
					placeholder={$t('uxP4.connections.toolPlaceholder')}
					class="h-8 w-full rounded-control border border-input bg-field px-3 text-label text-fg"
				/>
				<datalist id="operation-tool-presets">
					{#each TOOL_PRESETS as preset (preset)}
						<option value={preset}></option>
					{/each}
				</datalist>
			</div>
			<div>
				<Select
					label={$t('connections.result')}
					value={outcomeFilter || ALL_OUTCOMES}
					options={outcomeOptions}
					onchange={(v) => {
						outcomeFilter = v === 'ok' || v === 'error' ? v : '';
					}}
				/>
			</div>
			<div class="flex gap-2">
				<Button variant="primary" onclick={applyFilters} disabled={loading}
					>{$t('connections.applyFilters')}</Button
				>
				<Button variant="secondary" onclick={resetFilters} disabled={loading}
					>{$t('connections.resetFilters')}</Button
				>
			</div>
		</div>
	</section>

	<section class="overflow-hidden rounded-card border border-line bg-raised">
		{#if loading}
			<div class="p-8 text-center text-support text-fg-muted">
				{$t('common.loading')}
			</div>
		{:else if logs.length === 0}
			<div class="p-8 text-center text-support text-fg-muted">
				{$t('connections.noOperationLogs')}
			</div>
		{:else}
			<div class="overflow-x-auto">
				<table class="min-w-full divide-y divide-line text-support">
					<thead class="bg-surface text-left text-meta font-semibold text-fg-muted">
						<tr>
							<th class="px-4 py-3">{$t('connections.time')}</th>
							<th class="px-4 py-3">{$t('connections.bot')}</th>
							<th class="px-4 py-3">{$t('connections.tool')}</th>
							<th class="px-4 py-3">{$t('connections.surface')}</th>
							<th class="px-4 py-3">{$t('connections.result')}</th>
							<th class="px-4 py-3 text-right">{$t('connections.duration')}</th>
						</tr>
					</thead>
					<tbody class="divide-y divide-line">
						{#each logs as log (log.id)}
							<tr class="align-top hover:bg-surface">
								<td class="whitespace-nowrap px-4 py-3 text-fg-muted"
									>{formatDate(log.created_at)}</td
								>
								<td class="px-4 py-3">
									<div class="font-medium text-fg">{botLabel(log)}</div>
								</td>
								<td class="px-4 py-3">
									<div class="font-medium text-fg">{actionSummary(log)}</div>
									<div
										class="mt-0.5 flex flex-wrap items-center gap-2 font-mono text-meta text-fg-muted"
									>
										<span>{log.tool_name || $t('connections.directRest')}</span>
										<span aria-hidden="true">·</span>
										<span class="max-w-md truncate">{log.method} {log.path}</span>
									</div>
								</td>

								<td class="px-4 py-3">
									<span class="rounded-control bg-surface px-2 py-1 text-meta text-fg"
										>{surfaceLabel(log.surface)}</span
									>
								</td>

								<td class="px-4 py-3">
									<span
										class="inline-flex rounded-full px-2 py-0.5 text-meta font-medium ring-1 {log.outcome ===
										'ok'
											? 'bg-success-soft text-success'
											: 'bg-danger-soft text-danger'}"
									>
										{log.outcome === 'ok'
											? $t('connections.resultOk')
											: $t('connections.resultError')}
									</span>
									{#if log.business_code !== 0}<div class="mt-1 text-meta text-fg-muted">
											{log.business_code} · {log.error_message || '-'}
										</div>{/if}
								</td>
								<td class="whitespace-nowrap px-4 py-3 text-right tabular-nums text-fg"
									>{log.duration_ms} ms</td
								>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}
	</section>

	<div class="flex items-center justify-between">
		<span class="text-support text-fg-muted"
			>{$t('connections.page', { values: { page: pageIndex + 1 } })}</span
		>
		<div class="flex gap-2">
			<Button variant="secondary" onclick={previousPage} disabled={loading || pageIndex === 0}
				>{$t('connections.previous')}</Button
			>
			<Button variant="secondary" onclick={nextPage} disabled={loading || !nextCursor}
				>{$t('connections.next')}</Button
			>
		</div>
	</div>
</div>
