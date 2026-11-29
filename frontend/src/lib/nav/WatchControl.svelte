<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { untrack } from 'svelte';
	import { GripVertical, Eye, EyeOff, Ellipsis } from '@lucide/svelte';
	import Popover from '#lib/ui/popover/Popover.svelte';
	import {
		useWatchList,
		sameWatch,
		startWatchDrag,
		watchDrag,
		type WatchTarget
	} from './watching.svelte';
	let {
		ws,
		kind,
		id,
		title,
		header = false,
		seenUntil,
		entry = false
	}: WatchTarget & { ws: string; title: string; entry?: boolean } & (
			| { header: true; seenUntil: string | undefined }
			| { header?: false; seenUntil?: never }
		) = $props();
	const list = useWatchList(() => ws);
	$effect(() => list.connect());
	const watched = $derived(list()?.entries.find((e) => sameWatch(e, { kind, id })));
	const action = $derived($t(watched || entry ? 'nav.watch.stop' : 'nav.watch.add'));
	const label = $derived(header ? action : $t('nav.watch.actions', { values: { title } }));
	let anchor = $state<HTMLButtonElement | null>(null);
	let open = $state(false);
	function toggle() {
		open = false;
		const current = list();
		if (!current) return;
		if (watched || entry) void current.remove({ kind, id });
		else void current.add({ kind, id });
	}
	$effect(() => {
		const current = list();
		if (!header || !current) return;
		const target = { kind, id };
		// Freeze what this header displayed on opening, even if list recovery takes several reads.
		const cutoff = untrack(() => seenUntil);
		if (!cutoff) return;
		let seen = false;
		let pending = $state(false);
		let attemptedFocus = -1;
		$effect(() => {
			const focus = current.focusRevision;
			if (seen || pending || attemptedFocus === focus || !current.ready) return;
			if (!current.entries.some((e) => e.accessible !== false && sameWatch(e, target))) return;
			attemptedFocus = focus;
			pending = true;
			untrack(() => {
				void current.seen(target, cutoff).then((confirmed) => {
					seen = confirmed;
					pending = false;
				});
			});
		});
	});
</script>

<button
	type="button"
	bind:this={anchor}
	class="inline-flex min-h-8 shrink-0 items-center gap-1 rounded-control px-1.5 text-support text-fg-muted hover:bg-surface hover:text-fg"
	class:grip={!entry && watched?.accessible !== false}
	draggable={!entry && watched?.accessible !== false}
	ondragstart={(e) => {
		if (!entry && watched?.accessible !== false) startWatchDrag(e, ws, { kind, id }, title);
	}}
	ondragend={() => (watchDrag.item = null)}
	aria-label={label}
	aria-expanded={header ? undefined : open}
	aria-pressed={header ? !!watched : undefined}
	aria-haspopup={header ? undefined : 'dialog'}
	title={entry ? label : `${label} · ${$t('nav.watch.dragHelp')}`}
	onclick={(e) => {
		e.stopPropagation();
		if (header) toggle();
		else open = !open;
	}}
>
	{#if entry}<Ellipsis size={16} />{:else}<GripVertical size={16} />{/if}
	{#if header}{action}{/if}
</button>
<Popover
	{open}
	{anchor}
	onclose={() => (open = false)}
	label={$t('nav.watch.actions', { values: { title } })}
	width={200}
	padding="menu"
>
	<button
		type="button"
		class="flex w-full items-center gap-2 rounded-control p-2 text-left text-label hover:bg-surface"
		onclick={toggle}
	>
		{#if watched || entry}<EyeOff size={16} />{:else}<Eye size={16} />{/if}{action}
	</button>
</Popover>

<style>
	.grip {
		cursor: grab;
	}
	.grip:active {
		cursor: grabbing;
	}
	@media (hover: hover) {
		.grip :global(svg) {
			opacity: 0.55;
		}
		:global(tr:hover) .grip,
		.grip:hover,
		.grip:focus-visible {
			background: var(--rf-hover-nav);
			color: var(--rf-text);
		}
		:global(tr:hover) .grip :global(svg),
		.grip:hover :global(svg),
		.grip:focus-visible :global(svg) {
			opacity: 1;
		}
	}
</style>
