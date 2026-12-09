<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import ArrowRight from '@lucide/svelte/icons/arrow-right';
	import Download from '@lucide/svelte/icons/download';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Checkbox from '#lib/ui/checkbox/Checkbox.svelte';
	import SecurityWarning from '#lib/ui/security-warning/SecurityWarning.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import {
		allRequests,
		confirmedFor,
		grantsFor,
		marketApi,
		type BindChoice,
		type InstallPreview,
		type Installation,
		type PackageSummary
	} from './api';
	import { describeArea, describeCapability } from './capability-labels';
	import { indexApi, type IndexPluginDetail, type IndexVersion } from './index-api';
	import { fingerprint, trustPlan, type Role } from './index-logic';
	import { groupRequests, riskTone } from './logic';
	import { describeSlot, friendlyPackageTitle, type UpgradeCandidate } from './scenario-meta';

	let {
		open = $bindable(false),
		workspaceId,
		role,
		installation,
		pkg = null,
		candidate,
		onupgraded
	}: {
		open?: boolean;
		workspaceId: string;
		role: Role;
		installation: Installation;
		pkg?: PackageSummary | null;
		candidate: UpgradeCandidate;
		onupgraded?: (updated: Installation) => void;
	} = $props();

	const lang = $derived($locale ?? 'zh');
	const sep = $derived(lang.startsWith('zh') ? '、' : ', ');
	const displayName = $derived(
		friendlyPackageTitle(pkg ?? { package_key: installation.package_key }, lang)
	);

	const activeGen = $derived(
		installation.generations.find((g) => g.generation === installation.active_generation) ?? null
	);
	const currentVersion = $derived(activeGen?.package.version ?? '-');

	let phase = $state<'loading' | 'import_confirm' | 'importing' | 'ready' | 'applying' | 'error'>(
		'loading'
	);
	let errorMessage = $state<string | null>(null);

	// For public index upgrades that haven't been imported yet.
	let indexDetail = $state.raw<IndexPluginDetail | null>(null);
	let indexVersion = $state.raw<IndexVersion | null>(null);
	let trustChecked = $state(false);

	// Resolved target package digest + preview.
	let targetDigest = $state<string | null>(null);
	let preview = $state.raw<InstallPreview | null>(null);
	let ticked = $state<boolean[]>([]);
	let destructiveAck = $state(false);
	let changedNotice = $state(false);

	let initToken = 0;

	const plan = $derived(
		indexDetail && indexVersion ? trustPlan(indexDetail, indexVersion, role) : null
	);

	const newRequests = $derived(preview ? preview.requests.filter((r) => r.new) : []);
	const hasDestructiveChecked = $derived(
		Boolean(
			preview &&
			preview.requests.some(
				(req, idx) =>
					ticked[idx] === true &&
					(req.risk === 'destructive' || req.risk === 'admin' || req.risk === 'secret')
			)
		)
	);

	function currentBindMap(): Record<string, BindChoice> {
		const raw = activeGen?.bind_map ?? {};
		const out: Record<string, BindChoice> = {};
		for (const [key, value] of Object.entries(raw)) {
			if (value && typeof value.form_id === 'string' && value.form_id) {
				out[key] = { form_id: value.form_id };
			} else {
				out[key] = { create: true };
			}
		}
		return out;
	}

	function scopeBody() {
		return installation.scope.kind === 'project' && installation.scope.project_id
			? { kind: 'project' as const, project_id: installation.scope.project_id }
			: { kind: 'workspace' as const };
	}

	let wasOpen = false;
	$effect(() => {
		const isOpen = open;
		if (isOpen && !wasOpen) {
			wasOpen = true;
			untrack(() => {
				void start();
			});
		} else if (!isOpen) {
			wasOpen = false;
		}
	});

	async function start() {
		const token = ++initToken;
		phase = 'loading';
		errorMessage = null;
		changedNotice = false;
		indexDetail = null;
		indexVersion = null;
		trustChecked = false;
		preview = null;
		targetDigest = null;
		destructiveAck = false;

		if (candidate.source === 'workspace') {
			targetDigest = candidate.digest;
			await loadUpgradePreview(candidate.digest, token);
			return;
		}

		// Public index source: inspect version to check whether already imported or needs import.
		const detailRes = await indexApi.plugin(
			workspaceId,
			candidate.origin.source,
			candidate.origin.plugin_id
		);
		if (token !== initToken) return;
		if (detailRes.code !== 0 || !detailRes.data) {
			phase = 'error';
			errorMessage = describeResult(detailRes, get(t)('market.index.detailFailed'));
			return;
		}
		const found =
			detailRes.data.versions.find((v) => v.version === candidate.version) ??
			detailRes.data.versions.find((v) => v.version === detailRes.data?.latest_compatible) ??
			null;
		if (!found) {
			phase = 'error';
			errorMessage = get(t)('market.upgrade.versionMissing');
			return;
		}
		indexDetail = detailRes.data;
		indexVersion = found;

		if (found.imported_digest) {
			targetDigest = found.imported_digest;
			await loadUpgradePreview(found.imported_digest, token);
			return;
		}

		const tp = trustPlan(detailRes.data, found, role);
		if (tp.canImport && !tp.needsTrust) {
			// Publisher key is already pinned: import automatically to give true 1-click UX.
			await performImport(detailRes.data, found, undefined, token);
		} else {
			// Needs owner trust confirmation or shows why it's blocked.
			phase = 'import_confirm';
		}
	}

	async function performImport(
		detail: IndexPluginDetail,
		ver: IndexVersion,
		trustKeyId?: string,
		token = initToken
	) {
		phase = 'importing';
		errorMessage = null;
		const res = await indexApi.import(workspaceId, {
			source: detail.source,
			plugin_id: detail.id,
			version: ver.version,
			...(trustKeyId ? { trust_key_id: trustKeyId } : {})
		});
		if (token !== initToken) return;
		if (res.code !== 0 || !res.data) {
			phase = 'error';
			errorMessage = describeResult(res, get(t)('market.index.importFailed'));
			return;
		}
		targetDigest = res.data.digest;
		await loadUpgradePreview(res.data.digest, token);
	}

	async function loadUpgradePreview(digest: string, token = initToken) {
		phase = 'loading';
		const res = await marketApi.preview(workspaceId, {
			package_digest: digest,
			scope: scopeBody(),
			bind_map: currentBindMap()
		});
		if (token !== initToken) return;
		if (res.code !== 0 || !res.data) {
			phase = 'error';
			errorMessage = describeResult(res, get(t)('market.previewFailed'));
			return;
		}
		preview = res.data;
		ticked = allRequests(res.data.requests);
		destructiveAck = false;
		phase = 'ready';
	}

	async function confirmUpgrade() {
		if (!targetDigest || !preview || !preview.valid || phase !== 'ready') return;
		if (hasDestructiveChecked && !destructiveAck) return;

		phase = 'applying';
		changedNotice = false;

		// Check if a pending generation for this target digest already exists.
		const existingPending = installation.generations.find(
			(g) => g.status === 'pending' && g.package.digest === targetDigest
		);

		if (!existingPending) {
			const upRes = await marketApi.upgrade(installation.id, {
				package_digest: targetDigest,
				bind_map: currentBindMap(),
				preview_digest: preview.preview_digest
			});
			if (upRes.error_code === 'installation_preview_stale') {
				changedNotice = true;
				await loadUpgradePreview(targetDigest);
				return;
			}
			if (upRes.code !== 0) {
				phase = 'ready';
				toast.error(describeResult(upRes, get(t)('market.upgrade.failed')));
				return;
			}
		}

		const revRes = await marketApi.review(installation.id);
		if (revRes.code !== 0 || !revRes.data) {
			phase = 'error';
			errorMessage = describeResult(revRes, get(t)('market.upgrade.failed'));
			return;
		}

		const rev = revRes.data;
		const selectedMap = new Set(
			preview.requests
				.filter((_, idx) => ticked[idx] === true)
				.map((r) => `${r.capability}|${r.form_bind ?? ''}|${r.selector.form ?? ''}`)
		);
		const reviewTicked = rev.requests.map((r) =>
			selectedMap.has(`${r.capability}|${r.form_bind ?? ''}|${r.selector.form ?? ''}`)
		);

		const appRes = await marketApi.approve(
			installation.id,
			rev.generation,
			rev.preview_digest,
			grantsFor(rev.requests, reviewTicked),
			confirmedFor(rev.requests, reviewTicked)
		);
		if (appRes.error_code === 'installation_preview_stale') {
			changedNotice = true;
			await loadUpgradePreview(targetDigest);
			return;
		}
		if (appRes.code !== 0 || !appRes.data) {
			phase = 'ready';
			toast.error(describeResult(appRes, get(t)('market.upgrade.failed')));
			return;
		}

		toast.success(
			get(t)('market.upgrade.successToast', {
				values: {
					name: displayName,
					version: candidate.version
				}
			})
		);
		open = false;
		onupgraded?.(appRes.data);
	}
