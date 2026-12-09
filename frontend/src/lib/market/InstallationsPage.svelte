<svelte:options runes />

<script module lang="ts">
	export interface InstallationFocusTarget {
		installationId?: string;
		packageKey?: string;
		action: 'manage' | 'upgrade';
		nonce: number;
	}
</script>

<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import ArrowUpCircle from '@lucide/svelte/icons/arrow-up-circle';
	import Settings2 from '@lucide/svelte/icons/settings-2';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import { projectsApi, type Project } from '#lib/api/projects.js';
	import { workspacesApi } from '#lib/api/workspaces.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { authStore } from '#lib/stores/auth.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Checkbox from '#lib/ui/checkbox/Checkbox.svelte';
	import DraftsSection from '#lib/project/drafts/DraftsSection.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import {
		allRequests,
		catalogueApi,
		confirmedFor,
		grantsFor,
		marketApi,
		marketDetailApi,
		type InstallPreview,
		type Installation,
		type PackageDetail,
		type PackageSummary
	} from './api';
	import { describeArea, describeCapability } from './capability-labels';
	import { indexApi } from './index-api';
	import type { Role } from './index-logic';
	import { dataAccess, groupRequests, opCounts, riskTone } from './logic';
	import {
		describeSiteBinding,
		describeSlot,
		detectUpgradeCandidate,
		friendlyPackageTitle,
		type UpgradeCandidate
	} from './scenario-meta';
	import InstallWizardModal from './InstallWizardModal.svelte';
	import UpgradeModal from './UpgradeModal.svelte';
	import InstallationDetailDrawer from './InstallationDetailDrawer.svelte';

	let {
		workspaceId,
		embedded = false,
		installDigest = null,
		role: roleProp,
		refreshKey = 0,
		focusTarget = null,
		onfocusconsumed,
		onchanged
	}: {
		workspaceId: string;
		/** Inside the Market page: the page title is the market's. */
		embedded?: boolean;
		/** A package chosen on another tab: the install wizard opens with it. */
		installDigest?: string | null;
		role?: Role;
		refreshKey?: number;
		focusTarget?: InstallationFocusTarget | null;
		onfocusconsumed?: () => void;
		onchanged?: () => void;
	} = $props();

	const lang = $derived($locale ?? 'zh');

	/** The installation routes are for owners and administrators; a member's list is refused. */
	let admin = $state(false);
	let detectedRole = $state<Role>('member');
	const effectiveRole = $derived<Role>(roleProp ?? detectedRole);

	let loading = $state(true);
	/** Why the list could not be loaded, when the failure is not the 403 of a member. */
	let loadError = $state<string | null>(null);
	let installations = $state.raw<Installation[]>([]);
	let packages = $state.raw<PackageSummary[]>([]);
	let projects = $state.raw<Project[]>([]);

	/** Hide revoked (uninstalled) rows by default to keep the active list clean. */
	let showRevoked = $state(false);

	// Guided install wizard modal.
	let wizardOpen = $state(false);
	let wizardDigest = $state<string | null>(null);

	// Upgrade modal.
	let upgradeOpen = $state(false);
	let upgradingInstallation = $state<Installation | null>(null);
	let upgradingCandidate = $state<UpgradeCandidate | null>(null);

	// Detail / management drawer.
	let drawerOpen = $state(false);
	let drawerInstallation = $state<Installation | null>(null);
	let drawerInitialTab = $state<'overview' | 'grants' | 'history' | 'logs'>('overview');

	// Review dialog (for pending requests or approver_lost re-approval).
	let reviewOpen = $state(false);
	let review = $state.raw<InstallPreview | null>(null);
	let reviewing = $state<Installation | null>(null);
	let ticked = $state<boolean[]>([]);
	let reviewDetail = $state.raw<PackageDetail | null>(null);
	let reviewDetailState = $state<'loading' | 'ready' | 'failed'>('loading');
	let reviewToken = 0;
	let busy = $state(false);
	let actionBusyId = $state<string | null>(null);
	let changedNotice = $state(false);
	let loadToken = 0;
	let appliedRefreshKey = 0;
	let consumedFocusNonce = 0;

	/** Operations behind each plugin-exposed capability id; `null` until the catalogue answered. */
	let counts = $state.raw<Map<string, number> | null>(null);

	/** The newest compatible version the public index lists, per `source/plugin_id`. */
	let latestByOrigin = $state.raw<Record<string, string | null>>({});

	const projectMap = $derived(new Map(projects.map((project) => [project.id, project])));
	const revokedCount = $derived(installations.filter((item) => item.status === 'revoked').length);
	const visibleInstallations = $derived(
		showRevoked ? installations : installations.filter((item) => item.status !== 'revoked')
	);

	onMount(async () => {
		appliedRefreshKey = refreshKey;
		if (!roleProp) {
			void probeRole();
		}
		await load();
		if (installDigest && admin) {
			wizardDigest = installDigest;
			wizardOpen = true;
		}
		// Support direct deep-link `/settings/installations?installation=<id>` when standalone.
		const urlInstallationId = !embedded ? page.url.searchParams.get('installation') : null;
		if (urlInstallationId && admin) {
			const match = installations.find((item) => item.id === urlInstallationId);
			if (match) openDrawer(match, 'overview');
		}
	});

	$effect(() => {
		const key = refreshKey;
		if (key > appliedRefreshKey) {
			appliedRefreshKey = key;
			untrack(() => {
				void load();
			});
		}
	});

	$effect(() => {
		const target = focusTarget;
		const isLoading = loading;
		if (isLoading || !admin || !target || target.nonce === consumedFocusNonce) return;
		consumedFocusNonce = target.nonce;
		untrack(() => {
			const nonRevoked = installations.filter((item) => item.status !== 'revoked');
			const match =
				(target.installationId
					? installations.find((item) => item.id === target.installationId)
					: undefined) ??
				(target.packageKey
					? target.action === 'upgrade'
						? (nonRevoked.find(
								(item) => item.package_key === target.packageKey && upgradeCandidateFor(item)
							) ?? nonRevoked.find((item) => item.package_key === target.packageKey))
						: nonRevoked.find((item) => item.package_key === target.packageKey)
					: undefined);
			if (match) {
				if (target.action === 'upgrade') {
					const candidate = upgradeCandidateFor(match);
					if (candidate) openUpgrade(match, candidate);
					else openDrawer(match, 'overview');
				} else {
					openDrawer(match, 'overview');
				}
			}
			onfocusconsumed?.();
		});
	});

	async function probeRole() {
		const userId = get(authStore).user?.id;
		const members = await workspacesApi.getMembers(workspaceId);
		detectedRole = members.data?.items.find((m) => m.user_id === userId)?.role ?? 'member';
	}

	async function load() {
		const token = ++loadToken;
		loading = true;
		const [list, pkgs, projRes] = await Promise.all([
			marketApi.list(workspaceId),
			marketApi.listPackages(workspaceId, { per_page: 200 }),
			projectsApi.list(workspaceId, { per_page: 200 })
		]);
		if (token !== loadToken) return;
		admin = list.code === 0;
		if (list.code !== 0 && list.code !== 403) {
			loadError = describeResult(list, get(t)('market.loadFailed'));
		} else if (list.code === 0 && pkgs.code !== 0) {
			loadError = describeResult(pkgs, get(t)('market.loadFailed'));
		} else {
			loadError = null;
		}
		installations = list.data?.items ?? [];
		packages = pkgs.data?.items ?? [];
		projects = projRes.code === 0 ? (projRes.data?.items ?? []) : [];
		loading = false;
		// Keep drawer synced if open.
		if (drawerInstallation) {
			const updated = installations.find((item) => item.id === drawerInstallation?.id) ?? null;
			drawerInstallation = updated;
			if (!updated) drawerOpen = false;
		}
		void loadUpdates();
	}

	function originKey(origin: { source: string; plugin_id: string }): string {
		return `${origin.source}/${origin.plugin_id}`;
	}

	const pendingOf = (installation: Installation) =>
		installation.generations.find((generation) => generation.status === 'pending');

	function packageOf(installation: Installation): PackageSummary | undefined {
		const generation =
			installation.generations.find((item) => item.generation === installation.active_generation) ??
			pendingOf(installation) ??
			installation.generations[0];
		return (
			(generation ? packages.find((pkg) => pkg.digest === generation.package.digest) : undefined) ??
			packages.find((pkg) => pkg.package_key === installation.package_key)
		);
	}

	function originOf(installation: Installation) {
		return packageOf(installation)?.origin ?? null;
	}

	async function loadUpdates() {
		const wanted: Record<string, { source: string; plugin_id: string }> = {};
		for (const installation of installations) {
			if (installation.status === 'revoked') continue;
			const origin = originOf(installation);
			if (origin) wanted[originKey(origin)] = origin;
		}
		const found: Record<string, string | null> = {};
		await Promise.all(
			Object.entries(wanted).map(async ([key, origin]) => {
				const result = await indexApi.plugin(workspaceId, origin.source, origin.plugin_id);
				found[key] = result.code === 0 ? (result.data?.latest_compatible ?? null) : null;
			})
		);
		latestByOrigin = found;
	}

	function upgradeCandidateFor(installation: Installation): UpgradeCandidate | null {
		const origin = originOf(installation);
		const latestPublic = origin ? (latestByOrigin[originKey(origin)] ?? null) : null;
		return detectUpgradeCandidate(installation, packages, latestPublic);
	}

	function projectOf(installation: Installation): Project | null {
		return installation.scope.project_id
			? (projectMap.get(installation.scope.project_id) ?? null)
			: null;
	}

	function openWizard(presetDigest: string | null = null) {
		wizardDigest = presetDigest;
		wizardOpen = true;
	}

	function openUpgrade(installation: Installation, candidate: UpgradeCandidate) {
		drawerOpen = false;
		upgradingInstallation = installation;
		upgradingCandidate = candidate;
		upgradeOpen = true;
	}

	function openDrawer(
		installation: Installation,
		tab: 'overview' | 'grants' | 'history' | 'logs' = 'overview'
	) {
		drawerInstallation = installation;
		drawerInitialTab = tab;
		drawerOpen = true;
	}

	async function ensureCatalogue() {
		if (counts) return;
		const response = await catalogueApi.plugin();
		if (response.code === 0 && response.data) counts = opCounts(response.data.capabilities);
	}

	async function openReview(installation: Installation) {
		drawerOpen = false;
		const token = ++reviewToken;
		changedNotice = false;
		reviewing = installation;
		review = null;
		reviewDetail = null;
		reviewDetailState = 'loading';
		reviewOpen = true;
		void ensureCatalogue();
		const response = await marketApi.review(installation.id);
		if (response.code !== 0 || !response.data) {
			toast.error(describeResult(response, get(t)('market.actionFailed')));
			reviewOpen = false;
			return;
		}
		review = response.data;
		ticked = allRequests(response.data.requests);
		await loadReviewDetail(response.data.package.digest, token);
	}

	async function loadReviewDetail(packageDigest: string, token = reviewToken) {
		reviewDetailState = 'loading';
		const found = await marketDetailApi.package(workspaceId, packageDigest);
		if (token !== reviewToken) return;
		reviewDetail = found.code === 0 ? found.data : null;
		reviewDetailState = found.code === 0 && found.data ? 'ready' : 'failed';
	}

	async function toggle(index: number, on: boolean) {
		const request = review?.requests[index];
		if (on && request?.risk === 'destructive') {
			const confirmed = await confirmAction({
				tone: 'destructive',
				title: get(t)('market.destructiveTitle'),
				body: get(t)('market.destructiveBody', {
					values: { name: describeCapability(request.capability, lang) }
				}),
				confirmLabel: get(t)('market.destructiveGrant')
			});
			if (!confirmed) {
				ticked = [...ticked];
				return;
			}
		}
		ticked = ticked.map((value, at) => (at === index ? on : value));
	}

	async function approve() {
		if (!reviewing || !review) return;
		busy = true;
		const response = await marketApi.approve(
			reviewing.id,
			review.generation,
			review.preview_digest,
			grantsFor(review.requests, ticked),
			confirmedFor(review.requests, ticked)
		);
		busy = false;
		if (response.error_code === 'installation_preview_stale') {
			await openReview(reviewing);
			changedNotice = true;
			return;
		}
		if (response.code !== 0) {
			toast.error(describeResult(response, get(t)('market.actionFailed')));
			return;
		}
		toast.success(get(t)('market.approved'));
		reviewOpen = false;
		await load();
		onchanged?.();
	}

	async function reject() {
		if (!reviewing || !review) return;
		busy = true;
		const response = await marketApi.reject(reviewing.id, review.generation);
		busy = false;
		if (response.code !== 0) {
			toast.error(describeResult(response, get(t)('market.actionFailed')));
			return;
		}
		toast.success(get(t)('market.rejected'));
		reviewOpen = false;
		await load();
		onchanged?.();
	}

	/** Disable and uninstall name the forms whose writes would stop before they ask. */
	async function stop(installation: Installation, kind: 'disable' | 'revoke') {
		if (actionBusyId) return;
		actionBusyId = installation.id;
		try {
			const detailed = await marketDetailApi.get(installation.id);
			const forms = detailed.data?.forms_using_rules ?? [];
			const displayName = friendlyPackageTitle(
				packageOf(installation) ?? { package_key: installation.package_key },
				lang
			);
			const values = { values: { name: displayName } };
			const list = forms.length
				? `\n\n${get(t)('market.formsUsingRules')}\n${forms.map((form) => `- ${form.name}`).join('\n')}`
				: '';
			const confirmed = await confirmAction({
				tone: 'destructive',
				title: get(t)(kind === 'disable' ? 'market.disableTitle' : 'market.uninstallTitle', values),
				body: get(t)(kind === 'disable' ? 'market.disableBody' : 'market.uninstallBody') + list,
				confirmLabel: get(t)(kind === 'disable' ? 'market.disable' : 'market.uninstall')
			});
			if (!confirmed) return;
			const response =
				kind === 'disable'
					? await marketApi.disable(installation.id)
					: await marketApi.revoke(installation.id);
			if (response.code !== 0) {
				toast.error(describeResult(response, get(t)('market.actionFailed')));
				return;
			}
			toast.success(get(t)(kind === 'disable' ? 'market.disabled' : 'market.uninstalled'));
			if (kind === 'revoke' && drawerInstallation?.id === installation.id) {
				drawerOpen = false;
			}
			await load();
			onchanged?.();
		} finally {
			actionBusyId = null;
		}
	}

	async function enable(installation: Installation) {
		if (actionBusyId) return;
		actionBusyId = installation.id;
		try {
			const response = await marketApi.enable(installation.id);
			if (response.code !== 0) {
				toast.error(describeResult(response, get(t)('market.actionFailed')));
				return;
			}
			toast.success(get(t)('market.enabled'));
			await load();
			onchanged?.();
		} finally {
			actionBusyId = null;
		}
	}

	function tone(status: Installation['status']): 'neutral' | 'success' | 'warning' | 'danger' {
		if (status === 'active') return 'success';
		if (status === 'pending') return 'warning';
		if (status === 'revoked') return 'danger';
		return 'neutral';
	}

	function tierLabel(tier: string): string {
		const key = `market.tier.${tier}`;
		const text = get(t)(key);
		return text === key ? tier : text;
	}

	function siteHref(installation: Installation): string | null {
		const project = installation.scope.project_id;
		if (installation.status !== 'active' || !installation.site_id || !project) return null;
		return `/workspace/${encodeURIComponent(workspaceId)}/projects/${encodeURIComponent(project)}/sites/${encodeURIComponent(installation.site_id)}`;
	}

	function isKeyBlocked(installation: Installation): boolean {
		return (
			installation.status === 'disabled' &&
			(installation.disabled_reason === 'key_revoked' ||
				installation.disabled_reason === 'index_revoked')
		);
	}

	function isApproverLost(installation: Installation): boolean {
		return installation.status === 'disabled' && installation.disabled_reason === 'approver_lost';
	}
