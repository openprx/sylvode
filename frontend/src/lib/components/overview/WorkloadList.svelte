<script lang="ts">
	import { Bot } from '@lucide/svelte';
	import { t } from 'svelte-i18n';
	import type { MemberWorkload } from '#lib/api/overview.js';

	interface Props {
		items: readonly MemberWorkload[];
		emptyText?: string;
	}

	let { items, emptyText }: Props = $props();

	const maxLoad = $derived(
		Math.max(1, ...items.map((item) => item.in_progress + item.todo + item.done))
	);
</script>

{#if items.length === 0}
	<p class="py-6 text-center text-support text-fg-muted">
		{emptyText ?? $t('overview.noWorkload')}
	</p>
{:else}
	<div class="space-y-3">
		{#each items as item (item.user_id)}
			{@const isBot = item.entity_type !== 'human'}
			{@const total = item.in_progress + item.todo + item.done}
			<div class="space-y-1">
				<div class="flex items-center justify-between gap-2 text-meta">
					<div class="flex min-w-0 items-center gap-2">
						<span
							class="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-surface text-caption font-semibold text-fg"
						>
							{#if isBot}
								<Bot class="h-3.5 w-3.5 text-fg-muted" aria-hidden={true} />
							{:else}
								{item.name.charAt(0).toUpperCase()}
							{/if}
						</span>
						<span class="truncate font-medium text-fg">{item.name}</span>
						{#if item.running_tasks > 0}
							<span
								class="inline-flex items-center gap-1 rounded-full bg-warning-soft px-1.5 py-0.5 text-caption font-medium text-warning"
							>
								<span class="h-1.5 w-1.5 rounded-full bg-warning"></span>
								{$t('overview.runningTasks', { values: { count: item.running_tasks } })}
							</span>
						{/if}
					</div>
					<div class="flex shrink-0 items-center gap-2 text-caption text-fg-muted">
						<span>{$t('issue.inProgress')} <strong class="text-fg">{item.in_progress}</strong></span
						>
						<span>{$t('issue.todo')} <strong class="text-fg">{item.todo}</strong></span>
						<span>{$t('issue.done')} <strong class="text-success">{item.done}</strong></span>
					</div>
				</div>
				<div class="flex h-2 w-full overflow-hidden rounded-full bg-surface">
					{#if total > 0}
						{#if item.in_progress > 0}
							<div
								class="h-full bg-warning"
								style:width={`${(item.in_progress / maxLoad) * 100}%`}
							></div>
						{/if}
						{#if item.todo > 0}
							<div
								class="h-full bg-fg-muted/50"
								style:width={`${(item.todo / maxLoad) * 100}%`}
							></div>
						{/if}
						{#if item.done > 0}
							<div class="h-full bg-success" style:width={`${(item.done / maxLoad) * 100}%`}></div>
						{/if}
					{/if}
				</div>
			</div>
		{/each}
	</div>
{/if}
