<script lang="ts">
	import { t } from 'svelte-i18n';
	import TipBar from '../tip-bar/TipBar.svelte';
	import type { DialogFeedbackTone } from '../foundations/dialog-feedback';

	interface Props {
		message: string;
		tone?: DialogFeedbackTone;
		ondismiss: () => void;
	}

	let { message, tone = 'danger', ondismiss }: Props = $props();

	let node = $state<HTMLElement | null>(null);

	// A long body scrolls inside the dialog; bring a new message into view.
	$effect(() => {
		void message;
		node?.scrollIntoView?.({ block: 'nearest' });
	});
</script>

<div bind:this={node} data-ui="dialog-feedback">
	<TipBar {tone} action={{ label: $t('ui.dialog.dismiss'), run: ondismiss }}>{message}</TipBar>
</div>
