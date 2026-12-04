<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import ArrowRight from '@lucide/svelte/icons/arrow-right';
	import { goto } from '$app/navigation';
	import ProjectSettingsShell from '#lib/project/settings/ProjectSettingsShell.svelte';
	import Tabs from '#lib/ui/tabs/Tabs.svelte';
	import RulesSection from './RulesSection.svelte';
	import SourcesSection from './SourcesSection.svelte';

	type AlertTab = 'sources' | 'rules';

	interface Props {
		workspaceId: string;
		projectId: string;
		activeTab: AlertTab;
	}
	let { workspaceId, projectId, activeTab }: Props = $props();

	const tabs = $derived([
		{ value: 'sources' as AlertTab, label: $t('inbound.sources.title') },
		{ value: 'rules' as AlertTab, label: $t('inbound.rules.title') }
	]);

	function switchTab(next: AlertTab) {
		if (next === activeTab) return;
		const segment = next === 'sources' ? 'inbound-sources' : 'alert-rules';
		const target = `/workspace/${encodeURIComponent(workspaceId)}/projects/${encodeURIComponent(projectId)}/settings/${segment}`;
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- project-relative settings link built like nav entries
		void goto(target);
	}
</script>

<ProjectSettingsShell
	title={$t('inbound.hub.title')}
	description={$t('inbound.hub.description')}
	testId="alerts-hub"
>
	<ol class="flow" aria-label={$t('inbound.hub.title')}>
		<li class="step-item">
			<button
				type="button"
				class="step interactive"
				class:current={activeTab === 'sources'}
				onclick={() => switchTab('sources')}
			>
				<span class="step-num">1</span>
				<span class="step-copy">
					<strong>{$t('inbound.hub.step1Title')}</strong>
					<span>{$t('inbound.hub.step1Body')}</span>
				</span>
			</button>
		</li>
		<li class="arrow" aria-hidden="true">
			<ArrowRight size={15} strokeWidth={1.75} />
		</li>
		<li class="step-item">
			<button
				type="button"
				class="step interactive"
				class:current={activeTab === 'rules'}
				onclick={() => switchTab('rules')}
			>
				<span class="step-num">2</span>
				<span class="step-copy">
					<strong>{$t('inbound.hub.step2Title')}</strong>
					<span>{$t('inbound.hub.step2Body')}</span>
				</span>
			</button>
		</li>
		<li class="arrow" aria-hidden="true">
			<ArrowRight size={15} strokeWidth={1.75} />
		</li>
		<li class="step-item">
			<div class="step">
				<span class="step-num">3</span>
				<span class="step-copy">
					<strong>{$t('inbound.hub.step3Title')}</strong>
					<span>{$t('inbound.hub.step3Body')}</span>
				</span>
			</div>
		</li>
	</ol>

	<Tabs {tabs} value={activeTab} onchange={switchTab} label={$t('inbound.hub.tabsLabel')}>
		{#snippet children(tab)}
			{#if tab === 'sources'}
				<SourcesSection {workspaceId} {projectId} embedded />
			{:else}
				<RulesSection {workspaceId} {projectId} embedded />
			{/if}
		{/snippet}
	</Tabs>
</ProjectSettingsShell>

<style>
	.flow {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr) auto minmax(0, 1fr);
		align-items: stretch;
		gap: var(--rf-space-3);
		list-style: none;
		margin: 0;
		padding: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.step-item {
		display: flex;
		min-width: 0;
	}
	.step {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-3);
		width: 100%;
		padding: var(--rf-space-4);
		border: 0;
		border-radius: var(--rf-radius-sm);
		background: transparent;
		text-align: start;
		font: inherit;
		min-width: 0;
	}
	.step.interactive {
		cursor: pointer;
		transition: background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.step.interactive:hover:not(.current) {
		background: var(--rf-bg);
	}
	.step.current {
		background: var(--rf-surface);
	}
	.step-num {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 24px;
		height: 24px;
		border-radius: var(--rf-radius-full);
		background: var(--rf-surface);
		border: var(--rf-border-width) solid var(--rf-line-strong);
		color: var(--rf-text);
		font-size: var(--rf-size-meta);
		font-weight: var(--rf-weight-semibold);
		flex-shrink: 0;
		margin-top: 1px;
	}
	.step.current .step-num {
		background: var(--rf-primary);
		border-color: var(--rf-primary);
		color: var(--rf-on-primary);
	}
	.step-copy {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.step-copy strong {
		font-size: var(--rf-size-button);
		line-height: var(--rf-leading-button);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.step-copy span {
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-secondary);
		color: var(--rf-secondary);
	}
	.arrow {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		color: var(--rf-control);
	}
	@media (max-width: 720px) {
		.flow {
			grid-template-columns: minmax(0, 1fr);
		}
		.arrow {
			display: none;
		}
	}
</style>
