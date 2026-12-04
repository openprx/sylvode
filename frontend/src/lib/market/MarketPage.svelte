<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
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
	import InstallationsPage from './InstallationsPage.svelte';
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

	let tab = $state<Tab>(parseTab(page.url.searchParams.get('tab')));
	let lastUrlTab = $state<string | null>(page.url.searchParams.get('tab'));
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
	let detailOpen = $state(false);

	let wizardOpen = $state(false);
	let wizardDigest = $state<string | null>(null);

	let uploadOpen = $state(false);
	let keysOpen = $state(false);
	let refreshKey = $state(0);

	const lang = $derived($locale ?? 'zh');

	let searchToken = 0;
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
		if (urlTab !== lastUrlTab) {
			lastUrlTab = urlTab;
			tab = parseTab(urlTab);
		}
	});

	function setTab(next: Tab) {
		tab = next;
		const url = new URL(page.url.href);
		if (next === 'discover') url.searchParams.delete('tab');
		else url.searchParams.set('tab', next);
		lastUrlTab = url.searchParams.get('tab');
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- preserving current route while updating ?tab=
		void goto(`${url.pathname}${url.search}${url.hash}`, { replaceState: true });
	}

	async function probeInstalled() {
		const [list, allPkgs] = await Promise.all([
			marketApi.list(workspaceId),
			marketApi.listPackages(workspaceId, { per_page: 200 })
		]);
		admin = list.code === 0;
		const activeItems = (list.data?.items ?? []).filter((i) => i.status !== 'revoked');
		installations = activeItems;
		installedKeys = new Set(activeItems.map((i) => i.package_key));
		if (allPkgs.code === 0 && allPkgs.data) {
			allPackages = allPkgs.data.items;
		}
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

	async function probeRole() {
		const userId = get(authStore).user?.id;
		const members = await workspacesApi.getMembers(workspaceId);
		role = members.data?.items.find((member) => member.user_id === userId)?.role ?? 'member';
	}

	onMount(() => {
		void probeInstalled();
		void probeRole();
	});

	// Search runs on kind change at once and on typing after a pause.
	$effect(() => {
		void kind;
		const text = query;
		const timer = setTimeout(() => void search(), text === '' ? 0 : 300);
		return () => clearTimeout(timer);
	});

	async function openDetail(pkg: PackageSummary) {
		const response = await marketDetailApi.package(workspaceId, pkg.digest);
		if (response.code !== 0 || !response.data) {
			toast.error(describeResult(response, get(t)('market.detailLoadFailed')));
			return;
		}
		detail = response.data;
		detailOpen = true;
	}

	function openInstallWizard(digest: string) {
		detailOpen = false;
		wizardDigest = digest;
		wizardOpen = true;
	}

	function refreshAll() {
		refreshKey += 1;
		void search();
		void probeInstalled();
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
											onclick={() => setTab('installed')}
											data-market-card-manage
										>
											{$t('market.manageShort')}
										</Button>
										{#if upgradeVersion}
											<Button
												variant="primary"
												size="sm"
												onclick={() => setTab('installed')}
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
			<InstallationsPage {workspaceId} {role} {refreshKey} embedded onchanged={refreshAll} />
		{/if}
	</Tabs>
</div>

<Modal
	bind:open={detailOpen}
	title={detail ? friendlyPackageTitle(detail, lang) : ''}
	maxWidthClass="max-w-2xl"
	onclose={() => (detail = null)}
>
	{#if detail}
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
