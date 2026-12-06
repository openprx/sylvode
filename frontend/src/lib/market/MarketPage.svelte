<svelte:options runes />

<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import ArrowUpCircle from '@lucide/svelte/icons/arrow-up-circle';
	import Upload from '@lucide/svelte/icons/upload';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Segmented from '#lib/ui/segmented/Segmented.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Tabs from '#lib/ui/tabs/Tabs.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import { authStore } from '#lib/stores/auth.js';
	import { workspacesApi } from '#lib/api/workspaces.js';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import {
		marketApi,
		marketDetailApi,
		type Installation,
		type PackageDetail,
		type PackageSummary
	} from './api';
	import CatalogueBrowser from './CatalogueBrowser.svelte';
	import InstallationsPage, { type InstallationFocusTarget } from './InstallationsPage.svelte';
	import InstallWizardModal from './InstallWizardModal.svelte';
	import type { Role } from './index-logic';
	import { KINDS, pickText, type Kind } from './logic';
	import PackageDetailView from './PackageDetail.svelte';
	import PrivateLibraryPanel from './PrivateLibraryPanel.svelte';
	import PublicTab from './PublicTab.svelte';
	import PublisherKeysDrawer from './PublisherKeysDrawer.svelte';
	import { detectUpgradeCandidate, friendlyPackageTitle, scenarioBadges } from './scenario-meta';
	import UploadPackageModal from './UploadPackageModal.svelte';

	/**
	 * The workspace Plugin Center:
	 * - Discover (built-in and workspace packages with scenario chips and quick install)
	 * - Public (plugins from configured public index sources)
	 * - Private & Uploads (workspace `.svpkg` uploads, quota, publisher keys, delete unused)
	 * - Installed (active installations, upgrades, management drawer, smart enable/disable)
	 * - Developers (plugin API catalogue)
	 */
	let { workspaceId }: { workspaceId: string } = $props();

	type Tab = 'discover' | 'public' | 'private' | 'installed' | 'developers';
	const VALID_TABS: readonly Tab[] = ['discover', 'public', 'private', 'installed', 'developers'];
	function parseTab(raw: string | null): Tab {
		return raw && (VALID_TABS as readonly string[]).includes(raw) ? (raw as Tab) : 'discover';
	}

	const initialInstallParam = page.url.searchParams.get('installation');
	let tab = $state<Tab>(
		initialInstallParam ? 'installed' : parseTab(page.url.searchParams.get('tab'))
	);
	let lastUrlTab = $state<string | null>(page.url.searchParams.get('tab'));
	let lastUrlInstallation = $state<string | null>(initialInstallParam);
	let kind = $state<Kind | 'all'>('all');
	let query = $state('');
	let loading = $state(true);
	let packages = $state.raw<PackageSummary[]>([]);
	let allPackages = $state.raw<PackageSummary[]>([]);
	let failed = $state(false);

	/** Installed package keys; the installations list is answered to administrators only. */
	let admin = $state(false);
	let role = $state<Role>('member');
	let installations = $state.raw<Installation[]>([]);
	let installedKeys = $state.raw<Set<string>>(new Set());

	let detail = $state.raw<PackageDetail | null>(null);
	let detailTitle = $state('');
	let detailLoading = $state(false);
	let detailError = $state<string | null>(null);
	let detailTarget = $state<PackageSummary | null>(null);
	let detailOpen = $state(false);
	let detailToken = 0;

	let wizardOpen = $state(false);
	let wizardDigest = $state<string | null>(null);

	let uploadOpen = $state(false);
	let keysOpen = $state(false);
	let refreshKey = $state(0);

	let focusNonce = 0;
	let focusTarget = $state<InstallationFocusTarget | null>(
		initialInstallParam
			? { installationId: initialInstallParam, action: 'manage', nonce: ++focusNonce }
			: null
	);

	const lang = $derived($locale ?? 'zh');

	let searchToken = 0;
	let probeToken = 0;
	let probeInFlight: { includeAll: boolean; promise: Promise<void> } | null = null;
	let probeLoadedAll = false;

	async function search() {
		const token = ++searchToken;
		loading = true;
		const response = await marketApi.packages(workspaceId, {
			...(kind !== 'all' ? { kind } : {}),
			q: query.trim()
		});
		if (token !== searchToken) return;
		loading = false;
		failed = response.code !== 0;
		packages = response.data?.items ?? [];
		if (failed) toast.error(describeResult(response, get(t)('market.loadFailed')));
	}

	$effect(() => {
		const urlTab = page.url.searchParams.get('tab');
		const urlInstallation = page.url.searchParams.get('installation');
		if (urlInstallation && urlInstallation !== lastUrlInstallation) {
			lastUrlInstallation = urlInstallation;
			tab = 'installed';
			focusTarget = {
				installationId: urlInstallation,
				action: 'manage',
				nonce: ++focusNonce
			};
			return;
		}
		if (!urlInstallation) {
			lastUrlInstallation = null;
		}
		if (urlTab !== lastUrlTab) {
			lastUrlTab = urlTab;
			tab = parseTab(urlTab);
		}
	});

	function setTab(next: Tab, clearInstallationParam = true) {
		tab = next;
		const url = new URL(page.url.href);
		if (next === 'discover') url.searchParams.delete('tab');
		else url.searchParams.set('tab', next);
		if (clearInstallationParam) {
			url.searchParams.delete('installation');
			lastUrlInstallation = null;
		}
		lastUrlTab = url.searchParams.get('tab');
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- preserving current route while updating ?tab=
		void goto(`${url.pathname}${url.search}${url.hash}`, { replaceState: true });
	}

	function probeInstalled(includeAllPackages = true, force = false): Promise<void> {
		if (!force && probeInFlight && (!includeAllPackages || probeInFlight.includeAll)) {
			return probeInFlight.promise;
		}
		const token = ++probeToken;
		const promise = (async () => {
			const [list, allPkgs] = await Promise.all([
				marketApi.list(workspaceId),
				includeAllPackages
					? marketApi.listPackages(workspaceId, { per_page: 200 })
					: Promise.resolve(null)
			]);
			if (token !== probeToken) return;
			admin = list.code === 0;
			const activeItems = (list.data?.items ?? []).filter((i) => i.status !== 'revoked');
			installations = activeItems;
			installedKeys = new Set(activeItems.map((i) => i.package_key));
			if (allPkgs && allPkgs.code === 0 && allPkgs.data) {
				allPackages = allPkgs.data.items;
				probeLoadedAll = true;
			}
		})().finally(() => {
			if (probeInFlight?.promise === promise) probeInFlight = null;
		});
		probeInFlight = { includeAll: includeAllPackages, promise };
		return promise;
	}

	function upgradeVersionFor(packageKey: string): string | null {
		const catalog = allPackages.length > 0 ? allPackages : packages;
		for (const inst of installations) {
			if (inst.package_key !== packageKey) continue;
			const candidate = detectUpgradeCandidate(inst, catalog, null);
			if (candidate) return candidate.version;
		}
		return null;
	}

	function openInstallationAction(pkg: PackageSummary, action: 'manage' | 'upgrade') {
		const catalog = allPackages.length > 0 ? allPackages : packages;
		const matching =
			action === 'upgrade'
				? (installations.find(
						(i) => i.package_key === pkg.package_key && detectUpgradeCandidate(i, catalog, null)
					) ??
					installations.find((i) => i.package_key === pkg.package_key) ??
					null)
				: ((pkg.installation_id ? installations.find((i) => i.id === pkg.installation_id) : null) ??
					installations.find((i) => i.package_key === pkg.package_key) ??
					null);
		focusTarget = {
			installationId: matching?.id ?? pkg.installation_id,
			packageKey: pkg.package_key,
			action,
			nonce: ++focusNonce
		};
		setTab('installed');
	}

	async function probeRole() {
		const userId = get(authStore).user?.id;
		const members = await workspacesApi.getMembers(workspaceId);
		role = members.data?.items.find((member) => member.user_id === userId)?.role ?? 'member';
	}

	onMount(() => {
		// When landing directly on the Installed tab, InstallationsPage fetches packages itself;
		// only fetch allPackages here when Discover needs upgrade badges.
		void probeInstalled(tab === 'discover');
		void probeRole();
	});

	// Search runs only when Discover is active: immediately on kind/tab switch, debounced on typing.
	$effect(() => {
		const isDiscover = tab === 'discover';
		void kind;
		const text = query;
		if (!isDiscover) return;
		const timer = setTimeout(
			() => {
				untrack(() => {
					void search();
					if (!probeLoadedAll && allPackages.length === 0) void probeInstalled(true);
				});
			},
			text === '' ? 0 : 300
		);
		return () => clearTimeout(timer);
	});

	async function openDetail(pkg: PackageSummary) {
		const token = ++detailToken;
		detailTarget = pkg;
		detailTitle = friendlyPackageTitle(pkg, lang);
		detail = null;
		detailError = null;
		detailLoading = true;
		detailOpen = true;
		const response = await marketDetailApi.package(workspaceId, pkg.digest);
		if (token !== detailToken) return;
		detailLoading = false;
		if (response.code !== 0 || !response.data) {
			detailError = describeResult(response, get(t)('market.detailLoadFailed'));
			return;
		}
		detail = response.data;
		detailTitle = friendlyPackageTitle(response.data, lang);
	}

	function openInstallWizard(digest: string) {
		detailOpen = false;
		wizardDigest = digest;
		wizardOpen = true;
	}

	function refreshAll() {
		refreshKey += 1;
		if (tab === 'discover') void search();
		void probeInstalled(tab === 'discover', true);
	}

	/** Called when InstallationsPage mutates state itself: sync MarketPage state without bouncing refreshKey. */
	function refreshFromInstallations() {
		void probeInstalled(false, true);
	}

	function kindName(value: string): string {
		const key = `market.kindOne.${value}`;
		const text = get(t)(key);
		return text === key ? value : text;
	}

	const kindOptions = $derived([
		{ value: 'all' as const, label: $t('market.kindAll') },
		...KINDS.map((value) => ({ value, label: $t(`market.kind.${value}`) }))
	]);
	const tabOptions = $derived([
		{ value: 'discover' as const, label: $t('market.tabDiscover') },
		{ value: 'public' as const, label: $t('market.tabPublic') },
		{ value: 'private' as const, label: $t('market.tabPrivate') },
		{ value: 'installed' as const, label: $t('market.tabInstalled') },
		{ value: 'developers' as const, label: $t('market.tabDevelopers') }
	]);
	const sorted = $derived(
		[...packages].sort((a, b) =>
			friendlyPackageTitle(a, lang).localeCompare(friendlyPackageTitle(b, lang))
		)
	);
