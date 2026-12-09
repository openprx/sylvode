<svelte:options runes />

<script lang="ts">
	import { tick } from 'svelte';
	import { t } from 'svelte-i18n';
	import Search from '@lucide/svelte/icons/search';
	import ListTree from '@lucide/svelte/icons/list-tree';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import Plus from '@lucide/svelte/icons/plus';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import Share2 from '@lucide/svelte/icons/share-2';
	import Download from '@lucide/svelte/icons/download';
	import type { FlowObjectView } from '#lib/api/flow.js';
	import type { SyncState } from '#lib/flow/types.js';
	import Dialog from '#lib/ui/dialog/Dialog.svelte';
	import Menu from '#lib/ui/menu/Menu.svelte';
	import MenuItem from '#lib/ui/menu/MenuItem.svelte';
	import MenuSeparator from '#lib/ui/menu/MenuSeparator.svelte';
	import FlowSyncIndicator from './FlowSyncIndicator.svelte';
	import FlowContextPanel from './FlowContextPanel.svelte';
	import type { FlowCanvasTools } from './flow-page-tools.js';
	let {
		object,
		permittedActions = null,
		activeTool = $bindable(null),
		syncState,
		pending = 0,
		canvasTools = null,
		onManageSharedBlocks
	}: {
		object: FlowObjectView;
		syncState?: SyncState;
		pending?: number;
		/** Add content, find and outline of the open canvas; absent while no canvas is mounted. */
		canvasTools?: FlowCanvasTools | null;
		onManageSharedBlocks?: () => void;
		permittedActions?: readonly string[] | null;
		activeTool?: 'info' | 'comments' | 'relations' | 'history' | null;
	} = $props();
	/** Below this width add content, find, outline and comments move into the More menu. */
	const NARROW = 640;
	let innerWidth = $state(1024);
	const narrow = $derived(innerWidth < NARROW);
	let shareOpen = $state(false);
	let moreOpen = $state(false);
	let moreButton = $state<HTMLButtonElement | null>(null);
	let toolbarEl = $state<HTMLElement | null>(null);
	let findButtonEl = $state<HTMLButtonElement | null>(null);
	let outlineButtonEl = $state<HTMLButtonElement | null>(null);
	const MORE_TOOLS = [
		{ id: 'info', labelKey: 'flow.panel.tabs.info' },
		{ id: 'history', labelKey: 'flow.panel.tabs.history' },
		{ id: 'relations', labelKey: 'flow.panel.tabs.relations' }
	] as const;
	const button =
		'inline-flex min-h-10 items-center gap-1.5 rounded-control px-3 text-support text-fg-muted hover:bg-surface aria-expanded:bg-surface aria-expanded:text-fg aria-pressed:bg-selected aria-pressed:text-fg disabled:text-fg-muted disabled:hover:bg-transparent';

	function toggleComments() {
		activeTool = activeTool === 'comments' ? null : 'comments';
	}
	async function openExport() {
		activeTool = 'info';
		await tick();
		requestAnimationFrame(() => {
			document
				.querySelector('[data-testid="flow-panel-export"]')
				?.scrollIntoView({ behavior: 'smooth', block: 'start' });
		});
	}
	/** Keeps toolbar and find/outline buttons registered whenever canvasTools resolves or changes. */
	$effect(() => {
		const tools = canvasTools;
		const node = toolbarEl;
		if (!tools || !node) return;
		tools.setToolbar(node);
		return () => tools.setToolbar(null);
	});
	$effect(() => {
		const tools = canvasTools;
		const node = findButtonEl;
		if (!tools || !node) return;
		tools.setButton('find', node);
		return () => tools.setButton('find', null);
	});
	$effect(() => {
		const tools = canvasTools;
		const node = outlineButtonEl;
		if (!tools || !node) return;
		tools.setButton('outline', node);
		return () => tools.setButton('outline', null);
	});
</script>

<svelte:window bind:innerWidth />

<div
	class="flow-page-toolbar flow-page-measure flex shrink-0 flex-wrap items-center justify-end gap-1 border-b border-line bg-canvas py-1"
	data-testid="flow-page-tools"
	bind:this={toolbarEl}
