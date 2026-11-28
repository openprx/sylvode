<script lang="ts">
	import { t } from 'svelte-i18n';
	import type { Snippet } from 'svelte';
	import StateBlock from './StateBlock.svelte';

	interface Props {
		/** Names the region in the console log, for example "content" or "side panel". */
		region: string;
		children: Snippet;
	}

	let { region, children }: Props = $props();

	// A throw while rendering the region stops at this boundary; the rest of the app stays usable.
	function report(error: unknown) {
		console.error(`region "${region}" failed to render`, error);
	}
</script>

<svelte:boundary onerror={report}>
	{@render children()}
	<!-- eslint-disable-next-line @typescript-eslint/no-unused-vars -- the boundary passes the error first -->
	{#snippet failed(_error, reset)}
		<StateBlock
			kind="loadFailed"
			title={$t('ui.regionBoundary.title')}
			message={$t('ui.regionBoundary.body')}
			action={{ run: reset }}
			data-testid="region-error"
		/>
	{/snippet}
</svelte:boundary>
