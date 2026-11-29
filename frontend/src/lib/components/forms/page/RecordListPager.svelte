<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import ChevronLeft from '@lucide/svelte/icons/chevron-left';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import ChevronsLeft from '@lucide/svelte/icons/chevrons-left';
	import ChevronsRight from '@lucide/svelte/icons/chevrons-right';
	import { LIST_PAGE_SIZES } from '#lib/forms/view-arrangement.js';

	interface Props {
		page: number;
		pageCount: number;
		pageSize: number;
		total: number;
		loading?: boolean;
		onpage: (page: number) => void;
		onpagesize: (size: number) => void;
	}

	let { page, pageCount, pageSize, total, loading = false, onpage, onpagesize }: Props = $props();

	let jumpText = $state('');
	let jumpHint = $state('');

	const items = $derived(pageItems(page, pageCount));

	function pageItems(current: number, count: number): Array<number | 'gap'> {
		if (count <= 7) return Array.from({ length: count }, (_, index) => index + 1);
		const list: Array<number | 'gap'> = [1];
		const start = Math.max(2, current - 1);
		const end = Math.min(count - 1, current + 1);
		if (start > 2) list.push('gap');
		for (let index = start; index <= end; index += 1) list.push(index);
		if (end < count - 1) list.push('gap');
		list.push(count);
		return list;
	}

	function go(next: number) {
		if (loading) return;
		const clamped = Math.min(Math.max(Math.trunc(next), 1), pageCount);
		if (clamped !== page) onpage(clamped);
	}

	function jump(event: KeyboardEvent) {
		if (event.key !== 'Enter') return;
		event.preventDefault();
		const text = jumpText.trim();
		if (!/^\d+$/.test(text)) {
			jumpHint = $t('forms.jumpInvalid', { values: { count: pageCount } });
			return;
		}
		const requested = Number(text);
		const clamped = Math.min(Math.max(requested, 1), pageCount);
		if (requested !== clamped) {
			jumpHint = $t('forms.jumpInvalid', { values: { count: pageCount } });
		} else {
			jumpHint = '';
		}
		jumpText = String(clamped);
		go(clamped);
	}
</script>

<nav
	class="flex flex-col gap-3 border-t border-line px-4 py-3 text-support sm:flex-row sm:items-center sm:justify-between"
	aria-label={$t('forms.paginationLabel')}
	data-record-pagination
>
	<p class="text-fg-muted" data-record-total>
		{$t('forms.totalRecords', { values: { count: total } })}
	</p>
	<div class="flex flex-wrap items-center gap-1.5">
		<label class="inline-flex items-center gap-1.5 text-meta text-fg-muted">
			<span>{$t('forms.pageSize')}</span>
			<select
				class="h-8 rounded-control border border-input bg-field px-2 text-meta text-fg"
				aria-label={$t('forms.pageSize')}
				data-record-page-size
				disabled={loading}
				value={pageSize}
				onchange={(event) => {
					const size = Number((event.currentTarget as HTMLSelectElement).value);
					if (size !== pageSize) onpagesize(size);
				}}
			>
				{#each LIST_PAGE_SIZES as size (size)}
					<option value={size}>{size}</option>
				{/each}
			</select>
		</label>

		<button
			type="button"
			class="inline-flex h-8 items-center gap-1 rounded-control border border-input px-2 text-meta font-medium text-fg hover:bg-surface disabled:text-fg-muted"
			aria-label={$t('forms.firstPage')}
			disabled={loading || page <= 1}
			onclick={() => go(1)}
			data-record-page-first
		>
			<ChevronsLeft class="h-4 w-4 rtl:-scale-x-100" aria-hidden="true" />
		</button>
		<button
			type="button"
			class="inline-flex h-8 items-center gap-1 rounded-control border border-input px-2 text-meta font-medium text-fg hover:bg-surface disabled:text-fg-muted"
			aria-label={$t('forms.previousPage')}
			disabled={loading || page <= 1}
			onclick={() => go(page - 1)}
			data-record-page-prev
		>
			<ChevronLeft class="h-4 w-4 rtl:-scale-x-100" aria-hidden="true" />
		</button>

		{#each items as item, index (item === 'gap' ? `gap-${index}` : item)}
			{#if item === 'gap'}
				<span class="px-1 text-fg-muted" aria-hidden="true">…</span>
			{:else}
				<button
					type="button"
					class="inline-flex h-8 min-w-8 items-center justify-center rounded-control px-2 text-meta font-medium {item ===
					page
						? 'bg-surface text-fg'
						: 'text-fg hover:bg-surface'}"
					aria-label={$t('forms.recordPageNumber', { values: { page: item } })}
					aria-current={item === page ? 'page' : undefined}
					disabled={loading}
					onclick={() => go(item)}
					data-record-page={item}
				>
					{item}
				</button>
			{/if}
		{/each}

		<button
			type="button"
			class="inline-flex h-8 items-center gap-1 rounded-control border border-input px-2 text-meta font-medium text-fg hover:bg-surface disabled:text-fg-muted"
			aria-label={$t('forms.nextPage')}
			disabled={loading || page >= pageCount}
			onclick={() => go(page + 1)}
			data-record-page-next
		>
			<ChevronRight class="h-4 w-4 rtl:-scale-x-100" aria-hidden="true" />
		</button>
		<button
			type="button"
			class="inline-flex h-8 items-center gap-1 rounded-control border border-input px-2 text-meta font-medium text-fg hover:bg-surface disabled:text-fg-muted"
			aria-label={$t('forms.lastPage')}
			disabled={loading || page >= pageCount}
			onclick={() => go(pageCount)}
			data-record-page-last
		>
			<ChevronsRight class="h-4 w-4 rtl:-scale-x-100" aria-hidden="true" />
		</button>

		<label class="inline-flex items-center gap-1.5 text-meta text-fg-muted">
			<span>{$t('forms.jumpTo')}</span>
			<input
				class="h-8 w-14 rounded-control border border-input bg-field px-2 text-center text-meta text-fg"
				inputmode="numeric"
				aria-label={$t('forms.jumpTo')}
				aria-invalid={jumpHint ? 'true' : undefined}
				aria-describedby={jumpHint ? 'record-page-jump-hint' : undefined}
				data-record-page-jump
				disabled={loading}
				bind:value={jumpText}
				onkeydown={jump}
			/>
			<span>{$t('forms.jumpPageSuffix')}</span>
		</label>
	</div>
	{#if jumpHint}
		<p id="record-page-jump-hint" class="text-meta text-danger" data-record-page-jump-hint>
			{jumpHint}
		</p>
	{/if}
</nav>