</script>

<div class="space-y-6">
	<div class="flex flex-wrap items-start justify-between gap-4">
		<div>
			{#if !embedded}
				<h1 class="text-page font-semibold text-fg">{$t('market.title')}</h1>
			{/if}
			<p class="mt-1 max-w-2xl text-support text-fg-muted">{$t('market.lead')}</p>
		</div>
		<div class="flex flex-wrap items-center gap-3">
			{#if admin && !loading && !loadError && revokedCount > 0}
				<Switch
					bind:checked={showRevoked}
					label={$t('market.showUninstalledToggle', { values: { count: revokedCount } })}
					data-market-show-revoked
				/>
			{/if}
			{#if admin && !loadError}
				<Button variant="primary" onclick={() => openWizard(null)} data-market-install-btn>
					{$t('market.request')}
				</Button>
			{/if}
		</div>
	</div>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
			{$t('market.loading')}
		</div>
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('market.thingInstallations')}
			message={loadError}
			action={{ run: () => void load() }}
			data-market-load-failed=""
		/>
	{:else if !admin}
		<div
			class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted"
			data-market-admin-only
		>
			{$t('market.adminOnly')}
		</div>
	{:else if visibleInstallations.length === 0}
		<div class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
			{revokedCount > 0 ? $t('market.noActiveInstallations') : $t('market.empty')}
		</div>
	{:else}
		<div class="overflow-x-auto rounded-card border border-line bg-raised">
			<table class="min-w-full divide-y divide-line">
				<thead class="bg-nav">
					<tr>
						{#each ['colPackage', 'colVersion', 'colScope', 'colStatus'] as column (column)}
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted">
								{$t(`market.${column}`)}
							</th>
						{/each}
						<th class="px-4 py-3"></th>
					</tr>
				</thead>
				<tbody class="divide-y divide-line">
					{#each visibleInstallations as installation (installation.id)}
						{@const active = installation.generations.find(
							(generation) => generation.generation === installation.active_generation
						)}
						{@const pending = pendingOf(installation)}
						{@const origin = originOf(installation)}
						{@const upgrade = upgradeCandidateFor(installation)}
						{@const proj = projectOf(installation)}
						{@const keyBlocked = isKeyBlocked(installation)}
						{@const approverLost = isApproverLost(installation)}
						<tr data-market-installation-row={installation.package_key}>
							<td class="px-4 py-3 text-support text-fg">
								<div class="font-medium text-fg">
									{friendlyPackageTitle(
										packageOf(installation) ?? { package_key: installation.package_key },
										lang
									)}
								</div>
								<div class="mono text-meta text-fg-muted">{installation.package_key}</div>
								{#if origin}
									<div class="mt-1 flex flex-wrap items-center gap-1.5" data-market-origin>
										<StatusChip>
											{$t('market.index.originBadge', { values: { source: origin.source } })}
										</StatusChip>
									</div>
								{/if}
							</td>
							<td class="px-4 py-3 text-support text-fg-muted">
								<div class="flex flex-wrap items-center gap-1.5">
									<span>v{active?.package.version ?? pending?.package.version ?? '-'}</span>
									{#if pending && active}
										<span class="text-warning">→ v{pending.package.version}</span>
									{/if}
								</div>
								{#if upgrade}
									<div class="mt-1.5">
										<Button
											variant="secondary"
											size="sm"
											onclick={() => openUpgrade(installation, upgrade)}
											data-market-upgrade-btn
										>
											<span class="btn-inline">
												<ArrowUpCircle size={14} aria-hidden="true" />
												{$t('market.upgrade.buttonToVersion', {
													values: { version: upgrade.version }
												})}
											</span>
										</Button>
									</div>
								{/if}
							</td>
							<td class="px-4 py-3 text-support text-fg-muted" data-market-scope-cell>
								{#if installation.scope.kind === 'project'}
									{#if proj}
										<div class="font-medium text-fg">{proj.name}</div>
										<div class="mono text-meta text-fg-muted">{proj.key}</div>
									{:else}
										{$t('market.scopeProjectShort')}
									{/if}
								{:else}
									{$t('market.scopeWorkspaceShort')}
								{/if}
							</td>
							<td class="px-4 py-3 text-support">
								<div class="flex flex-wrap items-center gap-1.5">
									<StatusChip tone={tone(installation.status)}>
										{$t(`market.status.${installation.status}`)}
									</StatusChip>
									{#if keyBlocked}
										<StatusChip tone="danger" data-market-key-revoked-badge>
											<span class="btn-inline">
												<ShieldAlert size={12} aria-hidden="true" />
												{$t('market.keyBlockedBadge')}
											</span>
										</StatusChip>
									{/if}
								</div>
								{#if installation.status === 'active' && installation.approver_active === false}
									<div class="mt-1 text-meta text-warning">{$t('market.needsReapproval')}</div>
								{/if}
								{#if installation.disabled_reason}
									<div class="mt-1 text-meta text-fg-muted">
										{$t(`market.disabledReason.${installation.disabled_reason}`)}
										{#if keyBlocked}
											<span> {$t('market.revokedKeyGuidance')}</span>
										{/if}
									</div>
								{/if}
							</td>
							<td class="px-4 py-3 text-right">
								<div class="flex flex-wrap items-center justify-end gap-1.5">
									{#if siteHref(installation)}
										<Button
											variant="text"
											size="sm"
											data-market-open-site
											onclick={() => {
												// eslint-disable-next-line svelte/no-navigation-without-resolve -- console path built in full
												void goto(siteHref(installation) ?? '');
											}}
										>
											{$t('market.openSite')}
										</Button>
									{/if}

									{#if installation.status === 'pending' || pending}
										<Button
											variant="primary"
											size="sm"
											onclick={() => openReview(installation)}
											data-market-review-btn
										>
											{$t('market.review')}
										</Button>
									{:else if approverLost}
										<Button
											variant="primary"
											size="sm"
											onclick={() => openReview(installation)}
											data-market-reapprove-btn
										>
											{$t('market.reapproveAndRestore')}
										</Button>
									{:else if installation.status === 'disabled' && !keyBlocked}
										<Button
											variant="secondary"
											size="sm"
											loading={actionBusyId === installation.id}
											disabled={actionBusyId !== null}
											onclick={() => enable(installation)}
										>
											{$t('market.enable')}
										</Button>
									{:else if installation.status === 'active'}
										<Button
											variant="text"
											size="sm"
											loading={actionBusyId === installation.id}
											disabled={actionBusyId !== null}
											onclick={() => stop(installation, 'disable')}
										>
											{$t('market.disable')}
										</Button>
									{/if}

									<Button
										variant="text"
										size="sm"
										disabled={actionBusyId === installation.id}
										onclick={() => openDrawer(installation, 'overview')}
										data-market-manage-btn
									>
										<span class="btn-inline">
											<Settings2 size={14} aria-hidden="true" />
											{$t('market.manage')}
										</span>
									</Button>

									{#if installation.status !== 'revoked'}
										<Button
											variant="text"
											size="sm"
											disabled={actionBusyId !== null}
											onclick={() => stop(installation, 'revoke')}
											data-market-uninstall-btn
										>
											<span class="text-danger">{$t('market.uninstall')}</span>
										</Button>
									{/if}
								</div>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}

	{#if admin && !loading && !loadError && !embedded}
		<DraftsSection {workspaceId} kind="package_upload" hideWhenEmpty />
	{/if}
</div>

<InstallWizardModal
	bind:open={wizardOpen}
	{workspaceId}
	{packages}
	initialDigest={wizardDigest}
	isAdmin={admin}
	oninstalled={() => {
		void load();
		onchanged?.();
	}}
/>

{#if upgradingInstallation && upgradingCandidate}
	<UpgradeModal
		bind:open={upgradeOpen}
		{workspaceId}
		role={effectiveRole}
		installation={upgradingInstallation}
		pkg={packageOf(upgradingInstallation) ?? null}
		candidate={upgradingCandidate}
		onupgraded={() => {
			void load();
			onchanged?.();
		}}
	/>
{/if}

{#if drawerInstallation}
	{@const drawerUpgrade = upgradeCandidateFor(drawerInstallation)}
	{@const drawerProj = projectOf(drawerInstallation)}
	<InstallationDetailDrawer
		bind:open={drawerOpen}
		{workspaceId}
		installation={drawerInstallation}
		pkg={packageOf(drawerInstallation) ?? null}
		projectName={drawerProj ? `${drawerProj.name} (${drawerProj.key})` : null}
		upgradeCandidate={drawerUpgrade}
		initialTab={drawerInitialTab}
		actionBusy={actionBusyId === drawerInstallation.id}
		onupgrade={drawerUpgrade ? () => openUpgrade(drawerInstallation!, drawerUpgrade) : undefined}
		onreview={() => openReview(drawerInstallation!)}
		ondisable={() => void stop(drawerInstallation!, 'disable')}
		onenable={() => void enable(drawerInstallation!)}
		onuninstall={() => void stop(drawerInstallation!, 'revoke')}
	/>
{/if}

<Modal
	bind:open={reviewOpen}
	title={$t('market.reviewTitle', {
		values: {
			name: reviewing
				? friendlyPackageTitle(packageOf(reviewing) ?? { package_key: reviewing.package_key }, lang)
				: ''
		}
	})}
	maxWidthClass="max-w-2xl"
>
	{#if review}
		{#if reviewDetailState === 'failed'}
			<div class="mb-4">
				<TipBar
					tone="warning"
					action={{
						label: $t('market.retry'),
						run: () => void loadReviewDetail(review?.package.digest ?? '')
					}}
					data-market-details-unavailable
				>
					{$t('market.detailsUnavailable')}
				</TipBar>
			</div>
		{/if}
		{#if changedNotice}
			<div class="mb-4">
				<TipBar tone="warning" data-market-preview-changed>{$t('market.previewChanged')}</TipBar>
			</div>
		{/if}
		{#if review.pending && review.changed_since_request}
			<div class="mb-4">
				<TipBar tone="warning" data-market-changed-since-request>
					{$t('market.changedSinceRequest')}
				</TipBar>
			</div>
		{/if}
		{@render previewBody(review, true, reviewDetail)}
		{#if review.valid && reviewDetailState !== 'ready'}
			<p class="mt-3 text-meta text-fg-muted">
				{reviewDetailState === 'loading'
					? $t('market.approveDetailsLoading')
					: $t('market.approveDetailsUnavailable')}
			</p>
		{/if}
	{:else}
		<p class="text-support text-fg-muted">{$t('market.loading')}</p>
	{/if}
	{#snippet footer()}
		<Button variant="text" onclick={() => (reviewOpen = false)}>{$t('common.cancel')}</Button>
		{#if review?.pending}
			<Button variant="secondary" disabled={busy} onclick={reject}>{$t('market.reject')}</Button>
		{/if}
		{#if review?.valid}
			<Button variant="primary" disabled={busy || reviewDetailState !== 'ready'} onclick={approve}>
				{$t('market.approve')}
			</Button>
		{/if}
	{/snippet}
</Modal>

{#snippet previewBody(preview: InstallPreview, selectable: boolean, info: PackageDetail | null)}
	{@const hasCreates =
		preview.creates.forms.length > 0 ||
		preview.creates.layouts.length > 0 ||
		preview.creates.placements.length > 0 ||
		preview.creates.pages.length > 0 ||
		(preview.creates.site_bindings?.length ?? 0) > 0}
	<div class="space-y-4">
		<div class="flex flex-wrap items-center gap-2 text-support text-fg-muted" data-market-trust>
			<span>{$t('market.version', { values: { version: preview.package.version } })}</span>
			{#if info}
				<StatusChip>{tierLabel(info.tier)}</StatusChip>
				{#if info.publisher}
					<span>{$t('market.publisher', { values: { name: info.publisher.id } })}</span>
				{/if}
			{/if}
			{#if preview.package.custom_code}
				<span class="text-warning">{$t('market.customCode')}</span>
			{/if}
		</div>

		{#if !preview.valid}
			<div class="rounded-card border border-danger p-3 text-support text-danger">
				<div class="font-medium">{$t('market.problems')}</div>
				<ul class="mt-1 list-disc pl-5">
					{#each preview.errors as problem (problem.code + problem.path)}
						<li>{problem.message || problem.code}</li>
					{/each}
				</ul>
			</div>
		{/if}

		{#if preview.installation && preview.installation.changed_grants.length > 0}
			<div class="rounded-card border border-warning p-3 text-support text-fg">
				<div>{$t('market.changedGrants')}</div>
				<ul class="mt-1 list-disc pl-5">
					{#each preview.installation.changed_grants as grant (grant.capability + JSON.stringify(grant.selector))}
						<li>{describeCapability(grant.capability, lang)}</li>
					{/each}
				</ul>
			</div>
		{/if}

		<div>
			<div class="text-support font-medium text-fg">{$t('market.asks')}</div>
			{#if preview.requests.length === 0}
				<p class="mt-1 text-support text-fg-muted">{$t('market.asksNothing')}</p>
			{:else}
				<div class="mt-2 space-y-4" data-market-areas>
					{#each groupRequests(preview.requests, counts) as group (group.area)}
						{@const area = describeArea(group.area, lang)}
						<section class="rounded-card border border-line" data-market-area={group.area}>
							<header class="border-b border-line bg-nav px-3 py-2">
								<div class="flex flex-wrap items-baseline justify-between gap-2">
									<span class="text-support font-medium text-fg">{area.name}</span>
									{#if group.ops !== null}
										<span class="text-meta text-fg-muted">
											{$t('market.areaOps', { values: { count: group.ops } })}
										</span>
									{/if}
								</div>
								{#if area.description}
									<p class="mt-0.5 text-meta text-fg-muted">{area.description}</p>
								{/if}
							</header>
							{#each group.tiers as tier (tier.tier)}
								<div class="px-3 py-2" data-market-tier={tier.tier}>
									<div class="mb-1 text-meta font-medium text-fg-muted">
										{$t(`market.riskTier.${tier.tier}`)}
									</div>
									<ul class="space-y-2">
										{#each tier.items as { index, request } (index)}
											{@const label = describeCapability(request.capability, lang)}
											<li class="flex items-start gap-3 rounded-card border border-line p-3">
												{#if selectable}
													<Checkbox
														checked={ticked[index] === true}
														onchange={(event) => void toggle(index, event.currentTarget.checked)}
														aria-label={label}
													/>
												{/if}
												<div class="text-support">
													<div class="text-fg">
														{label}
														{#if request.new && preview.existing.installation_id}
															<StatusChip tone="warning">{$t('market.newRequest')}</StatusChip>
														{/if}
													</div>
													<div class="mt-1 text-meta text-fg-muted">
														<StatusChip tone={riskTone(request.risk)}>
															{$t(`market.risk.${request.risk}`)}
														</StatusChip>
														{#if request.selector.form}
															· {$t('market.onForm', { values: { form: request.selector.form } })}
														{:else if request.form_bind}
															· {$t('market.bindNote')}
														{:else}
															· {$t(
																preview.installation?.scope.kind === 'project'
																	? 'market.wholeProject'
																	: 'market.wholeWorkspace'
															)}
														{/if}
													</div>
												</div>
											</li>
										{/each}
									</ul>
								</div>
							{/each}
						</section>
					{/each}
				</div>
				{#if selectable}
					<p class="mt-2 text-meta text-fg-muted">{$t('market.approveSubset')}</p>
				{/if}
			{/if}
		</div>

		{#if preview.requests.length > 0}
			<div class="text-support text-fg" data-market-data-access>
				<div class="font-medium">{$t('market.dataAccess')}</div>
				<ul class="mt-1 space-y-1 text-fg-muted">
					{#each dataAccess( preview.requests, (cap) => describeCapability(cap, lang) ) as row, at (at)}
						<li>
							<span class="text-fg">
								{row.target
									? $t('market.onForm', { values: { form: row.target } })
									: $t(
											preview.installation?.scope.kind === 'project'
												? 'market.wholeProject'
												: 'market.wholeWorkspace'
										)}
							</span>
							{#if row.reads.length}
								<div>{$t('market.dataReads', { values: { list: row.reads.join('、') } })}</div>
							{/if}
							{#if row.writes.length}
								<div>{$t('market.dataWrites', { values: { list: row.writes.join('、') } })}</div>
							{/if}
						</li>
					{/each}
				</ul>
			</div>
		{/if}

		{#if preview.public.length > 0}
			<div class="rounded-card border border-warning p-3 text-support text-fg" data-market-public>
				<div class="font-medium">{$t('market.publicExposure')}</div>
				<p class="mt-1 text-fg-muted">
					{$t('market.publicPages', { values: { list: preview.public.join(', ') } })}
				</p>
			</div>
		{/if}

		<div class="text-support text-fg">
			<div class="font-medium">{$t('market.creates')}</div>
			<ul class="mt-1 space-y-1 text-fg-muted">
				{#if preview.creates.forms.length}
					<li>
						{$t('market.createsForms', { values: { list: preview.creates.forms.join('、') } })}
					</li>
				{/if}
				{#if preview.creates.layouts.length}
					<li>
						{$t('market.createsLayouts', {
							values: { list: preview.creates.layouts.join('、') }
						})}
					</li>
				{/if}
				{#if preview.creates.placements.length}
					<li>
						{$t('market.createsPlacements', {
							values: {
								list: preview.creates.placements
									.map((p) => describeSlot(p.slot_id, lang).label)
									.join('、')
							}
						})}
					</li>
				{/if}
				{#if preview.creates.pages.length}
					<li>
						{$t('market.createsPages', { values: { list: preview.creates.pages.join('、') } })}
					</li>
				{/if}
				{#if (preview.creates.site_bindings?.length ?? 0) > 0}
					{#each preview.creates.site_bindings ?? [] as sb (sb.binding_key)}
						{@const desc = describeSiteBinding(sb, lang)}
						<li>
							{$t('market.wizard.siteBindingsItem', {
								values: { key: desc.bindingKey, summary: desc.exposures.join(' · ') }
							})}
						</li>
					{/each}
				{/if}
				{#if !hasCreates}
					<li>{$t('market.createsNothing')}</li>
				{/if}
			</ul>
		</div>
	</div>
{/snippet}

<style>
	.btn-inline {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
