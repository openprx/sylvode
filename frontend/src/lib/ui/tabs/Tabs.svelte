<script lang="ts" generics="V extends string = string">
	import type { Snippet } from 'svelte';
	import { roving } from '../foundations/roving';
	import '../foundations/visually-hidden.css';
	import { uid } from '../foundations/ids';
	import { tabStopIndex, type SegmentOption } from '../segmented/segmented-state';

	interface Props {
		tabs: SegmentOption<V>[];
		value: V | null;
		onchange?: (value: V) => void;
		/** Accessible name of the tab list. */
		label: string;
		/** Gives the selected tab's content; it becomes the `tabpanel` labelled by the tab. */
		children?: Snippet<[V]>;
		id?: string;
	}

	let { tabs, value = $bindable(null), onchange, label, children, id: given }: Props = $props();

	const ownId = uid('tabs');
	const id = $derived(given ?? ownId);

	const tabStop = $derived(tabStopIndex(tabs, value));
	const tabId = (v: string) => `${id}-tab-${v}`;
	const panelId = $derived(`${id}-panel`);

	function choose(tab: SegmentOption<V>) {
		if (tab.disabled || tab.value === value) return;
		value = tab.value;
		onchange?.(tab.value);
	}

	// A selected tab inside a scrolled list stays in view.
	function reveal(node: HTMLElement, selected: boolean) {
		const show = (on: boolean) =>
			on && node.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
		show(selected);
		return { update: show };
	}
</script>

<div class="ui-tabs" data-ui="tabs">
	<!-- One tab stop; arrow keys move focus and selection together (automatic activation). -->
	<div
		{id}
		role="tablist"
		aria-label={label}
		aria-orientation="horizontal"
		class="list"
		use:roving={{
			selector: '[role="tab"]',
			orientation: 'horizontal',
			onmove: (el) => el.click()
		}}
	>
		{#each tabs as tab, index (tab.value)}
			<button
				type="button"
				role="tab"
				id={tabId(tab.value)}
				class="tab"
				aria-selected={tab.value === value}
				aria-controls={children ? panelId : undefined}
				aria-disabled={tab.disabled || undefined}
				title={tab.disabled ? tab.disabledReason : undefined}
				tabindex={index === tabStop ? 0 : -1}
				data-value={tab.value}
				use:reveal={tab.value === value}
				onclick={() => choose(tab)}
			>
				<span class="text">{tab.label}</span>
				{#if tab.disabled && tab.disabledReason}<span class="ui-sr-only">{tab.disabledReason}</span
					>{/if}
			</button>
		{/each}
	</div>
	{#if children && value !== null}
		<div id={panelId} role="tabpanel" aria-labelledby={tabId(value)} tabindex="-1" class="panel">
			{@render children(value)}
		</div>
	{/if}
</div>

<style>
	.ui-tabs {
		min-width: 0;
		font-family: var(--rf-font-sans-stack);
	}
	/* The list scrolls sideways when the tabs outgrow a phone; labels are never cut. */
	.list {
		display: flex;
		gap: var(--rf-space-6);
		overflow-x: auto;
		scrollbar-width: none;
		border-bottom: var(--rf-border-width) solid var(--rf-line);
	}
	.list::-webkit-scrollbar {
		display: none;
	}
	.tab {
		flex: none;
		box-sizing: border-box;
		min-height: var(--rf-control-height);
		margin-bottom: calc(var(--rf-border-width) * -1);
		padding: 0 var(--rf-space-1);
		border: 0;
		border-bottom: 2px solid transparent;
		background: transparent;
		color: var(--rf-secondary);
		font: inherit;
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
		cursor: pointer;
	}
	.tab[aria-selected='true'] {
		border-bottom-color: var(--rf-text);
		color: var(--rf-text);
		font-weight: var(--rf-weight-semibold);
	}
	.tab:hover:not([aria-selected='true']):not([aria-disabled='true']) {
		color: var(--rf-text);
	}
	.tab:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: -2px;
		border-radius: var(--rf-radius-xs);
	}
	.tab[aria-disabled='true'] {
		cursor: not-allowed;
		opacity: var(--rf-disabled-opacity);
	}
	.panel {
		padding-top: var(--rf-space-6);
	}
	.panel:focus-visible {
		outline: none;
	}
	@media (pointer: coarse) {
		.tab {
			min-height: var(--rf-touch-target);
		}
	}
</style>
