<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { t } from 'svelte-i18n';
	import { apiClient } from '#lib/api/client.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import { routeErrorKind } from './route-error.js';

	interface Props {
		status: number;
	}

	let { status }: Props = $props();

	const kind = $derived(routeErrorKind(status));

	// Home is the workspace list for a signed-in user and the sign-in page otherwise.
	function goHome() {
		void goto(apiClient.getToken() ? resolve('/(app)/workspace') : resolve('/(auth)/auth/login'));
	}

	function retry() {
		location.reload();
	}
</script>

<div class="mx-auto max-w-xl py-8" data-testid="route-error">
	<!-- The server's own message is English and technical; the page shows translated wording only. -->
	{#if kind === 'notFound'}
		<StateBlock
			kind="notFound"
			headingLevel={1}
			object={$t('errorPage.object')}
			message={$t('errorPage.notFoundBody')}
			action={{ label: $t('errorPage.home'), run: goHome, primary: true }}
			data-testid="route-error-not-found"
		/>
	{:else if kind === 'forbidden'}
		<StateBlock
			kind="forbidden"
			headingLevel={1}
			action={{ label: $t('errorPage.home'), run: goHome }}
			data-testid="route-error-forbidden"
		/>
	{:else}
		<StateBlock
			kind="loadFailed"
			headingLevel={1}
			title={$t('errorPage.title.failed')}
			message={$t('errorPage.failedBody')}
			action={{ run: retry, primary: true }}
			data-testid="route-error-failed"
		/>
		<p class="mt-2 text-center">
			<button
				type="button"
				class="text-label text-fg-muted underline hover:text-fg"
				onclick={goHome}
			>
				{$t('errorPage.home')}
			</button>
		</p>
	{/if}
</div>