>
	{#if syncState}<FlowSyncIndicator state={syncState} {pending} />{/if}
	{#if canvasTools && !narrow}
		{#if canvasTools.canAdd}
			<button
				type="button"
				class={button}
				data-testid="flow-add-content"
				disabled={canvasTools.recoveringEdits}
				aria-haspopup="listbox"
				aria-expanded={canvasTools.addOpen}
				onclick={(event) => {
					const anchor = event.currentTarget;
					if (anchor instanceof HTMLElement) canvasTools?.toggleAdd(anchor);
				}}
			>
				<Plus size={14} aria-hidden="true" />
				{$t(canvasTools.recoveringEdits ? 'flow.canvas.restoringEdits' : 'flow.body.addContent')}
			</button>
		{/if}
		<button
			type="button"
			class={button}
			bind:this={findButtonEl}
			data-testid="flow-page-find"
			disabled={!canvasTools.ready}
			aria-expanded={canvasTools.findOpen}
			aria-controls={canvasTools.findOpen ? `flow-find-${canvasTools.objectId}` : undefined}
			onclick={() => canvasTools?.toggleFind()}
		>
			<Search size={14} aria-hidden="true" />
			{$t('flow.canvas.find.label')}
		</button>
		{#if canvasTools.hasOutline}
			<button
				type="button"
				class={button}
				bind:this={outlineButtonEl}
				data-testid="flow-page-outline"
				aria-expanded={canvasTools.outlineOpen}
				aria-controls={canvasTools.outlineOpen ? `flow-outline-${canvasTools.objectId}` : undefined}
				onclick={() => canvasTools?.toggleOutline()}
			>
				<ListTree size={14} aria-hidden="true" />
				{$t('flow.canvas.outline.label')}
			</button>
		{/if}
	{/if}
	{#if !narrow}
		<button
			type="button"
			class={button}
			aria-pressed={activeTool === 'comments'}
			data-testid="flow-comments-toggle"
			onclick={toggleComments}
		>
			<MessageSquare size={14} aria-hidden="true" />
			{$t('flow.panel.tabs.comments')}
		</button>
	{/if}
	<button
		type="button"
		class={button}
		data-testid="flow-share-open"
		onclick={() => {
			activeTool = null;
			shareOpen = true;
		}}
	>
		<Share2 size={14} aria-hidden="true" />
		{$t('flow.panel.tabs.share')}
	</button>
	<button
		type="button"
		class={button}
		bind:this={moreButton}
		data-testid="flow-more"
		aria-haspopup="menu"
		aria-expanded={moreOpen}
		onclick={() => (moreOpen = !moreOpen)}
	>
		{$t('flow.layout.more')}
		<Ellipsis size={16} aria-hidden="true" />
	</button>
</div>

<Menu
	open={moreOpen}
	anchor={moreButton}
	onclose={() => (moreOpen = false)}
	label={$t('flow.layout.more')}
	placement="bottom-end"
	testId="flow-more-menu"
>
	{#if narrow}
		{#if canvasTools}
			{#if canvasTools.canAdd}
				<MenuItem
					data-testid="flow-add-content"
					disabled={canvasTools.recoveringEdits}
					onselect={() => {
						if (moreButton) canvasTools?.toggleAdd(moreButton);
					}}
					>{$t(
						canvasTools.recoveringEdits ? 'flow.canvas.restoringEdits' : 'flow.body.addContent'
					)}</MenuItem
				>
			{/if}
			<MenuItem
				data-testid="flow-menu-find"
				disabled={!canvasTools.ready}
				onselect={() => canvasTools?.toggleFind()}>{$t('flow.canvas.find.label')}</MenuItem
			>
			{#if canvasTools.hasOutline}
				<MenuItem data-testid="flow-menu-outline" onselect={() => canvasTools?.toggleOutline()}
					>{$t('flow.canvas.outline.label')}</MenuItem
				>
			{/if}
		{/if}
		<MenuItem
			role="menuitemcheckbox"
			checked={activeTool === 'comments'}
			data-testid="flow-menu-comments"
			onselect={toggleComments}>{$t('flow.panel.tabs.comments')}</MenuItem
		>
		<MenuSeparator />
	{/if}
	{#if onManageSharedBlocks}
		<MenuItem data-testid="flow-manage-shared-blocks" onselect={() => onManageSharedBlocks?.()}
			>{$t('flow.shared.manageSource')}</MenuItem
		>
	{/if}
	{#each MORE_TOOLS as tool (tool.id)}
		<MenuItem data-testid={`flow-open-${tool.id}`} onselect={() => (activeTool = tool.id)}
			>{$t(tool.labelKey)}</MenuItem
		>
	{/each}
	<MenuSeparator />
	<MenuItem data-testid="flow-open-export" onselect={() => void openExport()}>
		<span class="inline-flex items-center gap-2">
			<Download size={14} aria-hidden="true" />
			{$t('uxWork.flow.exportMenu')}
		</span>
	</MenuItem>
</Menu>

<Dialog
	open={shareOpen}
	title={$t('flow.panel.tabs.share')}
	onclose={() => (shareOpen = false)}
	size="wide"
	headless
	testId="flow-share-dialog"
>
	{#if shareOpen}<FlowContextPanel
			{object}
			{permittedActions}
			selectedTool="share"
			inDialog
			onclose={() => (shareOpen = false)}
		/>{/if}
</Dialog>
