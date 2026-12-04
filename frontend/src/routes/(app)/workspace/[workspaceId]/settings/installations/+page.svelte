<svelte:options runes />

<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { t } from 'svelte-i18n';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import Store from '@lucide/svelte/icons/store';
	import InstallationsPage from '#lib/market/InstallationsPage.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const marketHref = $derived(resolve('/(app)/workspace/[workspaceId]/market', { workspaceId }));
</script>

<div class="installations-shell" data-testid="workspace-installations-page">
	<div class="market-bridge" data-testid="installations-market-bridge">
		<div class="bridge-lead">
			<span class="bridge-icon" aria-hidden="true">
				<Store size={16} strokeWidth={1.75} />
			</span>
			<p class="bridge-text">{$t('uxPluginsNav.installations.bannerText')}</p>
		</div>
		<Button variant="primary" size="sm" onclick={() => void goto(marketHref)}>
			<span>{$t('uxPluginsNav.installations.exploreMarket')}</span>
			<ArrowUpRight size={14} strokeWidth={1.75} aria-hidden="true" />
		</Button>
	</div>

	{#key workspaceId}
		<InstallationsPage {workspaceId} />
	{/key}
</div>

<style>
	.installations-shell {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}
	.market-bridge {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-4);
		margin: var(--rf-space-6) var(--rf-space-6) 0;
		padding: var(--rf-space-4) var(--rf-space-5);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface);
		font-family: var(--rf-font-sans-stack);
	}
	.bridge-lead {
		display: flex;
		align-items: center;
		gap: var(--rf-space-3);
		min-width: 0;
		flex: 1 1 260px;
	}
	.bridge-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface-white);
		color: var(--rf-primary);
		flex-shrink: 0;
	}
	.bridge-text {
		margin: 0;
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
		color: var(--rf-text);
	}
</style>