</script>

<Modal
	bind:open
	title={$t('market.upgrade.title', {
		values: { name: displayName }
	})}
	maxWidthClass="max-w-2xl"
	onclose={() => (open = false)}
>
	<div class="space-y-4" data-market-upgrade-modal>
		<div class="flex flex-wrap items-center gap-2 rounded-card border border-line bg-surface p-3">
			<span class="text-support font-medium text-fg">
				{displayName}
			</span>
			<StatusChip>v{currentVersion}</StatusChip>
			<ArrowRight size={14} class="text-fg-muted" aria-hidden="true" />
			<StatusChip tone="success">v{candidate.version}</StatusChip>
			<StatusChip>
				{candidate.source === 'workspace'
					? $t('market.upgrade.sourceWorkspace')
					: $t('market.upgrade.sourcePublic', { values: { source: candidate.origin.source } })}
			</StatusChip>
		</div>

		{#if phase === 'loading'}
			<div class="rounded-card border border-line bg-surface p-6 text-support text-fg-muted">
				{$t('market.upgrade.preparing')}
			</div>
		{:else if phase === 'importing'}
			<div class="rounded-card border border-line bg-surface p-6 text-support text-fg-muted">
				<span class="btn-inline">
					<Download size={16} aria-hidden="true" />
					{$t('market.upgrade.importingFromIndex', { values: { version: candidate.version } })}
				</span>
			</div>
		{:else if phase === 'error'}
			<TipBar tone="danger" action={{ label: $t('market.retry'), run: () => void start() }}>
				{errorMessage ?? $t('market.upgrade.failed')}
			</TipBar>
		{:else if phase === 'import_confirm' && indexDetail && indexVersion && plan}
			<div class="space-y-3 rounded-card border border-warning bg-surface p-4">
				<div class="text-label font-semibold text-fg">{$t('market.upgrade.trustKeyHeading')}</div>
				{#if plan.keyChange && plan.key}
					{@const newFp = fingerprint(plan.key.key_id)}
					<SecurityWarning tone="danger" title={$t('market.index.keyChangeTitle')}>
						<p>
							{$t('market.index.keyChangeBody', {
								values: { publisher: indexDetail.publisher.id }
							})}
						</p>
						<p class="mt-2 text-meta">
							{$t('market.index.keyOld')}
							{#each plan.pinnedKeyIds as oldId (oldId)}
								{@const oldFp = fingerprint(oldId)}
								<span class="mono ml-1">{oldFp.algorithm} {oldFp.groups}</span>
							{/each}
						</p>
						<p class="mt-1 text-meta">
							{$t('market.index.keyNew')}
							<span class="mono ml-1">{newFp.algorithm} {newFp.groups}</span>
						</p>
					</SecurityWarning>
				{:else if plan.key}
					{@const fp = fingerprint(plan.key.key_id)}
					<div class="mono text-meta text-fg-muted">
						{fp.algorithm ? `${fp.algorithm}: ` : ''}{fp.groups}
					</div>
				{/if}
				{#if plan.canImport && plan.needsTrust && plan.key}
					{#if !plan.keyChange}
						<p class="text-support text-fg-muted">
							{$t('market.index.untrustedBody', {
								values: { publisher: indexDetail.publisher.id }
							})}
						</p>
					{/if}
					<Checkbox
						checked={trustChecked}
						label={$t('market.index.trustTick', {
							values: { publisher: indexDetail.publisher.id }
						})}
						onchange={(event) => (trustChecked = event.currentTarget.checked)}
					/>
				{:else if plan.blocked === 'owner_only'}
					<TipBar tone="warning">{$t('market.index.ownerOnlyNote')}</TipBar>
				{:else}
					<TipBar tone="danger">{$t('market.index.reasonKeyRevoked')}</TipBar>
				{/if}
			</div>
		{:else if preview}
			{#if changedNotice}
				<TipBar tone="warning">{$t('market.previewChanged')}</TipBar>
			{/if}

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

			<TipBar tone="neutral">{$t('market.upgrade.hotSwapNote')}</TipBar>

			{#if newRequests.length > 0}
				<div
					class="rounded-card border border-warning bg-surface p-3"
					data-market-upgrade-new-perms
				>
					<div class="text-support font-semibold text-fg">
						{$t('market.upgrade.newPermissionsTitle', { values: { count: newRequests.length } })}
					</div>
					<ul class="mt-2 space-y-1.5 text-support">
						{#each newRequests as req (`${req.capability}|${req.form_bind ?? ''}|${JSON.stringify(req.selector)}`)}
							<li class="flex flex-wrap items-center gap-2">
								<StatusChip tone="warning">{$t('market.newRequest')}</StatusChip>
								<span class="text-fg">{describeCapability(req.capability, lang)}</span>
								<StatusChip tone={riskTone(req.risk)}>{$t(`market.risk.${req.risk}`)}</StatusChip>
							</li>
						{/each}
					</ul>
				</div>
			{:else}
				<TipBar tone="success">{$t('market.upgrade.noNewPermissions')}</TipBar>
			{/if}

			{#if preview.creates.placements.length > 0 || preview.creates.pages.length > 0}
				<div class="space-y-1.5 rounded-card border border-line bg-surface p-3 text-support">
					<div class="font-medium text-fg">{$t('market.upgrade.surfaceChanges')}</div>
					{#if preview.creates.placements.length > 0}
						<div class="text-meta text-fg-muted">
							{$t('market.createsPlacements', {
								values: {
									list: preview.creates.placements
										.map((p) => describeSlot(p.slot_id, lang).label)
										.join(sep)
								}
							})}
						</div>
					{/if}
					{#if preview.creates.pages.length > 0}
						<div class="text-meta text-fg-muted">
							{$t('market.createsPages', { values: { list: preview.creates.pages.join(sep) } })}
						</div>
					{/if}
				</div>
			{/if}

			{#if preview.requests.length > 0}
				<section class="space-y-2">
					<div class="text-label font-medium text-fg">{$t('market.upgrade.allPermissions')}</div>
					{#each groupRequests(preview.requests, null) as group (group.area)}
						{@const area = describeArea(group.area, lang)}
						<div class="rounded-card border border-line">
							<header
								class="border-b border-line bg-nav px-3 py-2 text-support font-medium text-fg"
							>
								{area.name}
							</header>
							<ul class="divide-y divide-line">
								{#each group.tiers.flatMap((tier) => tier.items) as { index, request } (index)}
									{@const label = describeCapability(request.capability, lang)}
									<li class="flex items-start gap-3 px-3 py-2.5">
										<Checkbox
											checked={ticked[index] === true}
											onchange={(event) => {
												const checked = event.currentTarget.checked;
												ticked = ticked.map((v, i) => (i === index ? checked : v));
												if (!checked) destructiveAck = false;
											}}
											aria-label={label}
										/>
										<div class="min-w-0 flex-1 text-support">
											<div class="flex flex-wrap items-center gap-2 text-fg">
												<span>{label}</span>
												{#if request.new}
													<StatusChip tone="warning">{$t('market.newRequest')}</StatusChip>
												{/if}
												<StatusChip tone={riskTone(request.risk)}>
													{$t(`market.risk.${request.risk}`)}
												</StatusChip>
											</div>
										</div>
									</li>
								{/each}
							</ul>
						</div>
					{/each}
				</section>
			{/if}

			{#if hasDestructiveChecked}
				<div class="space-y-2 rounded-card border border-danger bg-surface p-3">
					<div class="flex items-start gap-2 text-support font-medium text-danger">
						<ShieldAlert size={16} class="mt-0.5 shrink-0" aria-hidden="true" />
						<span>{$t('market.wizard.highRiskWarning')}</span>
					</div>
					<Checkbox
						checked={destructiveAck}
						label={$t('market.wizard.highRiskCheckbox')}
						onchange={(event) => (destructiveAck = event.currentTarget.checked)}
					/>
				</div>
				{#if !destructiveAck}
					<p class="text-meta text-fg-muted">{$t('market.wizard.highRiskNeedConfirm')}</p>
				{/if}
			{/if}
		{/if}
	</div>

	{#snippet footer()}
		<Button
			variant="text"
			disabled={phase === 'applying' || phase === 'importing'}
			onclick={() => (open = false)}
		>
			{$t('common.cancel')}
		</Button>
		{#if phase === 'import_confirm' && indexDetail && indexVersion && plan?.canImport && plan.key}
			<Button
				variant="primary"
				disabled={!trustChecked}
				onclick={() => void performImport(indexDetail!, indexVersion!, plan!.key!.key_id)}
			>
				{$t('market.upgrade.trustAndImport')}
			</Button>
		{:else if phase === 'ready' || phase === 'applying'}
			<Button
				variant="primary"
				disabled={phase === 'applying' ||
					!preview?.valid ||
					(hasDestructiveChecked && !destructiveAck)}
				onclick={() => void confirmUpgrade()}
				data-market-upgrade-confirm
			>
				{phase === 'applying'
					? $t('market.upgrade.upgrading')
					: $t('market.upgrade.confirmHotSwap')}
			</Button>
		{/if}
	{/snippet}
</Modal>

<style>
	.btn-inline {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
		overflow-wrap: anywhere;
	}
</style>
