<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import CheckCircle2 from '@lucide/svelte/icons/check-circle-2';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import { projectsApi, type Project } from '#lib/api/projects.js';
	import { formsApi, type UniversalForm } from '#lib/api/forms.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Checkbox from '#lib/ui/checkbox/Checkbox.svelte';
	import Radio from '#lib/ui/radio/Radio.svelte';
	import RadioGroup from '#lib/ui/radio/RadioGroup.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import {
		allRequests,
		catalogueApi,
		confirmedFor,
		grantsFor,
		marketApi,
		marketDetailApi,
		type BindChoice,
		type InstallPreview,
		type Installation,
		type PackageDetail,
		type PackageSummary
	} from './api';
	import { describeArea, describeCapability } from './capability-labels';
	import { groupRequests, opCounts, pickText, riskTone } from './logic';
	import { describeSiteBinding, describeSlot, friendlyPackageTitle } from './scenario-meta';

	const CREATE_SENTINEL = '__create__';

	let {
		open = $bindable(false),
		workspaceId,
		packages = [],
		initialDigest = null,
		isAdmin = true,
		oninstalled,
		onviewinstalled
	}: {
		open?: boolean;
		workspaceId: string;
		packages?: PackageSummary[];
		initialDigest?: string | null;
		isAdmin?: boolean;
		oninstalled?: (installation: Installation) => void;
		onviewinstalled?: () => void;
	} = $props();

	const lang = $derived($locale ?? 'zh');
	const sep = $derived(lang.startsWith('zh') ? '、' : ', ');

	let availablePackages = $state.raw<PackageSummary[]>([]);
	let projects = $state.raw<Project[]>([]);
	let projectsLoading = $state(false);
	let projectForms = $state.raw<UniversalForm[]>([]);
	let formsLoading = $state(false);
	let counts = $state.raw<Map<string, number> | null>(null);

	let digest = $state<string | null>(null);
	let detail = $state.raw<PackageDetail | null>(null);
	let detailLoading = $state(false);

	let scopeKind = $state<'workspace' | 'project'>('workspace');
	let selectedProjectId = $state<string | null>(null);
	/** Per bind key: `'__create__'` or an existing `form.id`. */
	let bindSelections = $state<Record<string, string>>({});

	let preview = $state.raw<InstallPreview | null>(null);
	let previewFor = $state('');
	let previewLoading = $state(false);
	let previewError = $state<string | null>(null);
	let ticked = $state<boolean[]>([]);
	let destructiveAck = $state(false);
	let changedNotice = $state(false);

	let submitting = $state(false);
	let completed = $state<Installation | null>(null);
	let completedApproved = $state(false);

	let detailToken = 0;
	let formsToken = 0;
	let previewToken = 0;

	const sortedPackages = $derived(
		[...(availablePackages.length > 0 ? availablePackages : packages)].sort((a, b) =>
			friendlyPackageTitle(a, lang).localeCompare(friendlyPackageTitle(b, lang))
		)
	);

	const packageOptions = $derived(
		sortedPackages.map((pkg) => ({
			value: pkg.digest,
			label: `${friendlyPackageTitle(pkg, lang)} (v${pkg.version})`,
			meta: pkg.package_key
		}))
	);

	const projectOptions = $derived(
		projects.map((project) => ({
			value: project.id,
			label: project.name,
			meta: project.key
		}))
	);

	function formOptionsFor(canCreate: boolean) {
		const out: { value: string; label: string; meta?: string }[] = [];
		if (canCreate) {
			out.push({
				value: CREATE_SENTINEL,
				label: $t('market.wizard.bindCreateRecommended')
			});
		}
		for (const form of projectForms) {
			out.push({
				value: form.id,
				label: form.name,
				meta: form.key
			});
		}
		return out;
	}

	const needsProjectScope = $derived(
		Boolean(
			detail &&
			(detail.analysis.forms.length > 0 ||
				detail.analysis.pages.length > 0 ||
				(detail.analysis.site_bindings?.length ?? 0) > 0)
		)
	);

	function scopeBody() {
		return scopeKind === 'project' && selectedProjectId
			? { kind: 'project' as const, project_id: selectedProjectId }
			: { kind: 'workspace' as const };
	}

	function buildBindMap(): Record<string, BindChoice> {
		const out: Record<string, BindChoice> = {};
		for (const form of detail?.analysis.forms ?? []) {
			const picked = bindSelections[form.bind];
			if (!picked || picked === CREATE_SENTINEL) {
				out[form.bind] = { create: true };
			} else {
				out[form.bind] = { form_id: picked };
			}
		}
		return out;
	}

	function configReady(): boolean {
		if (!digest || !detail) return false;
		if (scopeKind === 'project' && !selectedProjectId) return false;
		for (const form of detail.analysis.forms) {
			const picked = bindSelections[form.bind];
			if (!picked) return false;
			if (!form.create && picked === CREATE_SENTINEL) return false;
		}
		return true;
	}

	function selectionKey(): string {
		return JSON.stringify({
			digest,
			scope: scopeBody(),
			binds: buildBindMap()
		});
	}

	const previewFresh = $derived(preview !== null && previewFor === selectionKey());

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

	const createsAny = $derived(
		Boolean(
			preview &&
			(preview.creates.forms.length > 0 ||
				preview.creates.layouts.length > 0 ||
				preview.creates.placements.length > 0 ||
				preview.creates.pages.length > 0 ||
				(preview.creates.site_bindings?.length ?? 0) > 0 ||
				preview.actions.length > 0 ||
				preview.rules.length > 0)
		)
	);

	function resetState() {
		digest = null;
		detail = null;
		detailLoading = false;
		scopeKind = 'workspace';
		selectedProjectId = null;
		bindSelections = {};
		projectForms = [];
		preview = null;
		previewFor = '';
		previewError = null;
		ticked = [];
		destructiveAck = false;
		changedNotice = false;
		submitting = false;
		completed = null;
		completedApproved = false;
	}

	async function bootstrap() {
		resetState();
		projectsLoading = true;
		const [projRes, pkgRes] = await Promise.all([
			projectsApi.list(workspaceId, { per_page: 200 }),
			packages.length > 0
				? Promise.resolve(null)
				: marketApi.listPackages(workspaceId, { per_page: 200 })
		]);
		projectsLoading = false;
		projects = projRes.code === 0 ? (projRes.data?.items ?? []) : [];
		if (pkgRes && pkgRes.code === 0 && pkgRes.data) {
			availablePackages = pkgRes.data.items;
		} else {
			availablePackages = packages;
		}
		if (!counts) {
			void catalogueApi.plugin().then((res) => {
				if (res.code === 0 && res.data) counts = opCounts(res.data.capabilities);
			});
		}
		if (initialDigest) {
			digest = initialDigest;
			await loadPackageDetail(initialDigest);
		}
	}

	let wasOpen = false;
	$effect(() => {
		const isOpen = open;
		if (isOpen && !wasOpen) {
			wasOpen = true;
			untrack(() => {
				void bootstrap();
			});
		} else if (!isOpen) {
			wasOpen = false;
		}
	});

	function reconcileBindSelections(formsList: readonly UniversalForm[]) {
		if (!detail) return;
		const validIds = new Set(formsList.map((f) => f.id));
		const next: Record<string, string> = {};
		let changed = false;
		for (const bind of detail.analysis.forms) {
			const current = bindSelections[bind.bind];
			if (current === CREATE_SENTINEL && bind.create) {
				next[bind.bind] = CREATE_SENTINEL;
			} else if (current && current !== CREATE_SENTINEL && validIds.has(current)) {
				next[bind.bind] = current;
			} else if (bind.create) {
				next[bind.bind] = CREATE_SENTINEL;
				if (current !== CREATE_SENTINEL) changed = true;
			} else if (formsList.length > 0) {
				next[bind.bind] = formsList[0].id;
				if (current !== formsList[0].id) changed = true;
			} else if (current !== undefined) {
				changed = true;
			}
		}
		const prevKeys = Object.keys(bindSelections);
		const nextKeys = Object.keys(next);
		if (changed || prevKeys.length !== nextKeys.length) {
			bindSelections = next;
		}
	}

	async function loadPackageDetail(targetDigest: string | null) {
		const token = ++detailToken;
		detail = null;
		preview = null;
		previewFor = '';
		previewError = null;
		changedNotice = false;
		bindSelections = {};
		if (!targetDigest) return;

		detailLoading = true;
		const res = await marketDetailApi.package(workspaceId, targetDigest);
		if (token !== detailToken) return;
		detailLoading = false;
		if (res.code !== 0 || !res.data) {
			previewError = describeResult(res, get(t)('market.detailLoadFailed'));
			return;
		}
		detail = res.data;

		// Default to project scope when the package brings forms or site pages.
		const wantsProject =
			res.data.analysis.forms.length > 0 ||
			res.data.analysis.pages.length > 0 ||
			(res.data.analysis.site_bindings?.length ?? 0) > 0;

		if (wantsProject && projects.length > 0) {
			scopeKind = 'project';
			selectedProjectId = selectedProjectId ?? projects[0]?.id ?? null;
		} else if (!wantsProject) {
			scopeKind = 'workspace';
		}

		// Initialize form binds: prefer auto-create when allowed.
		const nextBinds: Record<string, string> = {};
		for (const form of res.data.analysis.forms) {
			if (form.create) nextBinds[form.bind] = CREATE_SENTINEL;
		}
		bindSelections = nextBinds;
	}

	// Load forms whenever project selection changes and reconcile stale bind selections.
	$effect(() => {
		const pid = scopeKind === 'project' ? selectedProjectId : null;
		const isOpen = open;
		if (!isOpen || !pid) {
			projectForms = [];
			untrack(() => {
				if (detail && scopeKind === 'workspace') {
					reconcileBindSelections([]);
				}
			});
			return;
		}
		const token = ++formsToken;
		formsLoading = true;
		untrack(() => {
			if (detail) {
				const cleaned: Record<string, string> = {};
				for (const bind of detail.analysis.forms) {
					if (bindSelections[bind.bind] === CREATE_SENTINEL && bind.create) {
						cleaned[bind.bind] = CREATE_SENTINEL;
					} else if (bind.create) {
						cleaned[bind.bind] = CREATE_SENTINEL;
					}
				}
				bindSelections = cleaned;
			}
		});
		void formsApi.list(pid, { per_page: 200 }).then((res) => {
			if (token !== formsToken) return;
			formsLoading = false;
			const loaded = res.code === 0 ? (res.data?.items ?? []) : [];
			projectForms = loaded;
			reconcileBindSelections(loaded);
		});
	});

	// Auto-preview whenever package, scope, or form binds change.
	$effect(() => {
		if (!open || completed) return;
		const ready = configReady();
		const key = ready ? selectionKey() : '';
		if (!ready) {
			preview = null;
			previewFor = '';
			previewError = null;
			return;
		}
		if (key === previewFor && preview) return;

		const timer = setTimeout(() => {
			void runPreview(key);
		}, 220);
		return () => clearTimeout(timer);
	});

	async function runPreview(expectedKey: string) {
		if (!digest) return;
		const token = ++previewToken;
		previewLoading = true;
		previewError = null;
		changedNotice = false;
		const res = await marketApi.preview(workspaceId, {
			package_digest: digest,
			scope: scopeBody(),
			bind_map: buildBindMap()
		});
		if (token !== previewToken) return;
		previewLoading = false;
		if (res.code !== 0 || !res.data) {
			preview = null;
			previewFor = '';
			previewError = describeResult(res, get(t)('market.previewFailed'));
			return;
		}
		preview = res.data;
		previewFor = expectedKey;
		ticked = allRequests(res.data.requests);
		destructiveAck = false;
	}

	async function executeInstall(autoApprove: boolean) {
		if (!digest || !preview || !previewFresh || !preview.valid || submitting) return;
		if (autoApprove && hasDestructiveChecked && !destructiveAck) return;

		submitting = true;
		changedNotice = false;

		const reqRes = await marketApi.request(workspaceId, {
			package_digest: digest,
			scope: scopeBody(),
			bind_map: buildBindMap(),
			preview_digest: preview.preview_digest
		});

		if (reqRes.error_code === 'installation_preview_stale') {
			submitting = false;
			changedNotice = true;
			preview = null;
			previewFor = '';
			void runPreview(selectionKey());
			return;
		}

		if (reqRes.code !== 0 || !reqRes.data) {
			submitting = false;
			toast.error(describeResult(reqRes, get(t)('market.requestFailed')));
			return;
		}

		let finalInstallation = reqRes.data;

		if (autoApprove && isAdmin) {
			const revRes = await marketApi.review(finalInstallation.id);
			if (revRes.code !== 0 || !revRes.data) {
				submitting = false;
				// Installation was created as pending; let admin know.
				toast.warning(get(t)('market.wizard.pendingFallback'));
				completed = finalInstallation;
				completedApproved = false;
				oninstalled?.(finalInstallation);
				return;
			}
			const rev = revRes.data;
			// Map the user's ticked selections onto review requests by capability + form_bind.
			const selectedMap = new Set(
				preview.requests
					.filter((_, idx) => ticked[idx] === true)
					.map((r) => `${r.capability}|${r.form_bind ?? ''}|${r.selector.form ?? ''}`)
			);
			const reviewTicked = rev.requests.map((r) =>
				selectedMap.has(`${r.capability}|${r.form_bind ?? ''}|${r.selector.form ?? ''}`)
			);
			const appRes = await marketApi.approve(
				finalInstallation.id,
				rev.generation,
				rev.preview_digest,
				grantsFor(rev.requests, reviewTicked),
				confirmedFor(rev.requests, reviewTicked)
			);
			if (appRes.code !== 0 || !appRes.data) {
				submitting = false;
				toast.error(describeResult(appRes, get(t)('market.actionFailed')));
				completed = finalInstallation;
				completedApproved = false;
				oninstalled?.(finalInstallation);
				return;
			}
			finalInstallation = appRes.data;
			completedApproved = true;
			toast.success(get(t)('market.wizard.installedAndEnabledToast'));
		} else {
			completedApproved = false;
			toast.success(get(t)('market.requested'));
		}

		submitting = false;
		completed = finalInstallation;
		oninstalled?.(finalInstallation);
	}

	function resolveFormName(formId: string): string {
		return projectForms.find((f) => f.id === formId)?.name ?? formId;
	}

	function navigateAndClose(href: string) {
		open = false;
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- console path built in full
		void goto(href);
	}

	const selectedProject = $derived(projects.find((p) => p.id === selectedProjectId) ?? null);
	const siteHref = $derived(
		completed?.site_id && completed.scope.project_id
			? `/workspace/${encodeURIComponent(workspaceId)}/projects/${encodeURIComponent(completed.scope.project_id)}/sites/${encodeURIComponent(completed.site_id)}`
			: null
	);
	const projectFormsHref = $derived(
		completed?.scope.project_id
			? `/workspace/${encodeURIComponent(workspaceId)}/projects/${encodeURIComponent(completed.scope.project_id)}/forms`
			: null
	);
