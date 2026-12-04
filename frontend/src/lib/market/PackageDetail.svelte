<svelte:options runes />

<script lang="ts">
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import Button from '#lib/ui/button/Button.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import type { PackageDetail, Risk } from './api';
	import { describeCapability } from './capability-labels';
	import { shortHash } from './index-logic';
	import { pickText, riskTone } from './logic';
	import {
		describeSiteBinding,
		describeSlot,
		scenarioBadges,
		scenarioSourceFromDetail
	} from './scenario-meta';

	/**
	 * The detail of one package: friendly title, scenario effects, manifest contents, site bindings,
	 * optional project workflow/labels block, and plain-language requested capabilities.
	 */
	let {
		detail,
		canInstall,
		oninstall
	}: { detail: PackageDetail; canInstall: boolean; oninstall: () => void } = $props();

	const lang = $derived($locale ?? 'zh');

	function lookup(prefix: string, value: string): string {
		const key = `${prefix}.${value}`;
		const text = get(t)(key);
		return text === key ? value : text;
	}

	const sep = $derived(lang.startsWith('zh') ? '、' : ', ');
	const badges = $derived(scenarioBadges(scenarioSourceFromDetail(detail), lang));
	const forms = $derived(detail.analysis.forms.map((form) => form.bind));
	const pages = $derived(detail.analysis.pages);
	const actions = $derived(
		detail.analysis.actions.map((action) => pickText(action.label, lang) || action.name)
	);
	const rules = $derived(detail.analysis.rules.map((rule) => rule.name));
	const summary = $derived(pickText(detail.summary, lang));

	const allSlots = $derived(
		[...new Set(detail.analysis.layouts.flatMap((layout) => layout.slots))].map((slotId) =>
			describeSlot(slotId, lang)
		)
	);

	const siteBindings = $derived(
		(detail.manifest?.site_bindings ?? detail.analysis.site_bindings ?? []).map((binding) =>
			describeSiteBinding(binding, lang)
		)
	);

	const projectBlock = $derived(detail.manifest?.project ?? null);
	const hasAnyContent = $derived(
		forms.length > 0 ||
			detail.analysis.layouts.length > 0 ||
			pages.length > 0 ||
			actions.length > 0 ||
			rules.length > 0 ||
			siteBindings.length > 0 ||
			Boolean(projectBlock)
	);
</script>