</script>

<div class="space-y-6" data-market-page>
	<div class="flex flex-wrap items-start justify-between gap-4">
		<div>
			<h1 class="text-page font-semibold text-fg">{$t('market.marketTitle')}</h1>
			<p class="mt-1 max-w-2xl text-support text-fg-muted">{$t('market.marketLead')}</p>
		</div>
		{#if admin}
			<div class="flex flex-wrap items-center gap-2">
				<Button
					variant="secondary"
					size="sm"
					onclick={() => (keysOpen = true)}
					data-market-header-keys-btn
				>
					<span class="btn-inline">
						<KeyRound size={14} aria-hidden="true" />
						{$t('market.keys.manageButton')}
					</span>
				</Button>
				<Button
					variant="primary"
					size="sm"
					onclick={() => (uploadOpen = true)}
					data-market-header-upload-btn
				>
					<span class="btn-inline">
						<Upload size={14} aria-hidden="true" />
						{$t('market.upload.headerButton')}
					</span>
				</Button>
			</div>
		{/if}
	</div>

	<Tabs
		label={$t('market.marketTitle')}
		tabs={tabOptions}
		value={tab}
		onchange={(value) => {
			setTab(value);
		}}
	>
		{#if tab === 'discover'}
			<div class="mb-6 flex flex-wrap items-end gap-3">
				<div class="min-w-64 flex-1">
					<TextField
						label={$t('market.searchLabel')}
						placeholder={$t('market.searchPlaceholder')}
						bind:value={query}
						spellcheck={false}
					/>
				</div>
				<Segmented
					label={$t('market.kindLabel')}
					options={kindOptions}
					value={kind}
					onchange={(value) => (kind = value)}
					width={520}
					overflow="scroll"
				/>
			</div>

			{#if loading}
				<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
					{$t('market.loading')}
				</div>
			{:else if sorted.length === 0}
				<div class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
					{failed ? $t('market.loadFailed') : $t('market.searchEmpty')}
				</div>
			{:else}
				<ul class="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
					{#each sorted as pkg (pkg.digest)}
						{@const isInstalled = installedKeys.has(pkg.package_key) || pkg.installed === true}
						{@const upgradeVersion = isInstalled ? upgradeVersionFor(pkg.package_key) : null}
						{@const badges = scenarioBadges({ kind: pkg.kind, custom_code: pkg.custom_code }, lang)}
						<li
							class="flex flex-col gap-3 rounded-card border border-line bg-raised p-4"
							data-market-package={pkg.package_key}
						>
							<div class="flex items-start justify-between gap-2">
								<div class="min-w-0">
									<div class="truncate text-label font-semibold text-fg">
										{friendlyPackageTitle(pkg, lang)}
									</div>
									<div class="mono truncate text-meta text-fg-muted">
										{pkg.package_key} · v{pkg.version}
									</div>
								</div>
								{#if isInstalled}
									<StatusChip tone="success">{$t('market.installedBadge')}</StatusChip>
								{/if}
							</div>
							<p class="line-clamp-2 min-h-8 text-support text-fg-muted">
								{pickText(pkg.summary, lang) || $t('market.noSummary')}
							</p>
							<div class="flex flex-wrap items-center gap-1.5 text-meta">
								<StatusChip>{kindName(pkg.kind)}</StatusChip>
								<StatusChip>{$t(`market.tier.${pkg.tier}`)}</StatusChip>
								{#each badges as badge (badge.key)}
									<StatusChip tone={badge.tone}>{badge.label}</StatusChip>
								{/each}
							</div>
							<div
								class="mt-auto flex flex-wrap items-center justify-end gap-2 border-t border-line pt-3"
							>
								<Button
									variant={isInstalled ? 'text' : 'secondary'}
									size="sm"
									onclick={() => void openDetail(pkg)}
								>
									{$t('market.details')}
								</Button>
								{#if admin}
									{#if isInstalled}
										<Button
											variant="secondary"
											size="sm"
											onclick={() => openInstallationAction(pkg, 'manage')}
											data-market-card-manage
										>
											{$t('market.manageShort')}
										</Button>
										{#if upgradeVersion}
											<Button
												variant="primary"
												size="sm"
												onclick={() => openInstallationAction(pkg, 'upgrade')}
												data-market-card-upgrade
											>
												<span class="btn-inline">
													<ArrowUpCircle size={14} aria-hidden="true" />
													{$t('market.upgrade.buttonToVersion', {
														values: { version: upgradeVersion }
													})}
												</span>
											</Button>
										{:else}
											<Button
												variant="text"
												size="sm"
												onclick={() => openInstallWizard(pkg.digest)}
												data-market-card-install
											>
												{$t('market.installToOtherProject')}
											</Button>
										{/if}
									{:else}
										<Button
											variant="primary"
											size="sm"
											onclick={() => openInstallWizard(pkg.digest)}
											data-market-card-install
										>
											{$t('market.install')}
										</Button>
									{/if}
								{/if}
							</div>
						</li>
					{/each}
				</ul>
			{/if}
		{:else if tab === 'public'}
			<PublicTab {workspaceId} {role} onimported={(digest) => openInstallWizard(digest)} />
		{:else if tab === 'private'}
			<PrivateLibraryPanel
				{workspaceId}
				{role}
				{refreshKey}
				oninstall={(digest) => openInstallWizard(digest)}
				onmanage={() => setTab('installed')}
				ondetail={(pkg) => void openDetail(pkg)}
				ondeleted={refreshAll}
			/>
		{:else if tab === 'developers'}
			<CatalogueBrowser />
		{:else}
			<InstallationsPage
				{workspaceId}
				{role}
				{refreshKey}
				{focusTarget}
				onfocusconsumed={() => (focusTarget = null)}
				embedded
				onchanged={refreshFromInstallations}
			/>
		{/if}
	</Tabs>
</div>

<Modal
	bind:open={detailOpen}
	title={detail ? friendlyPackageTitle(detail, lang) : detailTitle}
	maxWidthClass="max-w-2xl"
	onclose={() => {
		detailToken += 1;
		detail = null;
		detailError = null;
		detailLoading = false;
	}}
>
	{#if detailLoading}
		<div class="space-y-3 py-2" data-testid="market-detail-loading">
			<Skeleton width="55%" height="20px" label={$t('market.loading')} />
			<Skeleton width="100%" height="14px" />
			<Skeleton width="85%" height="14px" />
			<Skeleton width="70%" height="14px" />
		</div>
	{:else if detailError}
		<StateBlock
			kind="loadFailed"
			message={detailError}
			action={detailTarget
				? { run: () => detailTarget && void openDetail(detailTarget) }
				: undefined}
		/>
	{:else if detail}
		<PackageDetailView
			{detail}
			canInstall={admin}
			oninstall={() => detail && openInstallWizard(detail.digest)}
		/>
	{/if}
</Modal>

<InstallWizardModal
	bind:open={wizardOpen}
	{workspaceId}
	initialDigest={wizardDigest}
	isAdmin={admin}
	oninstalled={refreshAll}
	onviewinstalled={() => {
		setTab('installed');
	}}
/>

<UploadPackageModal
	bind:open={uploadOpen}
	{workspaceId}
	onuploaded={refreshAll}
	oninstall={(digest) => openInstallWizard(digest)}
	onopenkeys={() => (keysOpen = true)}
/>

<PublisherKeysDrawer bind:open={keysOpen} {workspaceId} {role} onchanged={refreshAll} />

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