</script>

<Modal
	bind:open
	title={completed
		? $t('market.wizard.doneTitle')
		: detail
			? $t('market.wizard.titleWithPkg', { values: { name: friendlyPackageTitle(detail, lang) } })
			: $t('market.request')}
	maxWidthClass="max-w-2xl"
	onclose={() => (open = false)}
>
	{#if completed}
		<div class="space-y-4" data-market-wizard-done>
			<div class="flex items-start gap-3 rounded-card border border-line bg-surface p-4">
				<CheckCircle2 size={22} class="mt-0.5 shrink-0 text-success" aria-hidden="true" />
				<div class="space-y-1">
					<div class="text-label font-semibold text-fg">
						{completedApproved
							? $t('market.wizard.doneActiveHeading', {
									values: {
										name: detail ? friendlyPackageTitle(detail, lang) : completed.package_key
									}
								})
							: $t('market.wizard.donePendingHeading', {
									values: {
										name: detail ? friendlyPackageTitle(detail, lang) : completed.package_key
									}
								})}
					</div>
					<p class="text-support text-fg-muted">
						{completedApproved
							? $t('market.wizard.doneActiveLead')
							: $t('market.wizard.donePendingLead')}
					</p>
				</div>
			</div>

			{#if siteHref}
				<TipBar tone="neutral">{$t('market.wizard.siteDraftHint')}</TipBar>
			{/if}

			<div class="flex flex-wrap gap-2">
				{#if siteHref}
					<Button variant="primary" onclick={() => navigateAndClose(siteHref)}>
						<span class="btn-inline">
							<ExternalLink size={14} aria-hidden="true" />
							{$t('market.wizard.goToSite')}
						</span>
					</Button>
				{/if}
				{#if projectFormsHref}
					<Button
						variant={siteHref ? 'secondary' : 'primary'}
						onclick={() => navigateAndClose(projectFormsHref)}
					>
						{$t('market.wizard.goToProjectForms')}
					</Button>
				{/if}
				{#if onviewinstalled}
					<Button
						variant="secondary"
						onclick={() => {
							open = false;
							onviewinstalled?.();
						}}
					>
						{$t('market.wizard.viewInstalled')}
					</Button>
				{/if}
			</div>
		</div>
	{:else}
		<div class="space-y-5" data-market-install-wizard>
			{#if sortedPackages.length === 0}
				<TipBar tone="neutral">{$t('market.noPackages')}</TipBar>
			{:else}
				<Select
					label={$t('market.package')}
					placeholder={$t('market.choosePackage')}
					options={packageOptions}
					value={digest}
					searchable="auto"
					disabled={submitting}
					onchange={(next) => {
						digest = next;
						void loadPackageDetail(next);
					}}
				/>

				{#if detailLoading}
					<div class="rounded-card border border-line bg-surface p-4 text-support text-fg-muted">
						{$t('market.loading')}
					</div>
				{:else if detail}
					<div class="rounded-card border border-line bg-surface p-3 text-support">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<span class="font-medium text-fg">{friendlyPackageTitle(detail, lang)}</span>
							<span class="mono text-meta text-fg-muted">
								{detail.package_key} · v{detail.version}
							</span>
						</div>
						{#if pickText(detail.summary, lang)}
							<p class="mt-1 text-meta text-fg-muted">{pickText(detail.summary, lang)}</p>
						{/if}
					</div>

					<fieldset class="space-y-3">
						<legend class="text-label font-medium text-fg">{$t('market.scope')}</legend>
						<RadioGroup
							label={$t('market.scope')}
							value={scopeKind}
							orientation="horizontal"
							disabled={submitting}
							onchange={(val) => {
								scopeKind = val as 'workspace' | 'project';
								if (scopeKind === 'project' && !selectedProjectId && projects.length > 0) {
									selectedProjectId = projects[0].id;
								}
							}}
						>
							<Radio value="workspace" label={$t('market.scopeWorkspace')} />
							<Radio value="project" label={$t('market.wizard.scopeProjectClean')} />
						</RadioGroup>

						{#if scopeKind === 'project'}
							{#if projectsLoading}
								<p class="text-meta text-fg-muted">{$t('market.wizard.loadingProjects')}</p>
							{:else if projects.length === 0}
								<TipBar tone="warning">{$t('market.wizard.noProjects')}</TipBar>
							{:else}
								<Select
									label={$t('market.wizard.selectProject')}
									placeholder={$t('market.wizard.selectProjectPlaceholder')}
									options={projectOptions}
									value={selectedProjectId}
									searchable="auto"
									disabled={submitting}
									onchange={(next) => {
										selectedProjectId = next;
									}}
								/>
							{/if}
						{:else if needsProjectScope}
							<TipBar tone="neutral">{$t('market.wizard.recommendProjectScope')}</TipBar>
						{/if}
					</fieldset>

					{#if detail.analysis.forms.length > 0}
						<fieldset class="space-y-3">
							<legend class="text-label font-medium text-fg">{$t('market.binds')}</legend>
							{#if scopeKind === 'project' && formsLoading}
								<p class="text-meta text-fg-muted">{$t('market.wizard.loadingForms')}</p>
							{/if}
							{#each detail.analysis.forms as form (form.bind)}
								{@const requiredFieldEntries = Object.entries(form.requires_fields ?? {})}
								<div class="space-y-2 rounded-card border border-line bg-raised p-3">
									<div class="flex flex-wrap items-center justify-between gap-2">
										<span class="text-support font-medium text-fg">{form.bind}</span>
										{#if requiredFieldEntries.length > 0}
											<span class="text-meta text-fg-muted">
												{$t('market.wizard.requiredFields', {
													values: { count: requiredFieldEntries.length }
												})}
											</span>
										{/if}
									</div>
									<Select
										label={$t('market.wizard.bindTargetLabel')}
										labelHidden
										placeholder={$t('market.wizard.chooseFormPlaceholder')}
										options={formOptionsFor(form.create)}
										value={bindSelections[form.bind] ?? null}
										searchable="auto"
										disabled={submitting || (scopeKind === 'project' && !selectedProjectId)}
										onchange={(val) => {
											if (val) {
												bindSelections = { ...bindSelections, [form.bind]: val };
											}
										}}
									/>
									{#if !form.create && scopeKind === 'project' && !formsLoading && projectForms.length === 0}
										<p class="text-meta text-warning">
											{$t('market.wizard.noExistingFormsInProject')}
										</p>
									{/if}
								</div>
							{/each}
						</fieldset>
					{/if}

					{#if changedNotice}
						<TipBar tone="warning" data-market-preview-changed>{$t('market.previewChanged')}</TipBar
						>
					{/if}

					{#if previewLoading}
						<div class="rounded-card border border-line bg-surface p-4 text-support text-fg-muted">
							{$t('market.wizard.checkingImpact')}
						</div>
					{:else if previewError}
						<TipBar
							tone="danger"
							action={{ label: $t('market.retry'), run: () => void runPreview(selectionKey()) }}
						>
							{previewError}
						</TipBar>
					{:else if preview && previewFresh}
						<div class="space-y-4 border-t border-line pt-4" data-market-wizard-preview>
							{#if !preview.valid}
								<div class="rounded-card border border-danger p-3 text-support text-danger">
									<div class="font-medium">{$t('market.problems')}</div>
									<ul class="mt-1 list-disc space-y-1 pl-5">
										{#each preview.errors as problem (problem.code + problem.path)}
											<li>{problem.message || problem.code}</li>
										{/each}
									</ul>
								</div>
							{/if}

							{#if preview.project_settings === 'not_applied'}
								<TipBar tone="neutral">{$t('market.wizard.projectSettingsNotApplied')}</TipBar>
							{/if}

							<section class="space-y-2">
								<div class="text-label font-semibold text-fg">{$t('market.creates')}</div>
								{#if !createsAny}
									<p class="text-support text-fg-muted">{$t('market.createsNothing')}</p>
								{:else}
									<ul class="space-y-2 text-support text-fg-muted">
										{#if preview.creates.forms.length > 0}
											<li class="rounded-card border border-line bg-surface p-3">
												<div class="font-medium text-fg">
													{$t('market.createsForms', {
														values: { list: preview.creates.forms.join(sep) }
													})}
												</div>
											</li>
										{/if}
										{#if preview.creates.placements.length > 0}
											<li class="rounded-card border border-line bg-surface p-3">
												<div class="font-medium text-fg">
													{$t('market.wizard.createsSlotsTitle')}
												</div>
												<ul class="mt-1 space-y-1 text-meta">
													{#each preview.creates.placements as placement, idx (idx)}
														{@const slotInfo = describeSlot(placement.slot_id, lang)}
														<li>
															<span class="font-medium text-fg">{slotInfo.label}</span>
															— {slotInfo.location}
														</li>
													{/each}
												</ul>
											</li>
										{:else if preview.creates.layouts.length > 0}
											<li class="rounded-card border border-line bg-surface p-3">
												<div class="font-medium text-fg">
													{$t('market.createsLayouts', {
														values: { list: preview.creates.layouts.join(sep) }
													})}
												</div>
											</li>
										{/if}
										{#if preview.creates.pages.length > 0}
											<li class="rounded-card border border-line bg-surface p-3">
												<div class="font-medium text-fg">
													{$t('market.createsPages', {
														values: { list: preview.creates.pages.join(sep) }
													})}
												</div>
												<div class="mt-1 text-meta">{$t('market.sitePagesNote')}</div>
											</li>
										{/if}
										{#if (preview.creates.site_bindings?.length ?? 0) > 0}
											<li class="rounded-card border border-warning bg-surface p-3">
												<div class="font-medium text-fg">
													{$t('market.wizard.siteBindingsTitle')}
												</div>
												<ul class="mt-1 space-y-1 text-meta">
													{#each preview.creates.site_bindings ?? [] as sb (sb.binding_key)}
														{@const manifestBinding = detail.manifest?.site_bindings?.find(
															(b) => b.binding_key === sb.binding_key
														)}
														{@const desc = describeSiteBinding(manifestBinding ?? sb, lang)}
														<li>
															<span class="font-medium text-fg">{desc.bindingKey}</span>
															({desc.bind}): {desc.exposures.join(' · ')}
														</li>
													{/each}
												</ul>
											</li>
										{/if}
										{#if preview.rules.length > 0}
											<li class="rounded-card border border-line bg-surface p-3">
												<span class="font-medium text-fg">
													{$t('market.contentsRules', {
														values: { list: preview.rules.map((r) => r.name).join(sep) }
													})}
												</span>
											</li>
										{/if}
										{#if preview.actions.length > 0}
											<li class="rounded-card border border-line bg-surface p-3">
												<span class="font-medium text-fg">
													{$t('market.contentsActions', {
														values: {
															list: preview.actions
																.map((a) => pickText(a.label, lang) || a.name)
																.join(sep)
														}
													})}
												</span>
											</li>
										{/if}
									</ul>
								{/if}
							</section>

							{#if preview.public.length > 0}
								<div class="rounded-card border border-warning bg-surface p-3 text-support text-fg">
									<div class="font-medium">{$t('market.publicExposure')}</div>
									<p class="mt-1 text-meta text-fg-muted">
										{$t('market.publicPages', { values: { list: preview.public.join(', ') } })}
									</p>
								</div>
							{/if}

							<section class="space-y-2">
								<div class="text-label font-semibold text-fg">{$t('market.asks')}</div>
								{#if preview.requests.length === 0}
									<p class="text-support text-fg-muted">{$t('market.asksNothing')}</p>
								{:else}
									<div class="space-y-3">
										{#each groupRequests(preview.requests, counts) as group (group.area)}
											{@const area = describeArea(group.area, lang)}
											<div class="rounded-card border border-line">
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
													<div class="px-3 py-2">
														<div class="mb-1 text-meta font-medium text-fg-muted">
															{$t(`market.riskTier.${tier.tier}`)}
														</div>
														<ul class="space-y-2">
															{#each tier.items as { index, request } (index)}
																{@const label = describeCapability(request.capability, lang)}
																<li
																	class="flex items-start gap-3 rounded-card border border-line p-2.5"
																>
																	{#if isAdmin}
																		<Checkbox
																			checked={ticked[index] === true}
																			onchange={(event) => {
																				const checked = event.currentTarget.checked;
																				ticked = ticked.map((v, i) => (i === index ? checked : v));
																				if (!checked) destructiveAck = false;
																			}}
																			aria-label={label}
																		/>
																	{/if}
																	<div class="min-w-0 flex-1 text-support">
																		<div class="text-fg">{label}</div>
																		<div
																			class="mt-1 flex flex-wrap items-center gap-2 text-meta text-fg-muted"
																		>
																			<StatusChip tone={riskTone(request.risk)}>
																				{$t(`market.risk.${request.risk}`)}
																			</StatusChip>
																			{#if request.selector.form}
																				<span>
																					{$t('market.onForm', {
																						values: { form: resolveFormName(request.selector.form) }
																					})}
																				</span>
																			{:else if request.form_bind}
																				<span>{$t('market.bindNote')}</span>
																			{:else if selectedProject && scopeKind === 'project'}
																				<span>
																					{$t('market.wizard.onProjectScope', {
																						values: { project: selectedProject.name }
																					})}
																				</span>
																			{:else}
																				<span>{$t('market.wholeWorkspace')}</span>
																			{/if}
																		</div>
																	</div>
																</li>
															{/each}
														</ul>
													</div>
												{/each}
											</div>
										{/each}
									</div>
								{/if}
							</section>

							{#if isAdmin && hasDestructiveChecked}
								<div
									class="space-y-2 rounded-card border border-danger bg-surface p-3"
									data-market-wizard-destructive-confirm
								>
									<div class="flex items-start gap-2 text-support font-medium text-danger">
										<ShieldAlert size={16} class="mt-0.5 shrink-0" aria-hidden="true" />
										<span>{$t('market.wizard.highRiskWarning')}</span>
									</div>
									<Checkbox
										checked={destructiveAck}
										label={$t('market.wizard.highRiskCheckbox')}
										onchange={(event) => {
											destructiveAck = event.currentTarget.checked;
										}}
									/>
								</div>
								{#if !destructiveAck}
									<p class="text-meta text-fg-muted">{$t('market.wizard.highRiskNeedConfirm')}</p>
								{/if}
							{/if}
						</div>
					{/if}
				{/if}
			{/if}
		</div>
	{/if}

	{#snippet footer()}
		{#if completed}
			<Button variant="secondary" onclick={() => (open = false)}>{$t('common.close')}</Button>
		{:else}
			<Button variant="text" disabled={submitting} onclick={() => (open = false)}>
				{$t('common.cancel')}
			</Button>
			{#if isAdmin}
				<Button
					variant="secondary"
					disabled={!previewFresh || !preview?.valid || submitting}
					onclick={() => void executeInstall(false)}
					data-market-wizard-submit-pending
				>
					{$t('market.wizard.submitPendingOnly')}
				</Button>
				<Button
					variant="primary"
					disabled={!previewFresh ||
						!preview?.valid ||
						submitting ||
						(hasDestructiveChecked && !destructiveAck)}
					onclick={() => void executeInstall(true)}
					data-market-wizard-install-enable
				>
					{submitting ? $t('market.wizard.installing') : $t('market.wizard.installAndEnable')}
				</Button>
			{:else}
				<Button
					variant="primary"
					disabled={!previewFresh || !preview?.valid || submitting}
					onclick={() => void executeInstall(false)}
					data-market-wizard-request-approval
				>
					{submitting ? $t('market.wizard.submitting') : $t('market.wizard.requestApproval')}
				</Button>
			{/if}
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
	}
</style>
