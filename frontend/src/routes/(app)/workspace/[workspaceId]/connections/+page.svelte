<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import {
		operationLogsApi,
		type BotOperationLog,
		type BotOperationOutcome
	} from '#lib/api/operation-logs.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Input from '#lib/components/Input.svelte';
	import { toast } from '#lib/stores/toast.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';

	const workspaceId = requireRouteParam(page.params.workspaceId, 'workspaceId');
	const pageSize = 50;

	let logs = $state<BotOperationLog[]>([]);
	let loading = $state(true);
	let botIdFilter = $state('');
	let toolNameFilter = $state('');
	let outcomeFilter = $state<BotOperationOutcome | ''>('');
	let cursorHistory = $state<Array<string | null>>([null]);
	let pageIndex = $state(0);
	let nextCursor = $state<string | null>(null);

	onMount(() => {
		void loadLogs();
	});

	async function loadLogs(cursor: string | null = cursorHistory[pageIndex] ?? null) {
		loading = true;
		const response = await operationLogsApi.list(workspaceId, {
			bot_id: botIdFilter.trim() || undefined,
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
		botIdFilter = '';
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
				run: () => loadLogs(),
				disabledReason: loading ? $t('common.loading') : undefined
			}
		]}
	/>

	<section class="rounded-card border border-line bg-raised p-4">
		<div class="grid gap-3 md:grid-cols-[1fr_1fr_180px_auto] md:items-end">
			<div>
				<label for="operation-bot-filter" class="mb-1 block text-support font-medium text-fg"
					>{$t('connections.bot')}</label
				>
				<Input
					id="operation-bot-filter"
					bind:value={botIdFilter}
					placeholder={$t('connections.botFilterPlaceholder')}
				/>
			</div>
			<div>
				<label for="operation-tool-filter" class="mb-1 block text-support font-medium text-fg"
					>{$t('connections.tool')}</label
				>
				<Input
					id="operation-tool-filter"
					bind:value={toolNameFilter}
					placeholder="form_records.list"
				/>
			</div>
			<div>
				<label for="operation-outcome-filter" class="mb-1 block text-support font-medium text-fg"
					>{$t('connections.result')}</label
				>
				<select
					id="operation-outcome-filter"
					bind:value={outcomeFilter}
					class="h-10 w-full rounded-control border border-input bg-field px-3 text-label text-fg"
				>
					<option value="">{$t('connections.allResults')}</option>
					<option value="ok">{$t('connections.resultOk')}</option>
					<option value="error">{$t('connections.resultError')}</option>
				</select>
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
									<div class="font-mono text-meta font-medium text-fg">
										{log.tool_name || $t('connections.directRest')}
									</div>
									<div class="mt-1 max-w-md truncate font-mono text-meta text-fg-muted">
										{log.method}
										{log.path}
									</div>
								</td>

								<td class="px-4 py-3">
									<span class="rounded bg-surface px-2 py-1 font-mono text-meta text-fg"
										>{log.surface}</span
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
