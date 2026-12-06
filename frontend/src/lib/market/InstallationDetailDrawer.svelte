<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { locale, t } from 'svelte-i18n';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import ArrowUpCircle from '@lucide/svelte/icons/arrow-up-circle';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import { formsApi, type UniversalForm } from '#lib/api/forms.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Tabs from '#lib/ui/tabs/Tabs.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import {
		marketApi,
		marketDetailApi,
		type CallRow,
		type Installation,
		type InvocationRow,
		type PackageDetail,
		type PackageSummary
	} from './api';
	import { describeCapability } from './capability-labels';
	import { shortDate } from './index-logic';
	import { riskTone } from './logic';
	import { friendlyPackageTitle, type UpgradeCandidate } from './scenario-meta';
	import InstallationEgressTab from './InstallationEgressTab.svelte';
	import InstallationJobsTab from './InstallationJobsTab.svelte';
	import InstallationSecretsTab from './InstallationSecretsTab.svelte';
	import InstallationSettingsTab from './InstallationSettingsTab.svelte';

	const KNOWN_OUTCOME_ERRORS = new Set([
		'permission_denied',
		'capability_denied',
		'timeout',
		'egress_denied',
		'secret_not_found',
		'rate_limited',
		'invalid_input',
		'not_found',
		'unauthorized',
		'forbidden',
		'quota_exceeded',
		'plugin_trapped',
		'internal_error'
	]);

	let {
		open = $bindable(false),
		workspaceId,
		installation,
		pkg = null,
		projectName = null,
		upgradeCandidate = null,
		initialTab = 'overview',
		actionBusy = false,
		onupgrade,
		onreview,
		ondisable,
		onenable,
		onuninstall
	}: {
		open?: boolean;
		workspaceId: string;
		installation: Installation;
		pkg?: PackageSummary | null;
		projectName?: string | null;
		upgradeCandidate?: UpgradeCandidate | null;
		initialTab?:
			| 'overview'
			| 'settings'
			| 'secrets'
			| 'egress'
			| 'jobs'
			| 'grants'
			| 'history'
			| 'logs';
		actionBusy?: boolean;
		onupgrade?: () => void;
		onreview?: () => void;
		ondisable?: () => void;
		onenable?: () => void;
		onuninstall?: () => void;
	} = $props();

	type DrawerTab =
		| 'overview'
		| 'settings'
		| 'secrets'
		| 'egress'
		| 'jobs'
		| 'grants'
		| 'history'
		| 'logs';
	let activeTab = $state<DrawerTab>('overview');
	let settingsMounted = $state(false);
	let projectForms = $state.raw<UniversalForm[]>([]);
	let pkgDetail = $state.raw<PackageDetail | null>(null);
	let invocations = $state.raw<InvocationRow[]>([]);
	let calls = $state.raw<CallRow[]>([]);
	let logsLoading = $state(false);
	let logsLoadedForId = $state<string | null>(null);

	let auxToken = 0;
	let logsToken = 0;

	const lang = $derived($locale ?? 'zh');
	const activeGen = $derived(
		installation.generations.find((g) => g.generation === installation.active_generation) ?? null
	);
	const pendingGen = $derived(installation.generations.find((g) => g.status === 'pending') ?? null);
	const currentDigest = $derived(
		activeGen?.package.digest ??
			pendingGen?.package.digest ??
			installation.generations[0]?.package.digest ??
			pkg?.digest ??
			null
	);
	const title = $derived(
		friendlyPackageTitle(pkg ?? { package_key: installation.package_key }, lang)
	);
	const declaredSecretKeys = $derived(
		(pkgDetail?.manifest?.secrets ?? [])
			.map((entry) => (typeof entry === 'string' ? entry : entry?.key))
			.filter((key): key is string => typeof key === 'string' && key.length > 0)
	);

	function outcomeLabel(outcome: string, errorCode: string | null | undefined): string {
		if (errorCode) {
			const normalized = errorCode.trim().toLowerCase();
			if (KNOWN_OUTCOME_ERRORS.has(normalized)) {
				const errKey = `market.outcomeError.${normalized}`;
				const errTranslated = $t(errKey);
				if (errTranslated !== errKey) return errTranslated;
			}
			return errorCode;
		}
		const key = `market.outcome.${outcome}`;
		const translated = $t(key);
		return translated === key ? outcome : translated;
	}

	const siteHref = $derived(
		installation.status === 'active' && installation.site_id && installation.scope.project_id
			? `/workspace/${encodeURIComponent(workspaceId)}/projects/${encodeURIComponent(installation.scope.project_id)}/sites/${encodeURIComponent(installation.site_id)}`
			: null
	);
	const projectHref = $derived(
		installation.scope.project_id
			? `/workspace/${encodeURIComponent(workspaceId)}/projects/${encodeURIComponent(installation.scope.project_id)}`
			: null
	);

	const isRevokedKeyDisabled = $derived(
		installation.status === 'disabled' &&
			(installation.disabled_reason === 'key_revoked' ||
				installation.disabled_reason === 'index_revoked')
	);
	const isApproverLost = $derived(
		installation.status === 'disabled' && installation.disabled_reason === 'approver_lost'
	);

	const tabOptions = $derived([
		{ value: 'overview' as const, label: $t('market.drawer.tabOverview') },
		{ value: 'settings' as const, label: $t('market.drawer.tabSettings') },
		{ value: 'secrets' as const, label: $t('market.drawer.tabSecrets') },
		{ value: 'egress' as const, label: $t('market.drawer.tabEgress') },
		{ value: 'jobs' as const, label: $t('market.drawer.tabJobs') },
		{ value: 'grants' as const, label: $t('market.drawer.tabGrants') },
		{ value: 'history' as const, label: $t('market.drawer.tabHistory') },
		{ value: 'logs' as const, label: $t('market.drawer.tabLogs') }
	]);

	let lastOpenedKey = '';
	$effect(() => {
		const isOpen = open;
		const instId = installation.id;
		const digest = currentDigest;
		const projId = installation.scope.project_id;
		if (!isOpen) {
			lastOpenedKey = '';
			settingsMounted = false;
			return;
		}
		const key = `${instId}:${digest ?? ''}`;
		if (key !== lastOpenedKey) {
			lastOpenedKey = key;
			untrack(() => {
				activeTab = initialTab;
				settingsMounted = initialTab === 'settings';
				invocations = [];
				calls = [];
				logsLoadedForId = null;
				void loadAuxData(projId, digest);
			});
		}
	});

	$effect(() => {
		if (!open) return;
		if (activeTab === 'settings') {
			settingsMounted = true;
		}
		if (activeTab === 'logs' && logsLoadedForId !== installation.id) {
			const instId = installation.id;
			untrack(() => {
				void loadLogs(instId);
			});
		}
	});

	async function loadAuxData(projectId: string | null, digest: string | null) {
		const token = ++auxToken;
		const [formsRes, detailRes] = await Promise.all([
			projectId ? formsApi.list(projectId, { per_page: 200 }) : Promise.resolve(null),
			digest ? marketDetailApi.package(workspaceId, digest) : Promise.resolve(null)
		]);
		if (token !== auxToken) return;
		projectForms = formsRes && formsRes.code === 0 ? (formsRes.data?.items ?? []) : [];
		pkgDetail = detailRes && detailRes.code === 0 ? detailRes.data : null;
	}

	async function loadLogs(installationId: string) {
		const token = ++logsToken;
		logsLoading = true;
		const [invRes, callRes] = await Promise.all([
			marketApi.invocations(installationId),
			marketApi.calls(installationId)
		]);
		if (token !== logsToken) return;
		logsLoading = false;
		invocations = invRes.code === 0 ? (invRes.data?.items ?? []) : [];
		calls = callRes.code === 0 ? (callRes.data?.items ?? []) : [];
		logsLoadedForId = installationId;
	}

	function resolveFormLabel(formId: string | undefined): string {
		if (!formId) return $t('market.drawer.createdOnApproval');
		const found = projectForms.find((f) => f.id === formId);
		return found ? `${found.name} (${found.key})` : formId;
	}

	function statusTone(
		status: Installation['status']
	): 'neutral' | 'success' | 'warning' | 'danger' {
		if (status === 'active') return 'success';
		if (status === 'pending') return 'warning';
		if (status === 'revoked') return 'danger';
		return 'neutral';
	}

	function navigate(href: string) {
		open = false;
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- console path built in full
		void goto(href);
	}

	const boundEntries = $derived(Object.entries(activeGen?.bind_map ?? pendingGen?.bind_map ?? {}));
	const sortedGenerations = $derived(
		[...installation.generations].sort((a, b) => b.generation - a.generation)
	);