<div class="space-y-5" data-market-detail={detail.package_key}>
	<div class="mono text-meta text-fg-muted">
		{detail.package_key} · {$t('market.version', { values: { version: detail.version } })} ·
		<span title={detail.digest}>
			{$t('market.privateLib.digestLabel', { values: { hash: shortHash(detail.digest) } })}
		</span>
	</div>

	{#if summary}
		<p class="text-support text-fg">{summary}</p>
	{/if}

	<div class="flex flex-wrap items-center gap-2 text-support text-fg-muted" data-market-trust>
		<StatusChip>{lookup('market.kindOne', detail.kind)}</StatusChip>
		<StatusChip>{lookup('market.tier', detail.tier)}</StatusChip>
		{#each badges as badge (badge.key)}
			<StatusChip tone={badge.tone}>{badge.label}</StatusChip>
		{/each}
		{#if detail.publisher}
			<span class="text-meta"
				>{$t('market.publisher', { values: { name: detail.publisher.id } })}</span
			>
		{/if}
		{#if !detail.custom_code}
			<span class="text-meta">{$t('market.customCodeNo')}</span>
		{/if}
	</div>

	{#if detail.origin}
		<p class="text-support text-fg-muted" data-market-origin>
			{$t('market.index.originLine', {
				values: {
					source: detail.origin.source,
					plugin: detail.origin.plugin_id,
					version: detail.origin.version
				}
			})}
		</p>
	{/if}

	<section
		class="space-y-3 rounded-card border border-line bg-surface p-4"
		data-market-scenario-effects
	>
		<div class="text-label font-semibold text-fg">{$t('market.detail.scenarioEffectsTitle')}</div>

		{#if !hasAnyContent}
			<p class="text-support text-fg-muted">{$t('market.contentsNothing')}</p>
		{:else}
			<ul class="space-y-2 text-support text-fg-muted">
				{#if forms.length}
					<li>
						<span class="font-medium text-fg">{$t('market.detail.formsLabel')}</span>
						{forms.join(sep)}
					</li>
				{/if}

				{#if allSlots.length}
					<li>
						<div class="font-medium text-fg">{$t('market.detail.slotsLabel')}</div>
						<ul class="mt-1 space-y-1 text-meta">
							{#each allSlots as slot (slot.id)}
								<li>
									<span class="font-medium text-fg">{slot.label}</span> — {slot.location}
								</li>
							{/each}
						</ul>
					</li>
				{:else if detail.analysis.layouts.length}
					<li>
						{$t('market.contentsLayouts', {
							values: { list: detail.analysis.layouts.map((l) => l.key).join(sep) }
						})}
					</li>
				{/if}

				{#if actions.length}
					<li>
						<span class="font-medium text-fg">{$t('market.detail.actionsLabel')}</span>
						{actions.join(sep)}
					</li>
				{/if}

				{#if rules.length}
					<li>
						<span class="font-medium text-fg">{$t('market.detail.rulesLabel')}</span>
						{rules.join(sep)}
					</li>
				{/if}
			</ul>
		{/if}
	</section>

	{#if pages.length}
		<div class="text-support text-fg" data-market-site-pages>
			<div class="font-medium">{$t('market.sitePages')}</div>
			<ul class="mt-2 space-y-1.5">
				{#each pages as page (page.route)}
					<li class="flex flex-wrap items-center gap-2" data-market-site-page={page.route}>
						<span class="mono text-fg">{page.route}</span>
						<StatusChip tone={page.audience === 'visitor' ? 'neutral' : 'warning'}>
							{$t(`market.pageAudience.${page.audience}`)}
						</StatusChip>
						<span class="text-fg-muted">
							{pickText(page.nav, lang) || $t('market.pageNoMenu')}
						</span>
					</li>
				{/each}
			</ul>
			<p class="mt-2 text-meta text-fg-muted">{$t('market.sitePagesNote')}</p>
		</div>
	{/if}

	{#if siteBindings.length}
		<div
			class="rounded-card border border-warning bg-surface p-3 text-support"
			data-market-site-bindings
		>
			<div class="font-medium text-fg">{$t('market.detail.siteBindingsTitle')}</div>
			<ul class="mt-1.5 space-y-1 text-meta text-fg-muted">
				{#each siteBindings as binding (binding.bindingKey)}
					<li>
						<span class="font-medium text-fg">{binding.bindingKey}</span>
						({binding.bind})：{binding.exposures.join(' · ')}
					</li>
				{/each}
			</ul>
		</div>
	{/if}

	{#if projectBlock}
		<div
			class="space-y-2 rounded-card border border-line bg-surface p-3 text-support"
			data-market-project-block
		>
			<div class="font-medium text-fg">{$t('market.detail.projectBlockTitle')}</div>
			<p class="text-meta text-fg-muted">{$t('market.detail.projectBlockNote')}</p>
			{#if projectBlock.workflow_states && projectBlock.workflow_states.length > 0}
				<div>
					<div class="mb-1 text-meta font-medium text-fg">
						{$t('market.detail.workflowStatesTitle')}
					</div>
					<div class="flex flex-wrap gap-1.5">
						{#each projectBlock.workflow_states as state (state.key)}
							<StatusChip tone={state.initial ? 'success' : 'neutral'}>
								{pickText(state.name, lang) || state.key}
							</StatusChip>
						{/each}
					</div>
				</div>
			{/if}
			{#if projectBlock.labels && projectBlock.labels.length > 0}
				<div>
					<div class="mb-1 text-meta font-medium text-fg">
						{$t('market.detail.projectLabelsTitle')}
					</div>
					<div class="flex flex-wrap gap-1.5">
						{#each projectBlock.labels as label, idx (idx)}
							<StatusChip>{pickText(label.name, lang)}</StatusChip>
						{/each}
					</div>
				</div>
			{/if}
		</div>
	{/if}

	<div class="text-support text-fg" data-market-requests>
		<div class="font-medium">{$t('market.asksDetail')}</div>
		{#if detail.analysis.requests.length === 0}
			<p class="mt-1 text-fg-muted">{$t('market.asksNothing')}</p>
		{:else}
			<ul class="mt-2 space-y-2">
				{#each detail.analysis.requests as request, index (index)}
					<li class="rounded-card border border-line p-3">
						<div class="text-fg">{describeCapability(request.id, lang)}</div>
						<div class="mt-1 flex flex-wrap items-center gap-2 text-meta text-fg-muted">
							{#if request.risk}
								<StatusChip tone={riskTone(request.risk as Risk)}>
									{$t(`market.risk.${request.risk}`)}
								</StatusChip>
							{/if}
							{#if request.form_hint}
								<span>{$t('market.onForm', { values: { form: request.form_hint } })}</span>
							{/if}
						</div>
					</li>
				{/each}
			</ul>
		{/if}
	</div>

	<div class="flex items-center justify-end gap-3">
		{#if canInstall}
			<Button variant="primary" onclick={oninstall} data-market-install>
				{$t('market.install')}
			</Button>
		{:else}
			<span class="text-meta text-fg-muted" data-market-member-note>
				{$t('market.memberNote')}
			</span>
		{/if}
	</div>
</div>

<style>
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
