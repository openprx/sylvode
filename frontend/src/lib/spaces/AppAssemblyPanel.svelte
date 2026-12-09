<svelte:options runes />

<script lang="ts">
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import AlertTriangle from '@lucide/svelte/icons/alert-triangle';
	import CheckCircle2 from '@lucide/svelte/icons/check-circle-2';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import FileJson from '@lucide/svelte/icons/file-json';
	import Globe from '@lucide/svelte/icons/globe';
	import Layers from '@lucide/svelte/icons/layers';
	import Rocket from '@lucide/svelte/icons/rocket';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import {
		buildAssemblyPreflightView,
		commitAssembly,
		listAssemblies,
		parseAssemblyBlueprintJson,
		proposeAssembly,
		SAMPLE_ASSEMBLY_BLUEPRINT,
		type AssemblyDraft,
		type CommitAssemblyResponse
	} from '#lib/api/assemblies.js';
	import type { ModuleKind } from '#lib/api/spaces.js';
	import Modal from '#lib/components/Modal.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Tabs from '#lib/ui/tabs/Tabs.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { spacesStore } from './store.svelte.js';
	import { getModuleMeta, MODULE_CATALOG_BY_KIND } from './tree.js';

	interface Props {
		open?: boolean;
		workspaceId: string;
		onclose?: () => void;
		oncommitted?: (result: CommitAssemblyResponse) => void;
		onpendingcount?: (count: number) => void;
	}

	let {
		open = $bindable(false),
		workspaceId,
		onclose,
		oncommitted,
		onpendingcount
	}: Props = $props();

	type PanelTab = 'proposals' | 'propose';
	let activeTab = $state<PanelTab>('proposals');
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let drafts = $state.raw<AssemblyDraft[]>([]);
	let dismissedIds = $state<string[]>([]);
	let showDismissed = $state(false);
	let expandedDraftId = $state<string | null>(null);
	let committingId = $state<string | null>(null);

	let blueprintJson = $state(JSON.stringify(SAMPLE_ASSEMBLY_BLUEPRINT, null, 2));
	let proposeNote = $state('');
	let blueprintError = $state('');
	let proposing = $state(false);

	const lang = $derived($locale ?? 'zh');
	const dismissedSet = $derived(new Set(dismissedIds));
	const dismissedCount = $derived(drafts.filter((d) => dismissedSet.has(d.draft_id)).length);
	const visibleDrafts = $derived(
		showDismissed ? drafts : drafts.filter((d) => !dismissedSet.has(d.draft_id))
	);
	const tabOptions = $derived([
		{
			value: 'proposals' as const,
			label: $t('spaces.assembly.tabProposals', { values: { count: visibleDrafts.length } })
		},
		{ value: 'propose' as const, label: $t('spaces.assembly.tabPropose') }
	]);

	function moduleLabel(kind: string): string {
		if (MODULE_CATALOG_BY_KIND.has(kind as ModuleKind)) {
			const meta = getModuleMeta(kind as ModuleKind);
			const translated = $t(meta.titleKey);
			if (translated !== meta.titleKey) return translated;
		}
		return kind.replace(/[_-]+/g, ' ');
	}

	function dismissDraft(draftId: string): void {
		if (!dismissedIds.includes(draftId)) {
			dismissedIds = [...dismissedIds, draftId];
		}
	}

	function restoreDraft(draftId: string): void {
		dismissedIds = dismissedIds.filter((id) => id !== draftId);
	}

	function formatShortDate(iso: string): string {
		try {
			return new Intl.DateTimeFormat(lang, {
				month: 'short',
				day: 'numeric',
				hour: '2-digit',
				minute: '2-digit'
			}).format(new Date(iso));
		} catch {
			return iso;
		}
	}

	function statusTone(status: string): 'neutral' | 'success' | 'warning' | 'danger' {
		if (status === 'committed') return 'success';
		if (status === 'pending' || status === 'approved') return 'warning';
		if (status === 'rejected') return 'danger';
		return 'neutral';
	}

	function statusLabel(status: string): string {
		const key = `spaces.assembly.status.${status}`;
		const translated = $t(key);
		return translated === key ? status : translated;
	}

	async function loadDrafts(): Promise<void> {
		if (!workspaceId) return;
		loading = true;
		loadError = null;
		const res = await listAssemblies(workspaceId);
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res);
			return;
		}
		const items = res.data.assemblies ?? [];
		drafts = items;
		const pendingCount = items.filter(
			(item) => item.status === 'pending' || item.status === 'approved'
		).length;
		onpendingcount?.(pendingCount);
	}

	function loadSampleTemplate(): void {
		blueprintJson = JSON.stringify(SAMPLE_ASSEMBLY_BLUEPRINT, null, 2);
		blueprintError = '';
	}

	async function handlePropose(): Promise<void> {
		if (proposing) return;
		const parsed = parseAssemblyBlueprintJson(blueprintJson);
		if (!parsed.ok) {
			blueprintError = $t(`spaces.assembly.validation.${parsed.reason}`, {
				values: { detail: parsed.detail ?? '' }
			});
			return;
		}
		blueprintError = '';

		proposing = true;
		const res = await proposeAssembly(workspaceId, {
			blueprint: parsed.blueprint,
			note: proposeNote.trim() || undefined
		});
		proposing = false;

		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}

		proposeNote = '';
		toast.success(
			$t('spaces.assembly.proposedToast', { values: { title: res.data.blueprint.title } })
		);
		expandedDraftId = res.data.draft_id;
		activeTab = 'proposals';
		await loadDrafts();
	}

	async function handleCommit(draft: AssemblyDraft): Promise<void> {
		if (committingId) return;
		const summary = buildAssemblyPreflightView(draft);
		if (summary.hasPublicExposure || summary.warningCount > 0) {
			const confirmed = await confirmAction({
				tone: 'destructive',
				title: get(t)('uxWork.assembly.confirmCommitTitle', {
					values: { title: draft.title || draft.blueprint.title }
				}),
				body: get(t)('uxWork.assembly.confirmCommitBody'),
				confirmLabel: get(t)('uxWork.assembly.confirmCommitButton')
			});
			if (!confirmed) return;
		}
		committingId = draft.draft_id;
		const res = await commitAssembly(workspaceId, draft.draft_id, {
			digest: draft.preflight.digest || undefined
		});
		committingId = null;

		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}

		// Immediately refresh spacesStore so new spaces and modules appear live in the sidebar.
		await spacesStore.refresh(workspaceId);
		void projectOptionsStore.ensureWorkspaceLoaded(workspaceId, true);
		toast.success(
			$t('spaces.assembly.committedToast', {
				values: {
					title: draft.title || draft.blueprint.title,
					spaces: res.data.spaces.length,
					mounts: res.data.mounts.length
				}
			})
		);
		oncommitted?.(res.data);
		await loadDrafts();
	}

	function handleClose(): void {
		open = false;
		onclose?.();
	}

	$effect(() => {
		if (!open || !workspaceId) return;
		void loadDrafts();
	});
