<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import Upload from '@lucide/svelte/icons/upload';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import Package from '@lucide/svelte/icons/package';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import DraftsSection from '#lib/project/drafts/DraftsSection.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import ProgressBar from '#lib/ui/progress-bar/ProgressBar.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import {
		WORKSPACE_PACKAGE_LIMIT,
		marketApi,
		type Installation,
		type PackageSummary
	} from './api';
	import { shortHash, type Role } from './index-logic';
	import { pickText } from './logic';
	import { friendlyPackageTitle, liveInstallationsUsingDigest } from './scenario-meta';

	let {
		workspaceId,
		role,
		refreshKey = 0,
		onupload,
		onmanagekeys,
		oninstall,
		ondetail,
		ondeleted
	}: {
		workspaceId: string;
		role: Role;
		refreshKey?: number;
		onupload: () => void;
		onmanagekeys: () => void;
		oninstall: (digest: string) => void;
		ondetail: (pkg: PackageSummary) => void;
		ondeleted?: () => void;
	} = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let allPackages = $state.raw<PackageSummary[]>([]);
	let installations = $state.raw<Installation[]>([]);
	let deletingDigest = $state<string | null>(null);

	const lang = $derived($locale ?? 'zh');
	const isAdmin = $derived(role === 'owner' || role === 'admin');

	/** Workspace-owned packages (uploaded `.svpkg` and imported from public index; built-in excluded). */
	const workspacePackages = $derived(
		allPackages
			.filter((pkg) => pkg.tier !== 'builtin')
			.sort(
				(a, b) => a.package_key.localeCompare(b.package_key) || b.version.localeCompare(a.version)
			)
	);

	async function load() {
		loading = true;
		loadError = null;
		const [pkgRes, instRes] = await Promise.all([
			marketApi.listPackages(workspaceId, { per_page: WORKSPACE_PACKAGE_LIMIT }),
			marketApi.list(workspaceId)
		]);
		loading = false;
		if (pkgRes.code !== 0 || !pkgRes.data) {
			loadError = describeResult(pkgRes, get(t)('market.loadFailed'));
			allPackages = [];
			installations = [];
			return;
		}
		allPackages = pkgRes.data.items;
		installations = instRes.code === 0 ? (instRes.data?.items ?? []) : [];
	}

	onMount(() => {
		void load();
	});

	$effect(() => {
		if (refreshKey > 0) {
			void load();
		}
	});

	function kindName(value: string): string {
		const key = `market.kindOne.${value}`;
		const text = get(t)(key);
		return text === key ? value : text;
	}

	async function removePackage(pkg: PackageSummary) {
		const title = friendlyPackageTitle(pkg, lang);
		const confirmed = await confirmAction({
			tone: 'destructive',
			title: get(t)('market.privateLib.deleteTitle', {
				values: { name: title, version: pkg.version }
			}),
			body: get(t)('market.privateLib.deleteBody', {
				values: { key: pkg.package_key, version: pkg.version }
			}),
			confirmLabel: get(t)('market.privateLib.deleteConfirm')
		});
		if (!confirmed) return;

		deletingDigest = pkg.digest;
		const res = await marketApi.deletePackage(workspaceId, pkg.digest);
		deletingDigest = null;
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('market.privateLib.deleteFailed')));
			return;
		}
		toast.success(
			get(t)('market.privateLib.deletedToast', { values: { name: title, version: pkg.version } })
		);
		await load();
		ondeleted?.();
	}
</script>

