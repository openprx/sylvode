<svelte:options runes />

<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { getContext } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import Blocks from '@lucide/svelte/icons/blocks';
	import FileText from '@lucide/svelte/icons/file-text';
	import Globe from '@lucide/svelte/icons/globe';
	import Plus from '@lucide/svelte/icons/plus';
	import Settings from '@lucide/svelte/icons/settings';
	import Store from '@lucide/svelte/icons/store';
	import { pluginExtensionsApi, type PluginContributionItem } from '#lib/api/plugin-packages.js';
	import EmptyState from '#lib/components/EmptyState.svelte';
	import ProjectPluginNav from '#lib/components/plugins/ProjectPluginNav.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import {
		marketApi,
		type Installation,
		type InstallationStatus,
		type PackageSummary
	} from '#lib/market/api.js';
	import { pickText } from '#lib/market/logic.js';
	import { friendlyPackageTitle } from '#lib/market/scenario-meta.js';
	import { PLUGIN_ADMIN_CONTEXT } from '#lib/plugins/context.js';
	import { layoutSlot } from '#lib/plugins/contributions.js';
	import { sitesApi } from '#lib/project/sites/api.js';
	import type { Site } from '#lib/project/sites/wire.js';
	import Button from '#lib/ui/button/Button.svelte';
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	interface ProjectAppCard {
		id: string;
		packageKey: string;
		title: string;
		summary: string;
		version: string;
		kind: string | null;
		scopeKind: 'project' | 'workspace';
		status: InstallationStatus;
		siteId: string | null;
		hasForms: boolean;
	}

	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));
	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const canManage = getContext<(() => boolean) | undefined>(PLUGIN_ADMIN_CONTEXT);

	let loading = $state(true);
	let loadError = $state('');
	let hasInstallationAccess = $state(false);
	let installations = $state.raw<Installation[]>([]);
	let packages = $state.raw<PackageSummary[]>([]);
	let sites = $state.raw<Site[]>([]);
	let legacyItems = $state.raw<PluginContributionItem[]>([]);
	let loadToken = 0;

	const marketHref = $derived(resolve('/(app)/workspace/[workspaceId]/market', { workspaceId }));
	const formsHref = $derived(
		resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
			workspaceId,
			projectId
		})
	);
	function manageHref(installationId: string): string {
		return `${marketHref}?tab=installed&installation=${encodeURIComponent(installationId)}`;
	}

	function installationHasForms(inst: Installation, pkg: PackageSummary | undefined): boolean {
		const activeGen = inst.generations.find((g) => g.generation === inst.active_generation);
		const pendingGen = inst.generations.find((g) => g.status === 'pending');
		const bindMap = activeGen?.bind_map ?? pendingGen?.bind_map ?? inst.generations[0]?.bind_map;
		if (bindMap && Object.keys(bindMap).length > 0) return true;
		return pkg?.kind === 'form-template';
	}

	const isAdmin = $derived(hasInstallationAccess || (canManage?.() ?? false));

	function matchPackage(
		inst: Installation,
		catalog: readonly PackageSummary[]
	): PackageSummary | undefined {
		const activeGen = inst.generations.find((g) => g.generation === inst.active_generation);
		const pendingGen = inst.generations.find((g) => g.status === 'pending');
		const digest =
			activeGen?.package.digest ??
			pendingGen?.package.digest ??
			inst.generations[0]?.package.digest;
		return (
			(digest ? catalog.find((pkg) => pkg.digest === digest) : undefined) ??
			catalog.find((pkg) => pkg.package_key === inst.package_key)
		);
	}

	function versionOf(inst: Installation, pkg: PackageSummary | undefined): string {
		const activeGen = inst.generations.find((g) => g.generation === inst.active_generation);
		const pendingGen = inst.generations.find((g) => g.status === 'pending');
		return (
			activeGen?.package.version ??
			pendingGen?.package.version ??
			inst.generations[0]?.package.version ??
			pkg?.version ??
			''
		);
	}

	function siteIdFor(inst: Installation, projectSites: readonly Site[]): string | null {
		if (inst.site_id) {
			if (inst.scope.kind === 'project' && inst.scope.project_id === projectId) return inst.site_id;
			if (projectSites.some((site) => site.id === inst.site_id)) return inst.site_id;
		}
		return projectSites.find((site) => site.installation?.id === inst.id)?.id ?? null;
	}

	function statusTone(status: InstallationStatus): 'neutral' | 'success' | 'warning' | 'danger' {
		if (status === 'active') return 'success';
		if (status === 'pending') return 'warning';
		if (status === 'revoked') return 'danger';
		return 'neutral';
	}

	function kindLabel(kind: string): string {
		const key = `market.kindOne.${kind}`;
		const translated = get(t)(key);
		return translated === key ? kind : translated;
	}

	async function load(wsId: string, projId: string): Promise<void> {
		const ticket = ++loadToken;
		loading = true;
		loadError = '';

		const [listRes, pkgsRes, sitesRes, legacyRes] = await Promise.all([
			marketApi.list(wsId),
			marketApi.packages(wsId),
			sitesApi.list(projId),
			pluginExtensionsApi.projectContributions(projId).catch(() => null)
		]);
		if (ticket !== loadToken) return;

		loading = false;
		hasInstallationAccess = listRes.code === 0;
		packages = pkgsRes.code === 0 && pkgsRes.data ? pkgsRes.data.items : [];
		sites = sitesRes.code === 0 && sitesRes.data ? sitesRes.data.items : [];
		legacyItems =
			legacyRes && legacyRes.code === 0 && Array.isArray(legacyRes.data?.items)
				? legacyRes.data.items
				: [];

		if (listRes.code === 0 && listRes.data) {
			installations = listRes.data.items;
			loadError = '';
		} else if (listRes.code === 403) {
			// Regular members cannot read workspace installations; show site-linked project apps cleanly.
			installations = [];
			loadError = '';
		} else {
			installations = [];
			loadError = describeResult(listRes, get(t)('uxPluginsNav.projectApps.loadFailed'));
		}
	}

	$effect(() => {
		const ws = workspaceId;
		const proj = projectId;
		void load(ws, proj);
	});

	const cards = $derived.by<ProjectAppCard[]>(() => {
		const lang = $locale ?? 'zh';
		if (hasInstallationAccess) {
			return installations
				.filter(
					(inst) =>
						inst.status !== 'revoked' &&
						(inst.scope.kind === 'workspace' || inst.scope.project_id === projectId)
				)
				.sort((a, b) => {
					if (a.scope.kind !== b.scope.kind) return a.scope.kind === 'project' ? -1 : 1;
					return a.package_key.localeCompare(b.package_key);
				})
				.map((inst) => {
					const pkg = matchPackage(inst, packages);
					const title = friendlyPackageTitle(pkg ?? { package_key: inst.package_key }, lang);
					const summary = pickText(pkg?.summary, lang).trim();
					return {
						id: inst.id,
						packageKey: inst.package_key,
						title,
						summary: summary && summary !== title ? summary : '',
						version: versionOf(inst, pkg),
						kind: pkg?.kind ?? null,
						scopeKind: inst.scope.kind,
						status: inst.status,
						siteId: siteIdFor(inst, sites),
						hasForms: installationHasForms(inst, pkg)
					};
				});
		}

		// Member view: derive installed package apps from project sites linked to an installation.
		const seenIds: string[] = [];
		const memberCards: ProjectAppCard[] = [];
		for (const site of sites) {
			if (!site.installation || seenIds.includes(site.installation.id)) continue;
			seenIds.push(site.installation.id);
			const pkg = packages.find((entry) => entry.package_key === site.installation?.package_key);
			const title = friendlyPackageTitle(
				pkg ?? { package_key: site.installation.package_key },
				lang
			);
			const summary = pickText(pkg?.summary, lang).trim();
			memberCards.push({
				id: site.installation.id,
				packageKey: site.installation.package_key,
				title,
				summary: summary && summary !== title ? summary : '',
				version: pkg?.version ?? '',
				kind: pkg?.kind ?? null,
				scopeKind: 'project',
				status: site.status === 'disabled' ? 'disabled' : 'active',
				siteId: site.id,
				hasForms: pkg?.kind === 'form-template'
			});
		}
		return memberCards;
	});

	const legacyLayout = $derived(layoutSlot(legacyItems, 'project.view'));
	const hasLegacyViews = $derived(legacyLayout.inline.length + legacyLayout.more.length > 0);
