<script lang="ts">
	import type { Component } from 'svelte';

	interface Props {
		label: string;
		value: string | number;
		sub?: string;
		tone?: 'neutral' | 'accent' | 'success' | 'warning' | 'danger';
		href?: string;
		active?: boolean;
		onclick?: () => void;
		icon?: Component<{ class?: string; 'aria-hidden'?: boolean }>;
	}

	let {
		label,
		value,
		sub,
		tone = 'neutral',
		href,
		active = false,
		onclick,
		icon: Icon
	}: Props = $props();

	const toneClasses = $derived.by(() => {
		switch (tone) {
			case 'accent':
				return 'border-line hover:border-line-strong text-fg';
			case 'success':
				return 'border-line hover:border-line-strong text-success';
			case 'warning':
				return 'border-warning/30 bg-warning-soft/30 hover:border-warning/60 text-warning';
			case 'danger':
				return 'border-danger/30 bg-danger-soft/30 hover:border-danger/60 text-danger';
			default:
				return 'border-line hover:border-line-strong text-fg';
		}
	});

	const baseClasses = $derived(
		`group flex flex-col justify-between gap-2 rounded-card border bg-raised p-4 text-left motion-safe:transition-all ${toneClasses} ${
			active ? 'ring-2 ring-focus border-fg' : ''
		} ${href || onclick ? 'cursor-pointer hover:bg-surface' : ''}`
	);
</script>

{#snippet inner()}
	<div class="flex items-center justify-between gap-2">
		<span class="truncate text-meta font-medium text-fg-muted">{label}</span>
		{#if Icon}
			<Icon class="h-4 w-4 shrink-0 text-fg-muted" aria-hidden={true} />
		{/if}
	</div>
	<div class="flex items-baseline gap-2">
		<span class="text-title font-semibold tracking-tight">{value}</span>
		{#if sub}
			<span class="truncate text-meta text-fg-muted">{sub}</span>
		{/if}
	</div>
{/snippet}

{#if href}
	<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- caller passes resolved in-app path -->
	<a {href} class={baseClasses}>
		{@render inner()}
	</a>
{:else if onclick}
	<button type="button" {onclick} class={baseClasses}>
		{@render inner()}
	</button>
{:else}
	<div class={baseClasses}>
		{@render inner()}
	</div>
{/if}
