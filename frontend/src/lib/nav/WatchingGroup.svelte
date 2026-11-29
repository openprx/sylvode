<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { Eye } from '@lucide/svelte';
	import { workflowStateLabel } from '#lib/utils/workflow-state.js';
	import WatchControl from './WatchControl.svelte';
	import { useWatchList, startWatchDrag, watchDrag, type WatchEntry } from './watching.svelte';
	let { ws, onfollow }: { ws: string; onfollow?: () => void } = $props();
	const list = useWatchList(() => ws);
	$effect(() => list.connect());
	let root = $state<HTMLElement>();
	let over = $state<string | null>(null);
	const drag = $derived.by(() => {
		const item = watchDrag.item;
		if (!item || item.ws !== ws) return null;
		const watched = list()?.entries.find((e) => e.kind === item.kind && e.id === item.id);
		return watched?.accessible === false ? null : item;
	});
	const key = (entry: WatchEntry) => entry.kind + ':' + entry.id;
	function location(event: DragEvent) {
		const row =
			event.target instanceof Element
				? event.target.closest<HTMLElement>('[data-watch-key]')
				: null;
		const entries = list()?.entries ?? [];
		const i = entries.findIndex((e) => key(e) === row?.dataset.watchKey);
		if (!row || i < 0) return undefined;
		const rect = row.getBoundingClientRect();
		const first = event.clientY < rect.top + rect.height / 2 ? i : i + 1;
		return entries.slice(first).find((entry) => entry.accessible !== false);
	}
	function dragging(event: DragEvent) {
		if (!drag || !event.dataTransfer) return;
		event.preventDefault();
		event.dataTransfer.dropEffect = drag.entry ? 'move' : 'copy';
		const before = location(event);
		over = before ? key(before) : 'end';
	}
	function drop(event: DragEvent) {
		if (!drag) return;
		event.preventDefault();
		event.stopPropagation();
		if (drag.entry) void list()?.move(drag, location(event));
		else void list()?.add(drag);
		watchDrag.item = null;
		over = null;
	}
	function outside(event: DragEvent) {
		return drag?.entry && event.target instanceof Node && !root?.contains(event.target);
	}
	function dropOutside(event: DragEvent) {
		if (!outside(event) || !drag) return;
		event.preventDefault();
		void list()?.remove(drag);
		watchDrag.item = null;
	}
</script>

<svelte:window
	ondragover={(e) => {
		if (outside(e)) e.preventDefault();
	}}
	ondrop={dropOutside}
	ondragend={() => {
		watchDrag.item = null;
		over = null;
	}}
/>
<section
	bind:this={root}
	aria-label={$t('nav.watch.group')}
	class="group"
	class:dragging={!!drag}
	class:over={!!drag && over !== null}
	ondragover={dragging}
	ondrop={drop}
	ondragleave={(e) => {
		if (!(e.relatedTarget instanceof Node) || !root?.contains(e.relatedTarget)) over = null;
	}}
>
	<h3><Eye size={15} />{$t('nav.watch.group')}</h3>
	{#each list()?.entries ?? [] as item (key(item))}
		{@const label = item.accessible === false ? $t('nav.watch.unavailable') : item.title}
		<div
			role="group"
			aria-label={label}
			class="watch-row"
			data-watch-key={key(item)}
			class:before={!!drag && over === key(item)}
			draggable={item.accessible !== false}
			ondragstart={(e) => {
				if (item.accessible !== false) startWatchDrag(e, ws, item, label, true);
				else e.preventDefault();
			}}
			ondragend={() => (watchDrag.item = null)}
		>
			{#if item.accessible === false}<span class="unavailable">{label}</span>
			{:else}
				<!-- eslint-disable svelte/no-navigation-without-resolve -- scoped URL resolved by the Watching API -->
				<a
					href={item.href}
					data-nav-row
					data-sveltekit-reload={page.url.pathname === item.href}
					onclick={onfollow}
					draggable="false"
				>
					<span class="meta"
						><span>{item.key}</span><span
							>{item.kind === 'work_item'
								? workflowStateLabel({ key: item.state }, (key) => $t(key))
								: item.state === 'active' || item.state === 'archived'
									? $t('nav.watch.' + item.state)
									: item.state}</span
						></span
					>
					<span class="title">{item.title}</span>
					{#if item.updated}<span role="img" class="dot" aria-label={$t('nav.watch.updated')}
						></span>{/if}
				</a>
				<!-- eslint-enable svelte/no-navigation-without-resolve -->
			{/if}
			<WatchControl {ws} kind={item.kind} id={item.id} title={label} entry />
		</div>
	{/each}
	{#if list()?.failed}<button class="hint" onclick={() => void list()?.refresh()}
			>{$t('nav.watch.retry')}</button
		>
	{:else if !list()?.entries.length || drag}<p class="hint" class:before={!!drag && over === 'end'}>
			{drag?.entry ? $t('nav.watch.out') : $t('nav.watch.drop')}
		</p>{/if}
</section>

<style>
	.group {
		margin: var(--rf-space-3) 0;
		padding: var(--rf-space-2);
		border: 1px solid transparent;
		border-radius: var(--radius-control);
	}
	.dragging {
		border: 1px dashed var(--rf-primary);
	}
	.over {
		background: var(--rf-selected);
	}
	h3,
	.meta,
	.watch-row {
		display: flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	h3 {
		padding: var(--rf-space-2);
		font-size: var(--rf-size-secondary);
		font-weight: 600;
		color: var(--rf-secondary);
	}
	.watch-row {
		border-block-start: 2px solid transparent;
	}
	.watch-row:hover {
		background: var(--rf-surface);
	}
	a,
	.unavailable {
		flex: 1;
		min-width: 0;
		padding: var(--rf-space-2);
		position: relative;
		color: var(--rf-text);
	}
	.meta,
	.hint,
	.unavailable {
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
	}
	.meta {
		padding-inline-end: var(--rf-space-2);
	}
	.meta span,
	.title {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.title {
		display: block;
		font-size: var(--rf-size-button);
	}
	.dot {
		position: absolute;
		inset-inline-end: 0;
		top: 50%;
		background: var(--rf-primary);
		width: 7px;
		height: 7px;
		border-radius: 50%;
	}
	.hint {
		padding: var(--rf-space-2);
		border-block-start: 2px solid transparent;
	}
	p.hint {
		margin-top: var(--rf-space-2);
		padding: var(--rf-space-4);
		border: 1px dashed var(--rf-line);
		border-radius: var(--radius-control);
	}
	.dragging p.hint {
		border-color: transparent;
	}
	.before {
		border-block-start-color: var(--rf-primary);
	}
</style>