<div class="space-y-6" data-market-private-library>
	<div
		class="flex flex-wrap items-start justify-between gap-4 rounded-card border border-line bg-raised p-4"
	>
		<div class="min-w-64 flex-1 space-y-2">
			<div class="text-label font-semibold text-fg">{$t('market.privateLib.quotaTitle')}</div>
			<ProgressBar
				value={workspacePackages.length}
				max={WORKSPACE_PACKAGE_LIMIT}
				valueText={$t('market.privateLib.quotaCount', {
					values: { count: workspacePackages.length, limit: WORKSPACE_PACKAGE_LIMIT }
				})}
				message={$t('market.privateLib.quotaLead')}
			/>
		</div>
		{#if isAdmin}
			<div class="flex flex-wrap items-center gap-2">
				<Button variant="secondary" size="sm" onclick={onmanagekeys} data-market-private-keys-btn>
					<span class="btn-inline">
						<KeyRound size={14} aria-hidden="true" />
						{$t('market.keys.manageButton')}
					</span>
				</Button>
				<Button variant="primary" size="sm" onclick={onupload} data-market-private-upload-btn>
					<span class="btn-inline">
						<Upload size={14} aria-hidden="true" />
						{$t('market.upload.ctaButton')}
					</span>
				</Button>
			</div>
		{/if}
	</div>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-support text-fg-muted">
			{$t('market.loading')}
		</div>
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('market.privateLib.thing')}
			message={loadError}
			action={{ run: () => void load() }}
		/>
	{:else if workspacePackages.length === 0}
		<div class="rounded-card border border-line bg-raised p-10 text-center">
			<Package size={24} class="mx-auto mb-2 text-fg-muted" aria-hidden="true" />
			<div class="text-label font-medium text-fg">{$t('market.privateLib.emptyTitle')}</div>
			<p class="mx-auto mt-1 max-w-md text-support text-fg-muted">
				{$t('market.privateLib.emptyBody')}
			</p>
			{#if isAdmin}
				<div class="mt-4 flex justify-center gap-2">
					<Button variant="primary" size="sm" onclick={onupload}>
						{$t('market.upload.ctaButton')}
					</Button>
					<Button variant="secondary" size="sm" onclick={onmanagekeys}>
						{$t('market.keys.manageButton')}
					</Button>
				</div>
			{/if}
		</div>
	{:else}
		<ul class="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
			{#each workspacePackages as pkg (pkg.digest)}
				{@const using = liveInstallationsUsingDigest(pkg.digest, installations)}
				{@const inUse = using.length > 0}
				<li
					class="flex flex-col gap-3 rounded-card border border-line bg-raised p-4"
					data-market-private-package={pkg.package_key}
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
						{#if inUse}
							<StatusChip tone="success">{$t('market.privateLib.inUseBadge')}</StatusChip>
						{/if}
					</div>

					<p class="line-clamp-2 min-h-8 text-support text-fg-muted">
						{pickText(pkg.summary, lang) || $t('market.noSummary')}
					</p>

					<div class="flex flex-wrap items-center gap-1.5 text-meta">
						<StatusChip>{kindName(pkg.kind)}</StatusChip>
						{#if pkg.origin}
							<StatusChip>
								{$t('market.index.originBadge', { values: { source: pkg.origin.source } })}
							</StatusChip>
						{:else}
							<StatusChip>{$t('market.privateLib.privateBadge')}</StatusChip>
						{/if}
						{#if pkg.custom_code}
							<StatusChip tone="warning">{$t('market.customCodeShort')}</StatusChip>
						{/if}
					</div>

					<div class="mono text-caption text-fg-muted">
						{$t('market.privateLib.digestLabel', { values: { hash: shortHash(pkg.digest) } })}
					</div>

					<div
						class="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3"
					>
						<div class="flex items-center gap-1.5">
							<Button variant="text" size="sm" onclick={() => ondetail(pkg)}>
								{$t('market.details')}
							</Button>
							{#if isAdmin}
								<Button variant="primary" size="sm" onclick={() => oninstall(pkg.digest)}>
									{$t('market.install')}
								</Button>
							{/if}
						</div>
						{#if isAdmin}
							<Button
								variant="text"
								size="sm"
								disabled={inUse || deletingDigest === pkg.digest}
								disabledReason={inUse
									? $t('market.privateLib.inUseDeleteHint', { values: { count: using.length } })
									: undefined}
								onclick={() => void removePackage(pkg)}
								data-market-delete-package={pkg.digest}
							>
								<span class="btn-inline" class:text-danger={!inUse}>
									<Trash2 size={14} aria-hidden="true" />
									{$t('market.privateLib.deleteButton')}
								</span>
							</Button>
						{/if}
					</div>
				</li>
			{/each}
		</ul>
	{/if}

	{#if isAdmin && !loading && !loadError}
		<DraftsSection {workspaceId} kind="package_upload" />
	{/if}
</div>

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
