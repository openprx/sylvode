<svelte:options runes />

<script lang="ts">
	import { locale, t } from 'svelte-i18n';
	import { plural } from '#lib/ui/foundations/plural.js';
	import SecurityWarning from '#lib/ui/security-warning/SecurityWarning.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import {
		baseBlocksApproval,
		baseNotice,
		formatValue,
		groupEntries,
		opTone,
		whereText
	} from './view';
	import type { ChangeWhere, DraftChanges } from './wire';

	/**
	 * What a draft changes against its before: the state it was written on, or the live one. Shows
	 * the base notice, where the layout would go, and the entries grouped by field, node or page,
	 * old value to new value. A secret is shown as hidden; a long value is marked cut.
	 */
	interface Props {
		changes: DraftChanges;
	}
	let { changes }: Props = $props();

	const notice = $derived(baseNotice(changes.base));
	const blocked = $derived(baseBlocksApproval(changes));
	const groups = $derived(groupEntries(changes.entries));
	const context = $derived(changes.context);

	/** The vocabulary's word for a path segment kind, or the kind as sent. */
	function kindWord(kind: string): string {
		const key = `drafts.changes.where_${kind}`;
		const text = $t(key);
		return text === key ? kind : text;
	}

	function label(item: ChangeWhere): string {
		return whereText(item, $locale, kindWord);
	}
</script>

<section aria-labelledby="draft-changes" data-testid="draft-changes">
	<h2 id="draft-changes">{$t('drafts.changes.title')}</h2>

	{#if blocked}
		<SecurityWarning title={$t('drafts.changes.cannotApprove')}>
			<span data-testid="draft-base-notice"
				>{$t(`drafts.changes.base_${notice.key}`, {
					values: 'values' in notice ? notice.values : {}
				})}</span
			>
		</SecurityWarning>
	{:else}
		<p class="sub" data-testid="draft-base-notice">
			{$t(`drafts.changes.base_${notice.key}`, { values: 'values' in notice ? notice.values : {} })}
		</p>
	{/if}

	{#if context}
		<p class="sub" data-testid="draft-slot-context">
			{context.capacity === null
				? plural($t, 'drafts.changes.slotUnlimited', context.enabled_in_slot, $locale, {
						slot: context.slot_id
					})
				: plural($t, 'drafts.changes.slotCapacity', context.enabled_in_slot, $locale, {
						slot: context.slot_id,
						capacity: context.capacity
					})}
		</p>
	{/if}

	<p class="counts" data-testid="draft-changes-summary">
		{$t('drafts.changes.summary', {
			values: {
				added: changes.summary.added,
				removed: changes.summary.removed,
				changed: changes.summary.changed
			}
		})}
	</p>

	{#if changes.entries.length === 0}
		<p>{$t('drafts.changes.none')}</p>
	{:else}
		<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
		<div class="scroll" role="region" tabindex="0" aria-labelledby="draft-changes">
			<table class="diff" data-testid="draft-changes-table">
				<thead>
					<tr>
						<th scope="col">{$t('drafts.changes.what')}</th>
						<th scope="col">{$t('drafts.changes.op')}</th>
						<th scope="col">{$t('drafts.changes.before')}</th>
						<th scope="col">{$t('drafts.changes.after')}</th>
					</tr>
				</thead>
				{#each groups as group, index (index)}
					<tbody>
						<tr class="head">
							<th scope="rowgroup" colspan="4">
								{group.head ? label(group.head) : $t('drafts.changes.document')}
							</th>
						</tr>
						{#each group.rows as row (row.entry.path + row.entry.op)}
							<tr>
								<td>
									{row.rest.length > 0
										? row.rest.map(label).join(' › ')
										: $t('drafts.changes.whole')}
								</td>
								<td>
									<StatusChip tone={opTone(row.entry.op)}
										>{$t(`drafts.changes.op_${row.entry.op}`)}</StatusChip
									>
								</td>
								<td class="value">
									{#if row.entry.op !== 'added'}
										{#if row.entry.redacted}
											<em class="hidden">{$t('drafts.changes.hidden')}</em>
										{:else}
											<span>{formatValue(row.entry.old)}</span>
										{/if}
									{/if}
								</td>
								<td class="value">
									{#if row.entry.op !== 'removed'}
										{#if row.entry.redacted}
											<em class="hidden">{$t('drafts.changes.hidden')}</em>
										{:else}
											<span>{formatValue(row.entry.new)}</span>
										{/if}
									{/if}
									{#if row.entry.clipped}
										<StatusChip tone="neutral">{$t('drafts.changes.cut')}</StatusChip>
									{/if}
								</td>
							</tr>
						{/each}
					</tbody>
				{/each}
			</table>
		</div>
		{#if changes.entries.some((entry) => entry.clipped)}
			<p class="sub">{$t('drafts.changes.cutNote')}</p>
		{/if}
	{/if}

	{#if changes.truncated}
		<p class="sub" data-testid="draft-changes-truncated">{$t('drafts.changes.truncated')}</p>
	{/if}
</section>

<style>
	h2 {
		margin: 0 0 var(--rf-space-3);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
	}
	.sub {
		margin: var(--rf-space-3) 0 0;
		font-size: var(--rf-size-secondary);
		color: var(--rf-text-secondary);
	}
	.counts {
		margin: var(--rf-space-3) 0;
		font-size: var(--rf-size-secondary);
		font-variant-numeric: tabular-nums;
	}
	.scroll {
		overflow-x: auto;
	}
	.scroll:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: 2px;
	}
	.diff {
		width: 100%;
		border-collapse: collapse;
		font-size: var(--rf-size-secondary);
	}
	.diff th,
	.diff td {
		padding: var(--rf-space-3) var(--rf-space-4);
		text-align: start;
		border-bottom: 1px solid var(--rf-border);
		vertical-align: top;
	}
	.head th {
		background: var(--rf-surface);
		font-weight: var(--rf-weight-semibold);
	}
	.value {
		max-width: 28ch;
		overflow-wrap: anywhere;
		white-space: pre-wrap;
	}
	.hidden {
		color: var(--rf-text-secondary);
	}
</style>
