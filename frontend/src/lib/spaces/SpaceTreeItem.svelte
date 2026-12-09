<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import Plus from '@lucide/svelte/icons/plus';
	import type { SpaceTreeNode } from './tree.js';
	import { nodeKindDefaultIcon, REGION_OPTION_BY_CODE } from './tree.js';
	import { resolveSpaceIcon } from './icons.js';
	import SpaceTreeItem from './SpaceTreeItem.svelte';

	interface Props {
		node: SpaceTreeNode;
		depth?: number;
		selectedSpaceId: string | null;
		collapsedIds: ReadonlySet<string>;
		onselect: (spaceId: string) => void;
		ontoggle: (spaceId: string) => void;
		onaddchild: (parentId: string) => void;
	}

	let {
		node,
		depth = 0,
		selectedSpaceId,
		collapsedIds,
		onselect,
		ontoggle,
		onaddchild
	}: Props = $props();

	const hasChildren = $derived(node.children.length > 0);
	const isExpanded = $derived(hasChildren && !collapsedIds.has(node.space.id));
	const isSelected = $derived(selectedSpaceId === node.space.id);
	const IconComp = $derived(
		resolveSpaceIcon(node.space.icon || nodeKindDefaultIcon(node.space.node_kind))
	);
	const regionLabel = $derived.by(() => {
		const code = node.space.region_code;
		if (!code || code === 'global') return null;
		const opt = REGION_OPTION_BY_CODE.get(code);
		return opt ? $t(opt.labelKey) : code.toUpperCase();
	});
	const indentPx = $derived(Math.min(depth, 10) * 14);
</script>

<li>
	<div
		class="group flex items-center gap-1 rounded-row px-2 py-1.5 motion-safe:transition-colors {isSelected
			? 'bg-selected text-fg'
			: 'text-fg hover:bg-surface'}"
		style:padding-inline-start={`${indentPx + 8}px`}
		data-testid={`space-tree-row-${node.space.slug}`}
	>
		{#if hasChildren}
			<button
				type="button"
				aria-label={isExpanded ? $t('spaces.collapseAria') : $t('spaces.expandAria')}
				aria-expanded={isExpanded}
				onclick={() => ontoggle(node.space.id)}
				class="flex h-5 w-5 shrink-0 items-center justify-center rounded-control text-fg-muted hover:bg-raised hover:text-fg"
			>
				<ChevronRight
					size={14}
					class="motion-safe:transition-transform {isExpanded ? 'rotate-90' : ''}"
					aria-hidden="true"
				/>
			</button>
		{:else}
			<span class="inline-block h-5 w-5 shrink-0" aria-hidden="true"></span>
		{/if}

		<button
			type="button"
			onclick={() => onselect(node.space.id)}
			class="flex min-w-0 flex-1 items-center gap-2 text-left"
		>
			<IconComp
				size={15}
				class="shrink-0 {isSelected ? 'text-primary' : 'text-fg-muted'}"
				aria-hidden="true"
			/>
			<span
				class="truncate text-label {isSelected ? 'font-semibold text-fg' : 'font-medium text-fg'}"
			>
				{node.space.name}
			</span>
			{#if regionLabel}
				<span class="shrink-0 rounded-control bg-canvas px-1.5 py-0.5 text-caption text-fg-muted">
					{regionLabel}
				</span>
			{/if}
		</button>

		<div class="flex shrink-0 items-center gap-1">
			{#if node.mounts.length > 0}
				<span
					class="rounded-full bg-surface px-1.5 py-0.5 text-caption font-medium text-fg-muted"
					title={$t('spaces.mountCount', { values: { count: node.mounts.length } })}
				>
					{node.mounts.length}
				</span>
			{/if}
			<button
				type="button"
				aria-label={$t('spaces.addChildAria', { values: { name: node.space.name } })}
				title={$t('spaces.addChildAria', { values: { name: node.space.name } })}
				onclick={(event) => {
					event.stopPropagation();
					onaddchild(node.space.id);
				}}
				class="flex h-6 w-6 items-center justify-center rounded-control text-fg-muted opacity-0 motion-safe:transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 hover:bg-raised hover:text-fg focus:opacity-100"
			>
				<Plus size={13} aria-hidden="true" />
			</button>
		</div>
	</div>

	{#if isExpanded}
		<ul class="mt-0.5 space-y-0.5">
			{#each node.children as child (child.space.id)}
				<SpaceTreeItem
					node={child}
					depth={depth + 1}
					{selectedSpaceId}
					{collapsedIds}
					{onselect}
					{ontoggle}
					{onaddchild}
				/>
			{/each}
		</ul>
	{/if}
</li>
