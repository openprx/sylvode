<svelte:options runes />

<script lang="ts">
	import type { Snippet } from 'svelte';
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';

	interface Props {
		title: string;
		description?: string;
		testId?: string;
		actions?: Snippet;
		children: Snippet;
	}

	let { title, description, testId, actions, children }: Props = $props();
</script>

<div class="project-settings-shell" data-testid={testId}>
	<PageHeader {title} {description} flush>
		{#if actions}
			{@render actions()}
		{/if}
	</PageHeader>
	<div class="shell-body">
		{@render children()}
	</div>
</div>

<style>
	.project-settings-shell {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-7);
		width: 100%;
		max-width: 920px;
		min-width: 0;
	}
	.project-settings-shell :global(.ui-page-header.v-standard) {
		height: auto;
		min-height: 76px;
		padding-top: var(--rf-space-2);
		padding-bottom: var(--rf-space-6);
		align-items: flex-start;
	}
	.project-settings-shell :global(.ui-page-header .lead) {
		gap: var(--rf-space-2);
	}
	.project-settings-shell :global(.ui-page-header .actions) {
		padding-top: var(--rf-space-1);
	}
	.shell-body {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-6);
		min-width: 0;
	}
</style>