</script>

<Modal
	bind:open
	title={$t('spaces.assembly.modalTitle')}
	maxWidthClass="max-w-3xl"
	onclose={handleClose}
>
	<div class="space-y-4" data-testid="app-assembly-panel">
		<p class="text-support text-fg-muted">{$t('spaces.assembly.modalSubtitle')}</p>

		<Tabs
			label={$t('spaces.assembly.modalTitle')}
			tabs={tabOptions}
			value={activeTab}
			onchange={(val) => (activeTab = val)}
		>
			{#if activeTab === 'proposals'}
				<div class="space-y-4 pt-2">
					<TipBar tone="neutral">
						<span class="inline-note">
							<ShieldCheck size={15} aria-hidden="true" />
							<span>{$t('spaces.assembly.zeroTrustHint')}</span>
						</span>
					</TipBar>

					{#if loading}
						<StateBlock kind="loading" thing={$t('spaces.assembly.thing')} />
					{:else if loadError}
						<StateBlock
							kind="loadFailed"
							thing={$t('spaces.assembly.thing')}
							message={loadError}
							action={{ run: () => void loadDrafts() }}
						/>
					{:else if visibleDrafts.length === 0 && dismissedCount === 0}
						<div
							class="flex flex-col items-center gap-3 rounded-card border border-dashed border-line bg-surface p-8 text-center"
						>
							<Sparkles size={24} class="text-fg-muted" aria-hidden="true" />
							<div class="space-y-1">
								<p class="text-label font-medium text-fg">{$t('spaces.assembly.emptyTitle')}</p>
								<p class="max-w-md text-meta text-fg-muted">{$t('spaces.assembly.emptyBody')}</p>
							</div>
							<Button variant="primary" size="sm" onclick={() => (activeTab = 'propose')}>
								<FileJson size={14} aria-hidden="true" />
								{$t('spaces.assembly.tabPropose')}
							</Button>
						</div>
					{:else}
						{#if dismissedCount > 0}
							<div class="flex justify-end">
								<Button
									variant="text"
									size="sm"
									onclick={() => (showDismissed = !showDismissed)}
									data-testid="assembly-toggle-dismissed"
								>
									{showDismissed
										? $t('uxWork.assembly.hideDismissed')
										: $t('uxWork.assembly.showDismissed', { values: { count: dismissedCount } })}
								</Button>
							</div>
						{/if}
						<ul class="space-y-3">
							{#each visibleDrafts as draft (draft.draft_id)}
								{@const summary = buildAssemblyPreflightView(draft)}
								{@const expanded = expandedDraftId === draft.draft_id}
								{@const isDismissed = dismissedSet.has(draft.draft_id)}
								<li
									class="space-y-3 rounded-card border border-line bg-surface p-4"
									data-testid={`assembly-draft-card-${draft.draft_id}`}
								>
									<div class="flex flex-wrap items-start justify-between gap-3">
										<div class="min-w-0 space-y-1">
											<div class="flex flex-wrap items-center gap-2">
												<h3 class="text-body font-semibold text-fg">
													{draft.title || draft.blueprint.title}
												</h3>
												<StatusChip tone={statusTone(draft.status)}>
													{statusLabel(draft.status)}
												</StatusChip>
												{#if summary.hasPublicExposure}
													<StatusChip tone="warning">
														<Globe size={12} class="mr-1 inline" aria-hidden="true" />
														{$t('spaces.assembly.publicExposureBadge')}
													</StatusChip>
												{/if}
												{#if summary.warningCount > 0}
													<StatusChip tone="warning">
														<AlertTriangle size={12} class="mr-1 inline" aria-hidden="true" />
														{$t('spaces.assembly.warningsBadge', {
															values: { count: summary.warningCount }
														})}
													</StatusChip>
												{/if}
											</div>
											{#if draft.summary || draft.blueprint.summary}
												<p class="text-support text-fg-muted">
													{draft.summary || draft.blueprint.summary}
												</p>
											{/if}
											<div class="flex flex-wrap items-center gap-2 text-meta text-fg-muted">
												<span>{formatShortDate(draft.created_at)}</span>
												{#if draft.author_name}
													<span>· {draft.author_name}</span>
												{/if}
												{#if summary.shortDigest}
													<span class="mono">· sha:{summary.shortDigest}</span>
												{/if}
											</div>
										</div>

										<div class="flex items-center gap-2">
											{#if isDismissed}
												<Button
													variant="secondary"
													size="sm"
													onclick={() => restoreDraft(draft.draft_id)}
												>
													{$t('uxWork.assembly.restoreAction')}
												</Button>
											{:else if summary.isPending}
												<Button
													variant="text"
													size="sm"
													disabled={committingId === draft.draft_id}
													onclick={() => dismissDraft(draft.draft_id)}
													data-testid={`assembly-dismiss-btn-${draft.draft_id}`}
												>
													<EyeOff size={14} aria-hidden="true" />
													{$t('uxWork.assembly.dismissAction')}
												</Button>
												<Button
													variant="primary"
													size="sm"
													loading={committingId === draft.draft_id}
													onclick={() => void handleCommit(draft)}
													data-testid={`assembly-commit-btn-${draft.draft_id}`}
												>
													<Rocket size={14} aria-hidden="true" />
													{$t('spaces.assembly.launchAction')}
												</Button>
											{:else if summary.isCommitted}
												<StatusChip tone="success">
													<CheckCircle2 size={12} class="mr-1 inline" aria-hidden="true" />
													{$t('spaces.assembly.launchedBadge')}
												</StatusChip>
											{/if}
										</div>
									</div>

									<!-- Zero-trust preflight summary grid -->
									<dl class="preflight-metrics">
										<div class="metric-box">
											<dt class="text-meta text-fg-muted">{$t('spaces.assembly.metricSpaces')}</dt>
											<dd class="text-label font-semibold text-fg">{summary.spacesCount}</dd>
										</div>
										<div class="metric-box">
											<dt class="text-meta text-fg-muted">{$t('spaces.assembly.metricForms')}</dt>
											<dd class="text-label font-semibold text-fg">{summary.formsCount}</dd>
										</div>
										<div class="metric-box">
											<dt class="text-meta text-fg-muted">{$t('spaces.assembly.metricMounts')}</dt>
											<dd class="text-label font-semibold text-fg">{summary.mountsCount}</dd>
										</div>
										<div class="metric-box">
											<dt class="text-meta text-fg-muted">{$t('spaces.assembly.metricLinks')}</dt>
											<dd class="text-label font-semibold text-fg">{summary.linksCount}</dd>
										</div>
									</dl>

									{#if summary.hasPublicExposure || summary.warnings.length > 0}
										<div
											class="space-y-1.5 rounded-control border border-line bg-raised p-3 text-meta"
										>
											{#if summary.publicModules.length > 0}
												<div class="text-fg">
													<span class="font-medium"
														>{$t('spaces.assembly.publicModulesLabel')}:
													</span>
													<span>{summary.publicModules.map(moduleLabel).join(', ')}</span>
												</div>
											{/if}
											{#if summary.requestedPaymentProvider}
												<div class="text-fg">
													<span class="font-medium"
														>{$t('spaces.assembly.paymentHintLabel')}:
													</span>
													<span class="mono">{summary.requestedPaymentProvider}</span>
												</div>
											{/if}
											{#each summary.warnings as warning, idx (idx)}
												<div class="flex items-start gap-1.5 text-warning">
													<AlertTriangle size={13} class="mt-0.5 shrink-0" aria-hidden="true" />
													<span>{warning}</span>
												</div>
											{/each}
										</div>
									{/if}

									<!-- Collapsible blueprint preview -->
									<div>
										<button
											type="button"
											class="inline-flex items-center gap-1 text-caption font-medium text-fg-muted hover:text-fg"
											onclick={() => (expandedDraftId = expanded ? null : draft.draft_id)}
										>
											{#if expanded}
												<ChevronDown size={14} aria-hidden="true" />
											{:else}
												<ChevronRight size={14} aria-hidden="true" />
											{/if}
											<span>{$t('spaces.assembly.previewBlueprint')}</span>
										</button>

										{#if expanded}
											<div
												class="mt-2 space-y-2 rounded-control border border-line bg-raised p-3 text-meta"
											>
												<div class="flex flex-wrap items-center gap-1.5">
													<Layers size={13} aria-hidden="true" />
													<span class="font-medium text-fg">
														{$t('spaces.assembly.blueprintSpaces')}:
													</span>
													{#each draft.blueprint.spaces as sp (sp.slug)}
														<span
															class="rounded-control border border-line bg-surface px-2 py-0.5 text-caption text-fg"
														>
															<span class="mono"
																>{sp.parent_slug ? `${sp.parent_slug}/` : ''}{sp.slug}</span
															>
															{#if sp.modules.length > 0}
																<span> ({sp.modules.map(moduleLabel).join(', ')})</span>
															{/if}
														</span>
													{/each}
												</div>
												{#if draft.blueprint.forms && draft.blueprint.forms.length > 0}
													<div class="flex flex-wrap items-center gap-1.5">
														<span class="font-medium text-fg">
															{$t('spaces.assembly.blueprintForms')}:
														</span>
														{#each draft.blueprint.forms as fm (`${fm.space_slug}:${fm.key}`)}
															<span
																class="mono rounded-control border border-line bg-surface px-2 py-0.5 text-caption text-fg-muted"
															>
																{fm.space_slug}.{fm.key} ({fm.fields.length})
															</span>
														{/each}
													</div>
												{/if}
											</div>
										{/if}
									</div>
								</li>
							{/each}
						</ul>
					{/if}
				</div>
			{:else}
				<form
					class="space-y-4 pt-2"
					onsubmit={(e) => {
						e.preventDefault();
						void handlePropose();
					}}
				>
					<div class="flex flex-wrap items-center justify-between gap-2">
						<p class="text-meta text-fg-muted">{$t('spaces.assembly.proposeLead')}</p>
						<Button
							variant="secondary"
							size="sm"
							onclick={loadSampleTemplate}
							data-testid="assembly-load-sample-btn"
						>
							<Sparkles size={14} aria-hidden="true" />
							{$t('spaces.assembly.loadSample')}
						</Button>
					</div>

					<Textarea
						label={$t('spaces.assembly.blueprintJsonLabel')}
						helper={$t('spaces.assembly.blueprintJsonHelper')}
						error={blueprintError || undefined}
						bind:value={blueprintJson}
						rows={12}
						oninput={() => (blueprintError = '')}
					/>

					<TextField
						label={$t('spaces.assembly.noteLabel')}
						placeholder={$t('spaces.assembly.notePlaceholder')}
						bind:value={proposeNote}
					/>

					<div class="flex justify-end gap-2">
						<Button
							variant="primary"
							size="sm"
							type="submit"
							loading={proposing}
							disabled={!blueprintJson.trim()}
							data-testid="assembly-propose-submit-btn"
						>
							<ShieldCheck size={14} aria-hidden="true" />
							{$t('spaces.assembly.proposeSubmit')}
						</Button>
					</div>
				</form>
			{/if}
		</Tabs>
	</div>

	{#snippet footer()}
		<div class="flex w-full justify-end">
			<Button variant="secondary" onclick={handleClose}>{$t('common.close')}</Button>
		</div>
	{/snippet}
</Modal>

<style>
	.inline-note {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.preflight-metrics {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(7.5rem, 1fr));
		gap: var(--rf-space-2);
		margin: 0;
	}
	.metric-box {
		padding: var(--rf-space-2) var(--rf-space-3);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface-white);
	}
	.metric-box dd {
		margin: var(--rf-space-1) 0 0;
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
