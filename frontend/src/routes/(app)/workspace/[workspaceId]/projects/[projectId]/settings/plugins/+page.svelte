<svelte:options runes />

<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import Blocks from '@lucide/svelte/icons/blocks';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronUp from '@lucide/svelte/icons/chevron-up';
	import Globe from '@lucide/svelte/icons/globe';
	import Plus from '@lucide/svelte/icons/plus';
	import Puzzle from '@lucide/svelte/icons/puzzle';
	import Store from '@lucide/svelte/icons/store';
	import Upload from '@lucide/svelte/icons/upload';
	import { apiClient } from '#lib/api/client.js';
	import {
		pluginExtensionsApi,
		pluginLibraryApi,
		pluginPackagesApi,
		type InstalledPluginPackage,
		type PluginBinding,
		type PluginBindingEvent,
		type PluginGrant,
		type PluginPlacement,
		type PluginUploadV3
	} from '#lib/api/plugin-packages.js';
	import { projectsApi } from '#lib/api/projects.js';
	import EmptyState from '#lib/components/EmptyState.svelte';
	import PluginPlacementFields from '#lib/components/plugins/PluginPlacementFields.svelte';
	import PluginProjectHistory from '#lib/components/plugins/PluginProjectHistory.svelte';
	import ProjectPluginRequests from '#lib/components/plugins/ProjectPluginRequests.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import {
		marketApi,
		marketDetailApi,
		type Installation,
		type InstallationStatus,
		type PackageSummary
	} from '#lib/market/api.js';
	import { pickText } from '#lib/market/logic.js';
	import { friendlyPackageTitle } from '#lib/market/scenario-meta.js';
	import EventRules from '#lib/notifications/plugin-events/EventRules.svelte';
	import {
		grantOptionsV3,
		grantsValidV3,
		installedLayoutDraftV3,
		normalizeGrantsV3,
		slotLabelKey,
		toggleGrantV3,
		type GrantOptionV3
	} from '#lib/plugins/layout-v3.js';
	import { validPlacementPositions } from '#lib/plugins/record-entries.js';
	import { readPluginUpload } from '#lib/plugins/upload.js';
	import ProjectSettingsShell from '#lib/project/settings/ProjectSettingsShell.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import { randomUuid } from '#lib/utils/uuid.js';

	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));
	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));

	const marketHref = $derived(resolve('/(app)/workspace/[workspaceId]/market', { workspaceId }));
	const marketInstalledHref = $derived(`${marketHref}?tab=installed`);

	// Modern .svpkg installation state.
	let loading = $state(true);
	let adminAllowed = $state(false);
	let loadError = $state('');
	let installations = $state.raw<Installation[]>([]);
	let marketPackages = $state.raw<PackageSummary[]>([]);
	let toggleBusyId = $state<string | null>(null);
	let svpkgNotice = $state('');
	let svpkgError = $state('');

	// Legacy v3 project plugin state (silently probed; only shown in collapsed disclosure when enabled).
	let legacyEnabled = $state(false);
	let packages = $state<InstalledPluginPackage[]>([]);
	let bindings = $state<PluginBinding[]>([]);
	let history = $state<PluginBindingEvent[] | undefined>();
	let candidate = $state<PluginUploadV3 | null>(null);
	let installOpen = $state(false);
	let busy = $state(false);
	let removing = $state<string | null>(null);
	let legacyError = $state('');
	let backendMessage = $state('');
	let legacyNotice = $state('');
	let selected = $state<InstalledPluginPackage | null>(null);
	let grants = $state<PluginGrant[]>([]);
	let extensionSupported = $state(false);
	let resetting = $state<string | null>(null);
	let placements = $state<PluginPlacement[] | undefined>();
	const validPositions = $derived(validPlacementPositions(placements));
	const selectedManifest = $derived(selected?.manifest ?? null);
	const grantsReady = $derived(selectedManifest ? grantsValidV3(selectedManifest, grants) : false);
	const candidateBlocked = $derived(!!candidate && !extensionSupported);
	let fileInput: HTMLInputElement | undefined = $state();
	let priorMutation: { signature: string; requestId: string } | undefined;
	let fileRead = 0;
	let scope = 0;

	function needsMarketRecovery(inst: Installation): boolean {
		return (
			inst.status === 'disabled' &&
			(inst.disabled_reason === 'key_revoked' ||
				inst.disabled_reason === 'index_revoked' ||
				inst.disabled_reason === 'approver_lost')
		);
	}

	function matchPackage(inst: Installation): PackageSummary | undefined {
		const activeGen = inst.generations.find((g) => g.generation === inst.active_generation);
		const pendingGen = inst.generations.find((g) => g.status === 'pending');
		const digest =
			activeGen?.package.digest ??
			pendingGen?.package.digest ??
			inst.generations[0]?.package.digest;
		return (
			(digest ? marketPackages.find((pkg) => pkg.digest === digest) : undefined) ??
			marketPackages.find((pkg) => pkg.package_key === inst.package_key)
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

	function statusTone(status: InstallationStatus): 'neutral' | 'success' | 'warning' | 'danger' {
		if (status === 'active') return 'success';
		if (status === 'pending') return 'warning';
		if (status === 'revoked') return 'danger';
		return 'neutral';
	}

	const projectInstallations = $derived(
		installations
			.filter(
				(inst) =>
					inst.status !== 'revoked' &&
					(inst.scope.kind === 'workspace' || inst.scope.project_id === projectId)
			)
			.sort((a, b) => {
				if (a.scope.kind !== b.scope.kind) return a.scope.kind === 'project' ? -1 : 1;
				return a.package_key.localeCompare(b.package_key);
			})
	);

	$effect(() => {
		const id = projectId;
		const workspace = workspaceId;
		const mine = ++scope;
		loading = true;
		adminAllowed = false;
		loadError = '';
		installations = [];
		marketPackages = [];
		toggleBusyId = null;
		svpkgNotice = '';
		svpkgError = '';
		legacyEnabled = false;
		packages = [];
		bindings = [];
		history = undefined;
		extensionSupported = false;
		resetting = null;
		candidate = null;
		installOpen = false;
		selected = null;
		removing = null;
		legacyError = '';
		backendMessage = '';
		legacyNotice = '';
		busy = false;
		void loadAll(workspace, id, mine);
	});

	onMount(() => {
		const signal = apiClient.authSessionSignal();
		const onAbort = () => {
			scope++;
			adminAllowed = false;
			legacyEnabled = false;
			candidate = null;
			selected = null;
			loading = false;
			loadError = get(t)('plugins.sessionChanged');
		};
		signal.addEventListener('abort', onAbort, { once: true });
		return () => {
			scope++;
			signal.removeEventListener('abort', onAbort);
		};
	});

	async function loadAll(
		workspace: string,
		project: string,
		mine: number,
		preserveLegacyError = false
	): Promise<void> {
		const [metadata, listRes, pkgsRes, legacyRes] = await Promise.all([
			projectsApi.get(project),
			marketApi.list(workspace),
			marketApi.packages(workspace),
			pluginPackagesApi.list(project).catch(() => null)
		]);
		if (scope !== mine) return;

		loading = false;
		const projectMatchesWorkspace = metadata.data?.workspace_id === workspace;

		if (listRes.code === 0 && listRes.data && projectMatchesWorkspace) {
			adminAllowed = true;
			loadError = '';
			installations = listRes.data.items;
			marketPackages = pkgsRes.code === 0 && pkgsRes.data ? pkgsRes.data.items : [];
		} else if (listRes.code === 403 || !projectMatchesWorkspace) {
			adminAllowed = false;
			loadError =
				listRes.code === 403 ? 'forbidden' : get(t)('uxPluginsNav.projectSettings.loadFailed');
		} else {
			adminAllowed = false;
			loadError = describeResult(listRes, get(t)('uxPluginsNav.projectSettings.loadFailed'));
		}

		// Silent probe: only expose legacy v3 disclosure when the server explicitly enables v3.
		if (
			projectMatchesWorkspace &&
			legacyRes &&
			legacyRes.code === 0 &&
			legacyRes.data &&
			legacyRes.error_code !== 'feature_disabled'
		) {
			legacyEnabled = true;
			packages = legacyRes.data.items;
			bindings = legacyRes.data.bindings;
			history = legacyRes.data.binding_history;
			extensionSupported = legacyRes.data.extension_supported === true;
			if (!preserveLegacyError) legacyError = '';
		} else {
			legacyEnabled = false;
			packages = [];
			bindings = [];
			history = undefined;
		}
	}

	async function disableInstallation(inst: Installation): Promise<void> {
		if (toggleBusyId) return;
		const mine = scope;
		svpkgNotice = '';
		svpkgError = '';
		const detailed = await marketDetailApi.get(inst.id);
		if (scope !== mine) return;
		const forms = detailed.data?.forms_using_rules ?? [];
		const formsList = forms.length
			? `\n\n${get(t)('market.formsUsingRules')}\n${forms.map((form) => `- ${form.name}`).join('\n')}`
			: '';
		const workspaceNote =
			inst.scope.kind === 'workspace'
				? `\n\n${get(t)('uxPluginsNav.projectSettings.disableWorkspaceNote')}`
				: '';
		const displayName = friendlyPackageTitle(
			matchPackage(inst) ?? { package_key: inst.package_key },
			get(locale) ?? 'zh'
		);
		const confirmed = await confirmAction({
			tone: 'destructive',
			title: get(t)('market.disableTitle', { values: { name: displayName } }),
			body: get(t)('market.disableBody') + workspaceNote + formsList,
			confirmLabel: get(t)('uxPluginsNav.projectSettings.disable')
		});
		if (!confirmed || scope !== mine) return;

		toggleBusyId = inst.id;
		const response = await marketApi.disable(inst.id);
		if (scope !== mine) return;
		toggleBusyId = null;
		if (response.code !== 0) {
			svpkgError = describeResult(response, get(t)('market.actionFailed'));
			return;
		}
		svpkgNotice = get(t)('market.disabled');
		await loadAll(workspaceId, projectId, mine);
	}

	async function enableInstallation(inst: Installation): Promise<void> {
		if (toggleBusyId) return;
		const mine = scope;
		svpkgNotice = '';
		svpkgError = '';
		toggleBusyId = inst.id;
		const response = await marketApi.enable(inst.id);
		if (scope !== mine) return;
		toggleBusyId = null;
		if (response.code !== 0) {
			svpkgError = describeResult(response, get(t)('market.actionFailed'));
			return;
		}
		svpkgNotice = get(t)('market.enabled');
		await loadAll(workspaceId, projectId, mine);
	}

	// --- Legacy v3 handlers (active only when backend enables v3) ---

	async function chooseFile(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		const mine = scope;
		const read = ++fileRead;
		candidate = null;
		legacyNotice = backendMessage = legacyError = '';
		if (!file) return;
		try {
			const value = await readPluginUpload(file);
			if (mine === scope && read === fileRead) candidate = value;
		} catch {
			if (mine === scope && read === fileRead) legacyError = 'plugins.badPackage';
		}
	}

	async function installLegacy() {
		if (!candidate || busy) return;
		const mine = scope;
		const id = projectId;
		busy = true;
		legacyError = backendMessage = legacyNotice = '';
		const response = await pluginPackagesApi.install(id, candidate);
		if (mine !== scope) return;
		busy = false;
		if (response.code !== 0 || !response.data) {
			legacyError = 'plugins.installFailed';
			backendMessage = response.message;
			return;
		}
		candidate = null;
		installOpen = false;
		if (fileInput) fileInput.value = '';
		legacyNotice = 'plugins.installed';
		await loadAll(workspaceId, id, mine);
	}

	function reviewLegacy(item: InstalledPluginPackage) {
		if (selected?.id === item.id) {
			selected = null;
			priorMutation = undefined;
			return;
		}
		selected = item;
		const active = bindings.find((binding) => binding.key === item.manifest.key);
		grants = active?.package_id === item.id ? [...active.grants] : [];
		placements = installedLayoutDraftV3(item, active);
		grants = normalizeGrantsV3(item.manifest, grants);
		priorMutation = undefined;
		legacyError = backendMessage = legacyNotice = '';
	}

	function toggleGrant(grant: PluginGrant, enabled: boolean) {
		if (selectedManifest) grants = toggleGrantV3(selectedManifest, grants, grant, enabled);
		priorMutation = undefined;
	}

	function editPlacement(
		id: string,
		change: Partial<Pick<PluginPlacement, 'enabled' | 'position'>>
	) {
		placements = placements?.map((placement) =>
			placement.id === id ? { ...placement, ...change } : placement
		);
		priorMutation = undefined;
	}

	async function updateBinding(key: string, item: InstalledPluginPackage | null) {
		if (busy || (item && (!grantsReady || !validPositions))) return;
		const id = projectId;
		const mine = scope;
		const active = bindings.find((binding) => binding.key === key);
		busy = true;
		legacyError = backendMessage = legacyNotice = '';
		const change = {
			package_id: item?.id ?? null,
			expected_generation: active?.generation ?? 0,
			grants: item ? $state.snapshot(grants).sort() : [],
			...(item && placements ? { placements: $state.snapshot(placements) } : {})
		};
		const signature = JSON.stringify([key, change]);
		if (priorMutation?.signature !== signature)
			priorMutation = { signature, requestId: randomUuid() };
		const response = await pluginPackagesApi.setBinding(id, key, {
			...change,
			request_id: priorMutation.requestId
		});
		if (mine !== scope) return;
		busy = false;
		if (response.code !== 0) {
			legacyError = response.code === 409 ? 'plugins.bindingChanged' : 'plugins.bindingFailed';
			backendMessage = response.message;
			if (response.code === 409) {
				selected = null;
				priorMutation = undefined;
				await loadAll(workspaceId, id, mine, true);
			}
			return;
		}
		selected = null;
		priorMutation = undefined;
		legacyNotice = item ? 'plugins.bindingSaved' : 'plugins.disabled';
		await loadAll(workspaceId, id, mine);
	}

	async function resetConfiguration(item: InstalledPluginPackage) {
		const key = item.manifest.key;
		const active = bindings.find((binding) => binding.key === key);
		if (busy || resetting !== key || !active || active.package_id !== null) return;
		const id = projectId;
		const mine = scope;
		busy = true;
		legacyError = backendMessage = legacyNotice = '';
		const change = { expected_generation: active.generation };
		const signature = JSON.stringify(['reset', key, change]);
		if (priorMutation?.signature !== signature)
			priorMutation = { signature, requestId: randomUuid() };
		const response = await pluginExtensionsApi.resetConfiguration(id, key, {
			...change,
			request_id: priorMutation.requestId
		});
		if (mine !== scope) return;
		busy = false;
		if (response.code !== 0) {
			legacyError =
				response.code === 409 ? 'plugins.bindingChanged' : 'plugins.layoutV3.resetFailed';
			backendMessage = response.message;
			if (response.code === 409) {
				priorMutation = undefined;
				resetting = null;
				await loadAll(workspaceId, id, mine, true);
			}
			return;
		}
		priorMutation = undefined;
		resetting = null;
		legacyNotice = 'plugins.layoutV3.resetDone';
		await loadAll(workspaceId, id, mine);
	}

	async function removeFromProject(item: InstalledPluginPackage) {
		if (!item.library_source_id || removing !== item.id || busy) return;
		const mine = scope;
		const id = projectId;
		const workspace = workspaceId;
		busy = true;
		legacyError = backendMessage = legacyNotice = '';
		const response = await pluginLibraryApi.revoke(id, item.library_source_id);
		if (mine !== scope) return;
		if (response.code === 0) {
			selected = removing = null;
			legacyNotice = 'plugins.library.removedNotice';
			await loadAll(workspace, id, mine);
		} else legacyError = 'plugins.library.removeFailed';
		busy = false;
	}
</script>

{#snippet grantText(option: GrantOptionV3)}
	{#if option.kind === 'display'}
		{$t('plugins.layoutV3.grant.display')}
	{:else if option.kind === 'events'}
		{$t('pluginEvents.grantEvents', { values: { id: option.grant.slice(7) } })}
	{:else if option.kind === 'notify'}
		{$t('pluginEvents.grantNotify')}
	{:else if option.kind === 'read' && option.read}
		{$t('plugins.layoutV3.grant.read', {
			values: { fields: option.read.fields.join(', '), form: option.read.form_key }
		})}
	{:else}
		{$t(`plugins.capability.${option.grant}`)}
	{/if}
{/snippet}

<ProjectSettingsShell
	title={$t('uxPluginsNav.projectSettings.title')}
	description={$t('uxPluginsNav.projectSettings.description')}
	testId="project-plugins-section"
>
	{#snippet actions()}
		{#if adminAllowed && projectInstallations.length > 0}
			<Button variant="primary" onclick={() => void goto(marketHref)}>
				<Plus size={14} strokeWidth={2} aria-hidden="true" />
				<span>{$t('uxPluginsNav.projectSettings.installFromMarket')}</span>
			</Button>
		{/if}
	{/snippet}

	{#if svpkgError}
		<TipBar tone="danger">{svpkgError}</TipBar>
	{/if}
	{#if svpkgNotice}
		<TipBar tone="success">{svpkgNotice}</TipBar>
	{/if}

	{#if loading}
		<StateBlock kind="loading" thing={$t('uxPluginsNav.projectSettings.thing')} />
	{:else if loadError === 'forbidden'}
		<StateBlock kind="forbidden" message={$t('market.adminOnly')} />
	{:else if !adminAllowed}
		<StateBlock
			kind="loadFailed"
			thing={$t('uxPluginsNav.projectSettings.thing')}
			message={loadError || $t('uxPluginsNav.projectSettings.loadFailed')}
			action={{ run: () => void loadAll(workspaceId, projectId, scope) }}
		/>
	{:else}
		<section class="list-section" aria-labelledby="svpkg-project-plugins">
			<div class="list-head">
				<h2 id="svpkg-project-plugins" class="section-title">
					{$t('uxPluginsNav.projectSettings.installedHeading')}
				</h2>
				<span class="count-pill">{projectInstallations.length}</span>
			</div>

			{#if projectInstallations.length === 0}
				<EmptyState
					icon="box"
					title={$t('uxPluginsNav.projectSettings.emptyTitle')}
					description={$t('uxPluginsNav.projectSettings.emptyDescription')}
				>
					{#snippet action()}
						<Button variant="primary" onclick={() => void goto(marketHref)}>
							<Store size={15} strokeWidth={1.75} aria-hidden="true" />
							<span>{$t('uxPluginsNav.projectSettings.installFromMarket')}</span>
						</Button>
					{/snippet}
				</EmptyState>
			{:else}
				<ul class="cards" data-testid="project-svpkg-list">
					{#each projectInstallations as inst (inst.id)}
						{@const pkg = matchPackage(inst)}
						{@const lang = $locale ?? 'zh'}
						{@const title = friendlyPackageTitle(pkg ?? { package_key: inst.package_key }, lang)}
						{@const summaryText = pickText(pkg?.summary, lang).trim()}
						{@const version = versionOf(inst, pkg)}
						{@const isProjectScope = inst.scope.kind === 'project'}
						{@const marketRecovery = needsMarketRecovery(inst)}
						{@const busyThis = toggleBusyId === inst.id}
						<li class="card" data-svpkg-installation={inst.package_key}>
							<div class="card-head">
								<div class="card-identity">
									<span class="icon-badge" aria-hidden="true">
										<Blocks size={16} strokeWidth={1.75} />
									</span>
									<div class="card-title-block">
										<div class="card-title-line">
											<h3 class="card-title">{title}</h3>
											{#if version}
												<span class="version-pill">v{version}</span>
											{/if}
											<StatusChip tone={statusTone(inst.status)}>
												{$t(`uxPluginsNav.status.${inst.status}`)}
											</StatusChip>
											<StatusChip tone={isProjectScope ? 'success' : 'neutral'}>
												{isProjectScope
													? $t('uxPluginsNav.scope.projectOwn')
													: $t('uxPluginsNav.scope.workspaceInherited')}
											</StatusChip>
										</div>
										{#if summaryText && summaryText !== title}
											<p class="meta">{summaryText}</p>
										{/if}
										<p class="meta">
											<code class="mono-key">{inst.package_key}</code>
											{#if inst.disabled_reason}
												· {$t(`market.disabledReason.${inst.disabled_reason}`)}
											{/if}
										</p>
										{#if !isProjectScope}
											<p class="scope-hint">
												{$t('uxPluginsNav.projectSettings.workspaceScopeHint')}
											</p>
										{/if}
										{#if inst.status === 'active' && inst.approver_active === false}
											<p class="warn-text">{$t('market.needsReapproval')}</p>
										{/if}
									</div>
								</div>

								<div class="card-controls">
									{#if inst.status === 'active'}
										<Button
											variant="danger-quiet"
											size="sm"
											loading={busyThis}
											disabled={toggleBusyId !== null && !busyThis}
											onclick={() => void disableInstallation(inst)}
										>
											{$t('uxPluginsNav.projectSettings.disable')}
										</Button>
									{:else if inst.status === 'disabled' && !marketRecovery}
										<Button
											variant="secondary"
											size="sm"
											loading={busyThis}
											disabled={toggleBusyId !== null && !busyThis}
											onclick={() => void enableInstallation(inst)}
										>
											{$t('uxPluginsNav.projectSettings.enable')}
										</Button>
									{/if}
									{#if inst.site_id && inst.status === 'active' && isProjectScope}
										<a
											class="inline-link"
											href={resolve(
												'/(app)/workspace/[workspaceId]/projects/[projectId]/sites/[siteId]',
												{ workspaceId, projectId, siteId: inst.site_id }
											)}
										>
											<Globe size={14} strokeWidth={1.75} aria-hidden="true" />
											<span>{$t('uxPluginsNav.projectSettings.openSite')}</span>
										</a>
									{/if}
									<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- marketHref comes from resolve() with a query tab -->
									<a class="inline-link" href={marketInstalledHref}>
										<span>
											{inst.status === 'pending'
												? $t('uxPluginsNav.projectSettings.reviewInMarket')
												: marketRecovery
													? $t('uxPluginsNav.projectSettings.resolveInMarket')
													: $t('uxPluginsNav.projectSettings.manageInMarket')}
										</span>
										<ArrowUpRight size={14} strokeWidth={1.75} aria-hidden="true" />
									</a>
								</div>
							</div>
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		{#if legacyEnabled}
			<details class="legacy-disclosure" data-testid="legacy-v3-project-plugins">
				<summary class="legacy-summary">
					<span class="legacy-summary-title">{$t('uxPluginsNav.projectSettings.legacyTitle')}</span>
					<span class="count-pill">{packages.length}</span>
				</summary>

				<div class="legacy-body">
					<div class="legacy-header-row">
						<p class="meta">{$t('uxPluginsNav.projectSettings.legacyHint')}</p>
						<div class="action-row">
							<a href={resolve('/(app)/plugins')} class="inline-link">
								<span>{$t('plugins.library.title')}</span>
								<ArrowUpRight size={14} strokeWidth={1.75} aria-hidden="true" />
							</a>
							{#if !installOpen}
								<Button variant="secondary" size="sm" onclick={() => (installOpen = true)}>
									{$t('plugins.installPackage')}
								</Button>
							{/if}
						</div>
					</div>

					{#if legacyError}
						<TipBar tone="danger">
							{$t(legacyError)}{#if backendMessage}
								· {backendMessage}{/if}
						</TipBar>
					{/if}
					{#if legacyNotice}
						<TipBar tone="neutral">{$t(legacyNotice)}</TipBar>
					{/if}

					{#key projectId}
						<ProjectPluginRequests
							{projectId}
							onApproved={() => loadAll(workspaceId, projectId, scope)}
						/>
					{/key}

					{#if installOpen || candidate}
						<section class="panel">
							<header class="panel-head">
								<h3 class="panel-title">{$t('plugins.installPackage')}</h3>
								<Button
									variant="text"
									size="sm"
									disabled={busy}
									onclick={() => {
										installOpen = false;
										candidate = null;
										if (fileInput) fileInput.value = '';
									}}
								>
									{$t('common.cancel')}
								</Button>
							</header>

							<label for="plugin-package-file" class="dropzone">
								<Upload size={18} strokeWidth={1.75} aria-hidden="true" />
								<span class="dropzone-label">{$t('plugins.packageFile')}</span>
								<span class="dropzone-hint">{$t('plugins.uploadHint')}</span>
								<input
									id="plugin-package-file"
									type="file"
									bind:this={fileInput}
									accept=".json,application/json"
									disabled={busy}
									onchange={chooseFile}
									class="file-input"
								/>
							</label>

							{#if candidate}
								<div class="preview">
									<div class="preview-head">
										<strong>{candidate.manifest.name}</strong>
										<span class="version-pill">v{candidate.manifest.version}</span>
									</div>
									<p class="meta">
										{$t('plugins.publisher', {
											values: { publisher: candidate.manifest.publisher }
										})}
										· {$t(`plugins.layoutV3.profile.${candidate.manifest.profile}`)}
									</p>
									<div class="preview-group">
										<p class="group-label">{$t('plugins.contributedLocations')}</p>
										<ul class="bullet-list">
											{#each candidate.manifest.contributions as contribution (contribution.id)}
												<li>
													{contribution.label} · {$t(slotLabelKey(contribution.slot))}
													{#if contribution.slot !== 'workspace.background'}
														· {contribution.route
															? $t('plugins.layoutV3.route', {
																	values: { route: contribution.route }
																})
															: $t('plugins.layoutV3.form', {
																	values: { form: contribution.form_key }
																})}
													{/if}
												</li>
											{/each}
										</ul>
									</div>
									<div class="preview-group">
										<p class="group-label">{$t('plugins.layoutV3.grantsTitle')}</p>
										<ul class="bullet-list">
											{#each grantOptionsV3(candidate.manifest) as option (option.grant)}
												<li>{@render grantText(option)}</li>
											{/each}
										</ul>
									</div>
									{#if !extensionSupported}
										<TipBar tone="warning">{$t('plugins.layoutV3.extensionsUnavailable')}</TipBar>
									{/if}
									<div class="action-row">
										<Button
											variant="primary"
											onclick={installLegacy}
											loading={busy}
											disabled={candidateBlocked}
										>
											{$t('plugins.installPackage')}
										</Button>
										<Button
											variant="secondary"
											disabled={busy}
											onclick={() => {
												candidate = null;
												if (fileInput) fileInput.value = '';
											}}
										>
											{$t('common.cancel')}
										</Button>
									</div>
								</div>
							{/if}
						</section>
					{/if}

					<section class="list-section" aria-labelledby="legacy-installed-plugins">
						<div class="list-head">
							<h3 id="legacy-installed-plugins" class="section-title">
								{$t('plugins.installedVersions')}
							</h3>
							<span class="count-pill">{packages.length}</span>
						</div>

						{#if !packages.length}
							<StateBlock
								kind="empty"
								message={$t('plugins.noPackages')}
								action={{
									label: $t('plugins.installPackage'),
									run: () => (installOpen = true)
								}}
							/>
						{:else}
							<ul class="cards">
								{#each packages as item (item.id)}
									{@const binding = bindings.find((entry) => entry.key === item.manifest.key)}
									{@const active = binding?.package_id === item.id}
									{@const open = selected?.id === item.id}
									<li class="card">
										<div class="card-head">
											<div class="card-identity">
												<span class="icon-badge" aria-hidden="true">
													<Puzzle size={16} strokeWidth={1.75} />
												</span>
												<div class="card-title-block">
													<div class="card-title-line">
														<h4 class="card-title">{item.manifest.name}</h4>
														<span class="version-pill">v{item.manifest.version}</span>
														<StatusChip tone={active ? 'success' : 'neutral'}>
															{active
																? $t('plugins.activeVersion', {
																		values: { generation: binding.generation }
																	})
																: $t('plugins.inactiveVersion')}
														</StatusChip>
													</div>
													<p class="meta">
														{$t('plugins.publisher', {
															values: { publisher: item.manifest.publisher }
														})}
														· {$t(`plugins.layoutV3.profile.${item.manifest.profile}`)}
														{#if item.installed_at}
															· {$t('plugins.installedAt', {
																values: {
																	date: new Intl.DateTimeFormat($locale || 'en', {
																		dateStyle: 'medium'
																	}).format(new Date(item.installed_at))
																}
															})}
														{/if}
													</p>
												</div>
											</div>
											<Button
												variant="secondary"
												size="sm"
												aria-expanded={open}
												disabled={busy}
												onclick={() => reviewLegacy(item)}
											>
												{#if open}
													<ChevronUp size={14} strokeWidth={1.9} aria-hidden="true" />
													{$t('plugins.collapse')}
												{:else}
													<ChevronDown size={14} strokeWidth={1.9} aria-hidden="true" />
													{$t('plugins.configure')}
												{/if}
											</Button>
										</div>

										{#if item.manifest.contributions.length > 0}
											<ul class="contrib-pills">
												{#each item.manifest.contributions as contribution (contribution.id)}
													<li class="contrib-pill">
														{contribution.label} · {$t(slotLabelKey(contribution.slot))}
														{#if contribution.slot !== 'workspace.background'}
															· {contribution.route
																? $t('plugins.layoutV3.route', {
																		values: { route: contribution.route }
																	})
																: $t('plugins.layoutV3.form', {
																		values: { form: contribution.form_key }
																	})}
														{/if}
													</li>
												{/each}
											</ul>
										{/if}

										{#if active && item.manifest.events?.length}
											<div class="subpanel">
												{#key projectId + item.id + binding.generation}
													<EventRules
														{projectId}
														manifest={item.manifest}
														generation={binding.generation}
														onsaved={() => loadAll(workspaceId, projectId, scope)}
													/>
												{/key}
											</div>
										{/if}

										{#if open}
											<div class="drawer">
												<fieldset class="grants-box">
													<legend class="grants-legend">{$t('plugins.grantAccess')}</legend>
													<p class="meta">{$t('plugins.layoutV3.grantsHelp')}</p>
													{#each grantOptionsV3(item.manifest) as option (option.grant)}
														<label class="grant-row">
															<input
																type="checkbox"
																checked={grants.includes(option.grant)}
																disabled={busy}
																onchange={(event) =>
																	toggleGrant(option.grant, event.currentTarget.checked)}
															/>
															<span>{@render grantText(option)}</span>
														</label>
													{/each}
													{#if !grants.includes('ui.display')}
														<p class="warn-text">{$t('plugins.layoutV3.displayRequired')}</p>
													{/if}
												</fieldset>

												{#if placements}
													<PluginPlacementFields
														contributions={item.manifest.contributions}
														{placements}
														disabled={busy}
														onChange={editPlacement}
													/>
												{/if}

												<div class="action-row">
													<Button
														variant="primary"
														disabled={!grantsReady || !validPositions}
														loading={busy}
														onclick={() => updateBinding(item.manifest.key, item)}
													>
														{$t(
															active
																? placements
																	? 'plugins.saveGrantsAndLayout'
																	: 'plugins.saveGrants'
																: binding?.package_id
																	? 'plugins.switchVersion'
																	: 'plugins.enableVersion'
														)}
													</Button>
													{#if active}
														<Button
															variant="danger-quiet"
															disabled={busy}
															onclick={() => updateBinding(item.manifest.key, null)}
														>
															{$t('plugins.disablePlugin')}
														</Button>
													{/if}
													<Button
														variant="secondary"
														disabled={busy}
														onclick={() => {
															selected = null;
															priorMutation = undefined;
														}}
													>
														{$t('common.cancel')}
													</Button>
												</div>

												{#if item.library_source_id || (binding && binding.package_id === null && packages.find((entry) => entry.manifest.key === item.manifest.key)?.id === item.id)}
													<div class="danger-strip">
														{#if item.library_source_id}
															{#if removing === item.id}
																<div class="inline-confirm">
																	<p class="meta">{$t('plugins.library.removeQuestion')}</p>
																	<Button
																		variant="danger-quiet"
																		size="sm"
																		disabled={busy}
																		onclick={() => removeFromProject(item)}
																	>
																		{$t('plugins.library.confirm')}
																	</Button>
																	<Button
																		variant="secondary"
																		size="sm"
																		disabled={busy}
																		onclick={() => (removing = null)}
																	>
																		{$t('common.cancel')}
																	</Button>
																</div>
															{:else}
																<Button
																	variant="danger-quiet"
																	size="sm"
																	disabled={busy}
																	onclick={() => (removing = item.id)}
																>
																	{$t('plugins.library.remove')}
																</Button>
															{/if}
														{/if}

														{#if binding && binding.package_id === null && packages.find((entry) => entry.manifest.key === item.manifest.key)?.id === item.id}
															{#if resetting === item.manifest.key}
																<div class="inline-confirm">
																	<p class="meta">
																		{$t('plugins.layoutV3.resetConfirm', {
																			values: { key: item.manifest.key }
																		})}
																	</p>
																	<Button
																		variant="danger-quiet"
																		size="sm"
																		loading={busy}
																		onclick={() => resetConfiguration(item)}
																	>
																		{$t('plugins.library.confirm')}
																	</Button>
																	<Button
																		variant="secondary"
																		size="sm"
																		disabled={busy}
																		onclick={() => (resetting = null)}
																	>
																		{$t('common.cancel')}
																	</Button>
																</div>
															{:else}
																<div class="inline-confirm">
																	<span class="meta">{$t('plugins.layoutV3.resetHelp')}</span>
																	<Button
																		variant="secondary"
																		size="sm"
																		disabled={busy}
																		onclick={() => (resetting = item.manifest.key)}
																	>
																		{$t('plugins.layoutV3.reset')}
																	</Button>
																</div>
															{/if}
														{/if}
													</div>
												{/if}
											</div>
										{/if}
									</li>
								{/each}
							</ul>
						{/if}
					</section>

					{#key projectId}
						<PluginProjectHistory {projectId} {packages} {history} />
					{/key}
				</div>
			</details>
		{/if}
	{/if}
</ProjectSettingsShell>

<style>
	.inline-link {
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
	.inline-link:hover {
		background: var(--rf-hover);
	}
	.card-controls {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.mono-key {
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-meta);
		color: var(--rf-secondary);
	}
	.scope-hint {
		margin: 0;
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-secondary);
	}
	.legacy-disclosure {
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.legacy-summary {
		display: flex;
		align-items: center;
		gap: var(--rf-space-3);
		padding: var(--rf-space-5) var(--rf-space-6);
		cursor: pointer;
		font-size: var(--rf-size-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-secondary);
		list-style: none;
	}
	.legacy-summary::-webkit-details-marker {
		display: none;
	}
	.legacy-summary-title {
		flex: 1;
	}
	.legacy-body {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: 0 var(--rf-space-6) var(--rf-space-6);
		border-top: var(--rf-border-width) solid var(--rf-line);
		padding-top: var(--rf-space-5);
	}
	.legacy-header-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-3);
	}
	.panel {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.panel-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-4);
	}
	.panel-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.dropzone {
		position: relative;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--rf-space-3);
		padding: var(--rf-space-8) var(--rf-space-6);
		border: var(--rf-border-width) dashed var(--rf-line-strong);
		border-radius: var(--rf-radius-md);
		background: var(--rf-bg);
		color: var(--rf-secondary);
		text-align: center;
		cursor: pointer;
		transition:
			border-color var(--rf-duration-fast) var(--rf-ease-standard),
			background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.dropzone:hover {
		border-color: var(--rf-primary);
		background: var(--rf-hover);
	}
	.dropzone-label {
		font-size: var(--rf-size-button);
		font-weight: var(--rf-weight-medium);
		color: var(--rf-text);
	}
	.dropzone-hint {
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
	}
	.file-input {
		position: absolute;
		inset: 0;
		opacity: 0;
		cursor: pointer;
	}
	.preview {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding: var(--rf-space-5);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
	}
	.preview-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
		color: var(--rf-text);
	}
	.preview-group {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.group-label {
		margin: 0;
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.bullet-list {
		margin: 0;
		padding-inline-start: var(--rf-space-6);
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
	}
	.list-section {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.list-head {
		display: flex;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.section-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.count-pill {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 24px;
		height: 22px;
		padding: 0 var(--rf-space-3);
		border-radius: var(--rf-radius-full);
		background: var(--rf-surface);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		font-weight: var(--rf-weight-medium);
	}
	.cards {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.card-head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--rf-space-4);
		flex-wrap: wrap;
	}
	.card-identity {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-4);
		min-width: 0;
		flex: 1 1 280px;
	}
	.icon-badge {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 36px;
		height: 36px;
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
		color: var(--rf-primary);
		flex-shrink: 0;
		margin-top: 2px;
	}
	.card-title-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.card-title-line {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.card-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		line-height: var(--rf-leading-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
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
	.meta {
		margin: 0;
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
		line-height: var(--rf-leading-secondary);
	}
	.contrib-pills {
		list-style: none;
		margin: 0;
		padding: var(--rf-space-4) 0 0;
		border-top: var(--rf-border-width) solid var(--rf-line);
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.contrib-pill {
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-secondary);
		background: var(--rf-surface);
		padding: var(--rf-space-2) var(--rf-space-3);
		border-radius: var(--rf-radius-chip);
	}
	.subpanel {
		padding-top: var(--rf-space-3);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.drawer {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding-top: var(--rf-space-4);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.grants-box {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		margin: 0;
		padding: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-bg);
	}
	.grants-legend {
		padding: 0 var(--rf-space-2);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.grant-row {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-3);
		font-size: var(--rf-size-secondary);
		color: var(--rf-text);
	}
	.grant-row input {
		margin-top: 3px;
	}
	.warn-text {
		margin: 0;
		font-size: var(--rf-size-meta);
		color: var(--rf-warning);
	}
	.action-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.danger-strip {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		padding-top: var(--rf-space-3);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.inline-confirm {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
</style>
