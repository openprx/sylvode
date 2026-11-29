<svelte:options runes />

<script lang="ts" generics="T extends {id:string}">
	import type { Snippet } from 'svelte';
	import { windowRows } from './page-state';
	let {
		items,
		label,
		row,
		rowHeight = 48
	}: { items: T[]; label: string; row: Snippet<[T]>; rowHeight?: number } = $props();
	let scrolled = $state(0),
		height = $state(320);
	const range = $derived(windowRows(items.length, scrolled, height, rowHeight));
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users scroll the virtual window with Page Up and Page Down.) -->
<div
	class="viewport"
	role="region"
	aria-label={label}
	tabindex="0"
	bind:clientHeight={height}
	onscroll={(e) => (scrolled = e.currentTarget.scrollTop)}
>
	<ul
		style:padding-top={range.first * rowHeight + 'px'}
		style:padding-bottom={(items.length - range.end) * rowHeight + 'px'}
	>
		{#each items.slice(range.first, range.end) as item, index (item.id)}
			<li
				aria-setsize={items.length}
				aria-posinset={range.first + index + 1}
				style:height={rowHeight + 'px'}
			>
				{@render row(item)}
			</li>
		{/each}
	</ul>
</div>

<style>
	.viewport {
		max-height: 22rem;
		overflow: auto;
		overscroll-behavior: contain;
	}
	li {
		display: flex;
		align-items: center;
		gap: var(--rf-space-2);
		padding-inline: var(--rf-space-2);
		border-bottom: 1px solid var(--rf-line);
		min-width: 0;
	}
</style>