</script>

<Modal bind:open {title} maxWidthClass="max-w-3xl" onclose={() => (open = false)}>
	<div class="space-y-4" data-market-installation-drawer>
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div class="flex flex-wrap items-center gap-2">
				<span class="mono text-meta text-fg-muted">{installation.package_key}</span>
				<StatusChip tone={statusTone(installation.status)}>
					{$t(`market.status.${installation.status}`)}
				</StatusChip>
				{#if activeGen}
					<StatusChip>
						v{activeGen.package.version} · {$t('market.drawer.generationBadge', {
							values: { generation: activeGen.generation }
						})}
					</StatusChip>
				{/if}
			</div>
			{#if upgradeCandidate && onupgrade}
				<Button variant="primary" size="sm" disabled={actionBusy} onclick={onupgrade}>
					<span class="btn-inline">
						<ArrowUpCircle size={14} aria-hidden="true" />
						{$t('market.upgrade.buttonToVersion', {
							values: { version: upgradeCandidate.version }
						})}
					</span>
				</Button>
			{/if}
		</div>

		<Tabs label={title} tabs={tabOptions} value={activeTab} onchange={(val) => (activeTab = val)}>
			{#if settingsMounted}
				<div hidden={activeTab !== 'settings'}>
					<InstallationSettingsTab {workspaceId} installationId={installation.id} />
				</div>
			{/if}

			{#if activeTab === 'overview'}
				<div class="space-y-4 pt-2">
					{#if isApproverLost}
						<TipBar
							tone="warning"
							action={onreview
								? { label: $t('market.reapproveAndRestore'), run: onreview }
								: undefined}
						>
							{$t('market.disabledReason.approver_lost')}
						</TipBar>
					{:else if isRevokedKeyDisabled}
						<TipBar tone="danger">
							{$t(`market.disabledReason.${installation.disabled_reason}`)}
							{$t('market.revokedKeyGuidance')}
						</TipBar>
					{:else if installation.status === 'active' && installation.approver_active === false}
						<TipBar
							tone="warning"
							action={onreview ? { label: $t('market.review'), run: onreview } : undefined}
						>
							{$t('market.needsReapproval')}
						</TipBar>
					{/if}

					<dl class="facts">
						<div class="rounded-card border border-line bg-surface p-3">
							<dt class="text-meta text-fg-muted">{$t('market.colScope')}</dt>
							<dd class="mt-1 text-support font-medium text-fg">
								{#if installation.scope.kind === 'project'}
									{projectName ?? $t('market.scopeProjectShort')}
								{:else}
									{$t('market.scopeWorkspaceShort')}
								{/if}
							</dd>
						</div>
						<div class="rounded-card border border-line bg-surface p-3">
							<dt class="text-meta text-fg-muted">{$t('market.colVersion')}</dt>
							<dd class="mt-1 text-support font-medium text-fg">
								{activeGen?.package.version ?? pendingGen?.package.version ?? '-'}
								{#if pendingGen && activeGen}
									<span class="ml-1 text-warning">→ {pendingGen.package.version}</span>
								{/if}
							</dd>
						</div>
						<div class="rounded-card border border-line bg-surface p-3">
							<dt class="text-meta text-fg-muted">{$t('market.drawer.installedAt')}</dt>
							<dd class="mt-1 text-support text-fg">
								{shortDate(installation.created_at, lang)}
							</dd>
						</div>
						<div class="rounded-card border border-line bg-surface p-3">
							<dt class="text-meta text-fg-muted">{$t('market.drawer.activeGrantsCount')}</dt>
							<dd class="mt-1 text-support text-fg">
								{installation.grants.length}
							</dd>
						</div>
					</dl>

					<div class="flex flex-wrap gap-2">
						{#if projectHref}
							<Button variant="secondary" size="sm" onclick={() => navigate(projectHref)}>
								<span class="btn-inline">
									<ExternalLink size={14} aria-hidden="true" />
									{$t('market.drawer.openProject')}
								</span>
							</Button>
						{/if}
						{#if siteHref}
							<Button variant="secondary" size="sm" onclick={() => navigate(siteHref)}>
								<span class="btn-inline">
									<ExternalLink size={14} aria-hidden="true" />
									{$t('market.openSite')}
								</span>
							</Button>
						{/if}
					</div>
				</div>
			{:else if activeTab === 'settings'}
				<!-- Rendered above inside persistent wrapper to preserve unsaved edits across tab switches -->
			{:else if activeTab === 'secrets'}
				<InstallationSecretsTab
					{workspaceId}
					installationId={installation.id}
					{declaredSecretKeys}
				/>
			{:else if activeTab === 'egress'}
				<InstallationEgressTab {workspaceId} installationId={installation.id} />
			{:else if activeTab === 'jobs'}
				<InstallationJobsTab {workspaceId} installationId={installation.id} />
			{:else if activeTab === 'grants'}
				<div class="space-y-4 pt-2">
					<section class="space-y-2">
						<h3 class="text-label font-medium text-fg">{$t('market.drawer.boundForms')}</h3>
						{#if boundEntries.length === 0}
							<p class="text-support text-fg-muted">{$t('market.drawer.noBoundForms')}</p>
						{:else}
							<ul class="space-y-2">
								{#each boundEntries as [bindName, target] (bindName)}
									<li
										class="flex flex-wrap items-center justify-between gap-2 rounded-card border border-line bg-surface p-3 text-support"
									>
										<span class="font-medium text-fg">{bindName}</span>
										<span class="text-fg-muted">
											{target.form_id
												? resolveFormLabel(target.form_id)
												: $t('market.drawer.autoCreatedForm')}
										</span>
									</li>
								{/each}
							</ul>
						{/if}
					</section>

					<section class="space-y-2">
						<h3 class="text-label font-medium text-fg">{$t('market.drawer.activeGrants')}</h3>
						{#if installation.grants.length === 0}
							<p class="text-support text-fg-muted">{$t('market.asksNothing')}</p>
						{:else}
							<ul class="space-y-2">
								{#each installation.grants as grant, idx (idx)}
									<li class="rounded-card border border-line bg-surface p-3 text-support">
										<div class="text-fg">{describeCapability(grant.capability, lang)}</div>
										<div class="mt-1 text-meta text-fg-muted">
											{#if grant.selector.form}
												{$t('market.onForm', {
													values: { form: resolveFormLabel(grant.selector.form) }
												})}
											{:else if installation.scope.kind === 'project'}
												{projectName
													? $t('market.wizard.onProjectScope', { values: { project: projectName } })
													: $t('market.wholeProject')}
											{:else}
												{$t('market.wholeWorkspace')}
											{/if}
										</div>
									</li>
								{/each}
							</ul>
						{/if}
					</section>
				</div>
			{:else if activeTab === 'history'}
				<div class="space-y-2 pt-2">
					{#each sortedGenerations as gen (gen.generation)}
						<div
							class="flex flex-wrap items-center justify-between gap-2 rounded-card border border-line bg-surface p-3 text-support"
						>
							<div class="space-y-0.5">
								<div class="flex items-center gap-2">
									<span class="font-semibold text-fg">
										{$t('market.drawer.generationBadge', {
											values: { generation: gen.generation }
										})}
									</span>
									<span class="text-fg">v{gen.package.version}</span>
									<StatusChip
										tone={gen.status === 'approved'
											? 'success'
											: gen.status === 'pending'
												? 'warning'
												: 'neutral'}
									>
										{$t(`market.drawer.genStatus.${gen.status}`)}
									</StatusChip>
								</div>
								<div class="text-meta text-fg-muted">
									{$t('market.drawer.requestedAt', {
										values: { when: shortDate(gen.requested_at, lang) }
									})}
									{#if gen.reviewed_at}
										· {$t('market.drawer.reviewedAt', {
											values: { when: shortDate(gen.reviewed_at, lang) }
										})}
									{/if}
								</div>
							</div>
						</div>
					{/each}
				</div>
			{:else}
				<div class="space-y-5 pt-2">
					<div class="flex justify-end">
						<Button
							variant="secondary"
							size="sm"
							disabled={logsLoading}
							onclick={() => void loadLogs(installation.id)}
						>
							<RefreshCw size={13} aria-hidden="true" />
							{$t('market.drawer.refreshLogs')}
						</Button>
					</div>
					{#if logsLoading}
						<p class="text-support text-fg-muted">{$t('market.loading')}</p>
					{:else}
						<div>
							<div class="mb-2 text-support font-medium text-fg">{$t('market.logInvocations')}</div>
							{#if invocations.length === 0}
								<p class="text-support text-fg-muted">{$t('market.logEmpty')}</p>
							{:else}
								<div class="overflow-x-auto rounded-card border border-line">
									<table class="min-w-full divide-y divide-line text-support">
										<thead class="bg-nav">
											<tr class="text-left text-meta text-fg-muted">
												<th class="px-3 py-2">{$t('market.logColWhen')}</th>
												<th class="px-3 py-2">{$t('market.logColEntry')}</th>
												<th class="px-3 py-2">{$t('market.logColOutcome')}</th>
												<th class="px-3 py-2">{$t('market.logColDuration')}</th>
											</tr>
										</thead>
										<tbody class="divide-y divide-line">
											{#each invocations as row (row.id)}
												<tr>
													<td class="px-3 py-2 text-fg-muted">{shortDate(row.created_at, lang)}</td>
													<td class="px-3 py-2 text-fg">{row.entry}</td>
													<td class="px-3 py-2 text-fg"
														>{outcomeLabel(row.outcome, row.error_code)}</td
													>
													<td class="px-3 py-2 text-fg-muted">{row.duration_ms} ms</td>
												</tr>
											{/each}
										</tbody>
									</table>
								</div>
							{/if}
							<p class="mt-2 text-meta text-fg-muted">{$t('market.logNote')}</p>
						</div>

						<div>
							<div class="mb-2 text-support font-medium text-fg">{$t('market.callsTitle')}</div>
							{#if calls.length === 0}
								<p class="text-support text-fg-muted" data-market-calls-empty>
									{$t('market.callsEmpty')}
								</p>
							{:else}
								<div class="overflow-x-auto rounded-card border border-line">
									<table class="min-w-full divide-y divide-line text-support" data-market-calls>
										<thead class="bg-nav">
											<tr class="text-left text-meta text-fg-muted">
												<th class="px-3 py-2">{$t('market.logColWhen')}</th>
												<th class="px-3 py-2">{$t('market.callsColOp')}</th>
												<th class="px-3 py-2">{$t('market.logColOutcome')}</th>
												<th class="px-3 py-2">{$t('market.logColDuration')}</th>
											</tr>
										</thead>
										<tbody class="divide-y divide-line">
											{#each calls as call (call.id)}
												<tr>
													<td class="px-3 py-2 text-fg-muted">{shortDate(call.created_at, lang)}</td
													>
													<td class="px-3 py-2 text-fg">
														<div>{describeCapability(call.capability, lang)}</div>
														<div class="mt-0.5 flex items-center gap-1.5 text-meta text-fg-muted">
															<StatusChip tone={riskTone(call.risk)}>
																{$t(`market.risk.${call.risk}`)}
															</StatusChip>
															<span class="mono">{call.method}</span>
														</div>
													</td>
													<td class="px-3 py-2 text-fg"
														>{outcomeLabel(call.outcome, call.error_code)}</td
													>
													<td class="px-3 py-2 text-fg-muted">{call.duration_ms} ms</td>
												</tr>
											{/each}
										</tbody>
									</table>
								</div>
							{/if}
							<p class="mt-2 text-meta text-fg-muted">{$t('market.callsNote')}</p>
						</div>
					{/if}
				</div>
			{/if}
		</Tabs>
	</div>

	{#snippet footer()}
		<div class="flex w-full flex-wrap items-center justify-between gap-2">
			<div class="flex flex-wrap items-center gap-2">
				{#if installation.status === 'active' && ondisable}
					<Button variant="secondary" size="sm" loading={actionBusy} onclick={ondisable}>
						{$t('market.disable')}
					</Button>
				{:else if isApproverLost && onreview}
					<Button variant="primary" size="sm" disabled={actionBusy} onclick={onreview}>
						{$t('market.reapproveAndRestore')}
					</Button>
				{:else if installation.status === 'disabled' && !isRevokedKeyDisabled && onenable}
					<Button variant="primary" size="sm" loading={actionBusy} onclick={onenable}>
						{$t('market.enable')}
					</Button>
				{/if}
				{#if installation.status !== 'revoked' && onuninstall}
					<Button variant="text" size="sm" disabled={actionBusy} onclick={onuninstall}>
						<span class="text-danger">{$t('market.uninstall')}</span>
					</Button>
				{/if}
			</div>
			<Button variant="secondary" onclick={() => (open = false)}>{$t('common.close')}</Button>
		</div>
	{/snippet}
</Modal>

<style>
	.facts {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(12rem, 1fr));
		gap: var(--rf-space-3);
		margin: 0;
	}
	.btn-inline {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