</script>

<div class="apps-hub" data-testid="project-apps-index">
	<PageHeader
		title={$t('uxPluginsNav.projectApps.title')}
		description={$t('uxPluginsNav.projectApps.description')}
		flush
		primary={isAdmin && (cards.length > 0 || hasLegacyViews)
			? {
					id: 'install-more-plugins',
					label: $t('uxPluginsNav.projectApps.installMore'),
					kind: 'primary',
					icon: Plus,
					run: () => void goto(marketHref)
				}
			: undefined}
	/>

	{#if loading}
		<StateBlock kind="loading" thing={$t('uxPluginsNav.projectApps.thing')} />
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('uxPluginsNav.projectApps.thing')}
			message={loadError}
			action={{ run: () => void load(workspaceId, projectId) }}
		/>
	{:else if cards.length === 0 && !hasLegacyViews}
		<EmptyState
			icon="box"
			title={$t('uxPluginsNav.projectApps.emptyTitle')}
			description={$t('uxPluginsNav.projectApps.emptyDescription')}
		>
			{#snippet action()}
				<Button variant="primary" onclick={() => void goto(marketHref)}>
					<Store size={15} strokeWidth={1.75} aria-hidden="true" />
					<span>{$t('uxPluginsNav.projectApps.goToMarket')}</span>
				</Button>
			{/snippet}
		</EmptyState>
	{:else}
		{#if cards.length > 0}
			<ul class="app-grid" data-testid="project-apps-grid">
				{#each cards as card (card.id)}
					<li class="app-card" data-project-app={card.packageKey}>
						<div class="card-top">
							<span class="app-icon" aria-hidden="true">
								<Blocks size={18} strokeWidth={1.75} />
							</span>
							<div class="card-heading">
								<h2 class="card-title">{card.title}</h2>
								<div class="card-meta">
									<code class="package-key">{card.packageKey}</code>
									{#if card.version}
										<span class="version-pill">v{card.version}</span>
									{/if}
								</div>
							</div>
						</div>

						{#if card.summary}
							<p class="card-summary">{card.summary}</p>
						{/if}

						<div class="card-chips">
							<StatusChip tone={statusTone(card.status)}>
								{$t(`uxPluginsNav.status.${card.status}`)}
							</StatusChip>
							<StatusChip tone="neutral">
								{card.scopeKind === 'project'
									? $t('uxPluginsNav.scope.project')
									: $t('uxPluginsNav.scope.workspace')}
							</StatusChip>
							{#if card.kind}
								<StatusChip tone="neutral">{kindLabel(card.kind)}</StatusChip>
							{/if}
						</div>

						<div class="card-actions">
							{#if card.siteId}
								<a
									class="action-link"
									href={resolve(
										'/(app)/workspace/[workspaceId]/projects/[projectId]/sites/[siteId]',
										{ workspaceId, projectId, siteId: card.siteId }
									)}
								>
									<Globe size={14} strokeWidth={1.75} aria-hidden="true" />
									<span>{$t('uxPluginsNav.projectApps.openSite')}</span>
								</a>
							{/if}
							{#if card.hasForms}
								<a class="action-link" href={formsHref}>
									<FileText size={14} strokeWidth={1.75} aria-hidden="true" />
									<span>{$t('uxPluginsNav.projectApps.viewForms')}</span>
								</a>
							{/if}
							{#if isAdmin}
								<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- marketHref calls resolve(...); only query params are appended -->
								<a class="action-link" href={manageHref(card.id)}>
									<Settings size={14} strokeWidth={1.75} aria-hidden="true" />
									<span>{$t('uxPluginsNav.projectApps.managePlugins')}</span>
								</a>
							{/if}
						</div>
					</li>
				{/each}
			</ul>
		{/if}

		{#if hasLegacyViews}
			<section class="legacy-section" aria-labelledby="legacy-project-apps-title">
				<h2 id="legacy-project-apps-title" class="legacy-heading">
					{$t('uxPluginsNav.projectApps.legacySectionTitle')}
				</h2>
				<ProjectPluginNav {workspaceId} {projectId} />
			</section>
		{/if}
	{/if}
</div>

<style>
	.apps-hub {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-7);
		font-family: var(--rf-font-sans-stack);
		color: var(--rf-text);
		min-width: 0;
	}
	.apps-hub :global(.ui-page-header.v-standard) {
		height: auto;
		min-height: 76px;
		padding-top: var(--rf-space-2);
		padding-bottom: var(--rf-space-6);
		align-items: flex-start;
	}
	.app-grid {
		list-style: none;
		margin: 0;
		padding: 0;
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(320px, 1fr));
		gap: var(--rf-space-5);
	}
	.app-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
		min-width: 0;
	}
	.card-top {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-4);
		min-width: 0;
	}
	.app-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 38px;
		height: 38px;
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
		color: var(--rf-primary);
		flex-shrink: 0;
	}
	.card-heading {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 0;
		flex: 1;
	}
	.card-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		line-height: var(--rf-leading-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
		display: -webkit-box;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		overflow: hidden;
	}
	.card-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.package-key {
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-secondary);
		overflow-wrap: anywhere;
	}
	.version-pill {
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-secondary);
		background: var(--rf-surface);
		padding: var(--rf-space-1) var(--rf-space-3);
		border-radius: var(--rf-radius-xs);
	}
	.card-summary {
		margin: 0;
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
		color: var(--rf-secondary);
		display: -webkit-box;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		overflow: hidden;
	}
	.card-chips {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.card-actions {
		margin-top: auto;
		padding-top: var(--rf-space-4);
		border-top: var(--rf-border-width) solid var(--rf-line);
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.action-link {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		min-height: 28px;
		padding: 0 var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line-strong);
		border-radius: var(--rf-radius-button);
		background: var(--rf-surface-white);
		color: var(--rf-text);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
		text-decoration: none;
		transition: background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.action-link:hover {
		background: var(--rf-hover);
	}
	.legacy-section {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding-top: var(--rf-space-4);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.legacy-heading {
		margin: 0;
		font-size: var(--rf-size-subheading);
		line-height: var(--rf-leading-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-secondary);
	}
</style>
