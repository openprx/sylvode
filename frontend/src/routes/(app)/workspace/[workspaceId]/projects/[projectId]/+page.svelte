<script lang="ts">
	import { onMount, onDestroy, getContext } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import {
		AlertTriangle,
		Bot,
		CheckCircle2,
		Download,
		Ellipsis,
		Globe,
		PlayCircle,
		Plus,
		Repeat,
		ShieldAlert,
		TableProperties,
		Upload,
		UserX
	} from '@lucide/svelte';
	import ProjectPluginNav from '#lib/components/plugins/ProjectPluginNav.svelte';
	import Slot from '#lib/layout/Slot.svelte';
	import FlowSharedBlockList from '#lib/components/flow/FlowSharedBlockList.svelte';
	import KpiCard from '#lib/components/overview/KpiCard.svelte';
	import ProgressBar from '#lib/components/overview/ProgressBar.svelte';
	import TrendChart14d from '#lib/components/overview/TrendChart14d.svelte';
	import WorkloadList from '#lib/components/overview/WorkloadList.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import Input from '#lib/components/Input.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import { TaskWorkbench, WORKBENCH_CONTEXT } from '#lib/workbench/tabs.js';
	import {
		overviewApi,
		type ProjectOverviewIssue,
		type ProjectOverviewResponse
	} from '#lib/api/overview.js';
	import { issuesApi, type IssuePriority } from '#lib/api/issues.js';
	import { importExportApi } from '#lib/api/import-export.js';
	import { toast } from '#lib/stores/toast.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import { timeAgo } from '#lib/utils/timeago.js';
	import { getPreferredProjectView } from '#lib/project/preferred-view.js';
	import { isWorkspaceAdminRole, rememberWorkspaceName } from '#lib/workspace/home.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));

	let overview = $state<ProjectOverviewResponse | null>(null);
	let loading = $state(true);
	let exporting = $state(false);
	let importing = $state(false);
	let menuOpen = $state(false);
	let issueTab = $state<'attention' | 'recent'>('attention');
	let importInputEl = $state<HTMLInputElement | null>(null);

	// Quick Create Issue Modal
	let showQuickCreate = $state(false);
	let creatingIssue = $state(false);
	let newIssueForm = $state<{
		title: string;
		description: string;
		status: string;
		priority: IssuePriority;
	}>({
		title: '',
		description: '',
		status: 'todo',
		priority: 'medium'
	});
	const issueErrors = new FieldErrors<'title'>();

	const workbench = getContext<TaskWorkbench | undefined>(WORKBENCH_CONTEXT);
	const taskKey = $derived(`project:${projectId}`);
	let unregisterTask: () => void = () => {};

	const isAdmin = $derived(isWorkspaceAdminRole(overview?.role ?? null));
	const isFormProject = $derived(overview?.project.type_key === 'custom_form');

	const completionRate = $derived.by(() => {
		if (!overview || overview.issue_counts.total === 0) return 0;
		return Math.round((overview.issue_counts.done / overview.issue_counts.total) * 100);
	});

	const displayedIssues = $derived<ProjectOverviewIssue[]>(
		issueTab === 'attention' ? (overview?.attention_issues ?? []) : (overview?.recent_issues ?? [])
	);

	function sprintSubText(): string {
		const sp = overview?.active_sprint;
		if (!sp) return get(t)('overview.startSprint');
		const pct = sp.total_items > 0 ? Math.round((sp.done_items / sp.total_items) * 100) : 0;
		if (sp.end_date) {
			const end = Date.parse(`${sp.end_date}T23:59:59Z`);
			if (!Number.isNaN(end)) {
				const diff = Math.ceil((end - Date.now()) / 86_400_000);
				const days =
					diff < 0
						? get(t)('overview.sprintEnded')
						: get(t)('overview.sprintDaysLeft', { values: { days: diff } });
				return `${sp.name} · ${pct}% · ${days}`;
			}
		}
		return `${sp.name} · ${pct}%`;
	}

	async function loadOverview() {
		const res = await overviewApi.getProjectOverview(projectId);
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return null;
		}
		overview = res.data;
		rememberWorkspaceName(res.data.project.workspace_id, res.data.project.workspace_name);
		if (res.data.attention_issues.length === 0 && res.data.recent_issues.length > 0) {
			issueTab = 'recent';
		}
		return res.data;
	}

	async function refreshDetail() {
		if (loading) return;
		await loadOverview();
	}

	onDestroy(() => unregisterTask());

	onMount(async () => {
		const explicitOverview = page.url.searchParams.get('view') === 'overview';

		// Honour user's pinned default view when entering `/projects/{id}` directly.
		if (!explicitOverview) {
			const preferred = getPreferredProjectView(projectId);
			if (preferred && preferred !== 'overview') {
				const target =
					preferred === 'board'
						? resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/board', {
								workspaceId,
								projectId
							})
						: preferred === 'issues'
							? resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
									workspaceId,
									projectId
								})
							: preferred === 'cycles'
								? resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/cycles', {
										workspaceId,
										projectId
									})
								: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
										workspaceId,
										projectId
									});
				workbench?.close(taskKey, true);
				await goto(target, { replaceState: true });
				return;
			}
		}

		const loaded = await loadOverview();
		if (!loaded) {
			loading = false;
			return;
		}

		if (loaded.project.type_key === 'custom_form' && !explicitOverview) {
			workbench?.close(taskKey, true);
			await goto(
				resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
					workspaceId,
					projectId
				}),
				{ replaceState: true }
			);
			return;
		}

		workbench?.setTitle(taskKey, loaded.project.name);
		unregisterTask =
			workbench?.register(taskKey, {
				capture: () => null,
				dirty: () => false,
				refresh: refreshDetail
			}) ?? (() => {});
		loading = false;
	});

	function openQuickCreate() {
		issueErrors.clear();
		newIssueForm = { title: '', description: '', status: 'todo', priority: 'medium' };
		showQuickCreate = true;
	}

	async function handleQuickCreate() {
		if (creatingIssue) return;
		issueErrors.clear();
		if (!newIssueForm.title.trim()) {
			issueErrors.set('title', get(t)('issue.enterTitle'));
			void focusFirstInvalid();
			return;
		}
		creatingIssue = true;
		const res = await issuesApi.create(projectId, {
			title: newIssueForm.title.trim(),
			description: newIssueForm.description.trim() || undefined,
			status: newIssueForm.status,
			priority: newIssueForm.priority
		});
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else {
			toast.success(get(t)('overview.quickCreateIssueSuccess'));
			showQuickCreate = false;
			await loadOverview();
		}
		creatingIssue = false;
	}

	async function handleExportProject() {
		menuOpen = false;
		exporting = true;
		const res = await importExportApi.exportProject(
			projectId,
			'json',
			`project_${overview?.project.key ?? 'project'}_export.json`
		);
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('project.exportFailed')));
			exporting = false;
			return;
		}
		const url = URL.createObjectURL(res.data.blob);
		const anchor = document.createElement('a');
		anchor.href = url;
		anchor.download = res.data.filename;
		document.body.append(anchor);
		anchor.click();
		anchor.remove();
		URL.revokeObjectURL(url);
		toast.success(get(t)('project.exportSuccess'));
		exporting = false;
	}

	async function handleImportFile(event: Event) {
		const target = event.currentTarget as HTMLInputElement;
		const file = target.files?.[0];
		if (!file) return;
		importing = true;
		try {
			const content = await file.text();
			const doc = JSON.parse(content) as unknown;
			const res = await importExportApi.importProject(
				workspaceId,
				overview?.project.key ?? '',
				doc
			);
			if (res.code !== 0) {
				toast.error(describeResult(res));
			} else {
				toast.success(
					get(t)('project.importSuccess', {
						values: {
							issues: res.data?.issues_created ?? 0,
							comments: res.data?.comments_created ?? 0
						}
					})
				);
				await loadOverview();
			}
		} catch {
			toast.error(get(t)('project.importInvalidFile'));
		} finally {
			target.value = '';
			importing = false;
		}
	}

	function formatStatus(status: string): string {
		const map: Record<string, string> = {
			backlog: get(t)('issue.backlog'),
			todo: get(t)('issue.todo'),
			in_progress: get(t)('issue.inProgress'),
			done: get(t)('issue.done')
		};
		return map[status] || status;
	}

	function formatPriority(priority: string): string {
		const map: Record<string, string> = {
			low: get(t)('issue.low'),
			medium: get(t)('issue.medium'),
			high: get(t)('issue.high'),
			urgent: get(t)('issue.urgent')
		};
		return map[priority] || priority;
	}

	function statusClass(status: string): string {
		const map: Record<string, string> = {
			backlog: 'bg-surface text-fg-muted',
			todo: 'bg-surface text-fg',
			in_progress: 'bg-warning-soft text-warning',
			done: 'bg-success-soft text-success'
		};
		return map[status] || 'bg-surface text-fg-muted';
	}

	function priorityClass(priority: string): string {
		const map: Record<string, string> = {
			low: 'bg-surface text-fg-muted',
			medium: 'bg-surface text-fg',
			high: 'bg-warning-soft text-warning',
			urgent: 'bg-danger-soft text-danger'
		};
		return map[priority] || 'bg-surface text-fg-muted';
	}
</script>

<svelte:window onclick={() => (menuOpen = false)} />

<div class="mx-auto max-w-7xl space-y-6">
	{#if loading}
		<div class="space-y-4">
			<div class="h-14 animate-pulse rounded-card border border-line bg-raised"></div>
			<div class="grid grid-cols-2 gap-3 lg:grid-cols-5">
				{#each [1, 2, 3, 4, 5] as idx (idx)}
					<div class="h-24 animate-pulse rounded-card border border-line bg-raised"></div>
				{/each}
			</div>
			<div class="grid grid-cols-1 gap-5 lg:grid-cols-2">
				<div class="h-64 animate-pulse rounded-card border border-line bg-raised"></div>
				<div class="h-64 animate-pulse rounded-card border border-line bg-raised"></div>
			</div>
		</div>
	{:else if overview}
		{@const proj = overview.project}
		{@const counts = overview.issue_counts}

		<!-- Hidden JSON import input triggered from More menu -->
		<input
			bind:this={importInputEl}
			type="file"
			accept="application/json"
			class="hidden"
			disabled={importing}
			onchange={handleImportFile}
		/>

		<!-- Header -->
		<header class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
			<div class="min-w-0">
				<div class="flex flex-wrap items-center gap-2.5">
					<span
						class="rounded bg-surface px-2 py-0.5 font-mono text-meta font-semibold text-fg-muted"
					>
						{proj.key}
					</span>
					<h1 class="truncate text-page font-semibold text-fg">{proj.name}</h1>
				</div>
				{#if proj.description}
					<p class="mt-1 text-support text-fg-muted">{proj.description}</p>
				{/if}
			</div>

			<div class="flex shrink-0 flex-wrap items-center gap-2">
				{#if isFormProject}
					<a
						href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
							workspaceId,
							projectId
						})}
						class="inline-flex items-center gap-1.5 rounded-control bg-primary px-4 py-2 text-support font-medium text-on-primary"
					>
						<TableProperties class="h-4 w-4" aria-hidden={true} />
						{$t('overview.manageForms')}
					</a>
				{:else}
					<Button variant="primary" onclick={openQuickCreate}>
						<Plus class="mr-1 inline h-4 w-4" aria-hidden={true} />
						{$t('overview.quickCreateIssue')}
					</Button>
				{/if}

				<div class="relative">
					<button
						type="button"
						class="inline-flex h-9 w-9 items-center justify-center rounded-control border border-line bg-raised text-fg-muted motion-safe:transition-colors hover:border-line-strong hover:bg-surface hover:text-fg"
						aria-label={$t('overview.moreActions')}
						onclick={(e) => {
							e.stopPropagation();
							menuOpen = !menuOpen;
						}}
					>
						<Ellipsis class="h-4 w-4" aria-hidden={true} />
					</button>
					{#if menuOpen}
						<div
							class="absolute right-0 top-full z-20 mt-1 w-44 rounded-card border border-line bg-raised py-1 shadow-md"
							role="menu"
						>
							<button
								type="button"
								role="menuitem"
								disabled={exporting}
								class="flex w-full items-center gap-2 px-3 py-2 text-left text-meta text-fg hover:bg-surface disabled:opacity-50"
								onclick={handleExportProject}
							>
								<Download class="h-4 w-4 text-fg-muted" aria-hidden={true} />
								{$t('project.exportJson')}
							</button>
							<button
								type="button"
								role="menuitem"
								disabled={importing}
								class="flex w-full items-center gap-2 px-3 py-2 text-left text-meta text-fg hover:bg-surface disabled:opacity-50"
								onclick={() => {
									menuOpen = false;
									importInputEl?.click();
								}}
							>
								<Upload class="h-4 w-4 text-fg-muted" aria-hidden={true} />
								{importing ? $t('project.importingJson') : $t('project.importJson')}
							</button>
						</div>
					{/if}
				</div>
			</div>
		</header>

		<!-- Core KPI Strip -->
		<section
			class="grid grid-cols-2 gap-3 lg:grid-cols-5"
			aria-label={$t('overview.projectKpiLabel')}
		>
			{#if !isFormProject}
				<KpiCard
					label={$t('project.workItems')}
					value={counts.total}
					sub={$t('overview.kpiCompletion', { values: { rate: completionRate } })}
					icon={CheckCircle2}
					href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
						workspaceId,
						projectId
					})}
				/>
				<KpiCard
					label={$t('overview.kpiInProgress')}
					value={counts.in_progress}
					sub={`${$t('issue.todo')} ${counts.todo} · ${$t('issue.backlog')} ${counts.backlog}`}
					icon={PlayCircle}
					href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/board', {
						workspaceId,
						projectId
					})}
				/>
				<KpiCard
					label={$t('overview.kpiUrgentOverdue')}
					value={counts.urgent_high}
					sub={counts.overdue > 0
						? $t('overview.kpiOverdueSub', { values: { count: counts.overdue } })
						: `${$t('overview.unassigned')} ${counts.unassigned}`}
					tone={counts.overdue > 0 || counts.urgent_high > 0 ? 'danger' : 'neutral'}
					icon={AlertTriangle}
					onclick={() => (issueTab = 'attention')}
				/>
				<KpiCard
					label={$t('project.sprintPlan')}
					value={overview.active_sprint
						? `${overview.active_sprint.done_items}/${overview.active_sprint.total_items}`
						: '—'}
					sub={sprintSubText()}
					icon={Repeat}
					href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/cycles', {
						workspaceId,
						projectId
					})}
				/>
			{:else}
				<KpiCard
					label={$t('overview.formsOverview')}
					value={overview.forms_total}
					sub={$t('overview.workspaceRecords', { values: { count: overview.records_total } })}
					icon={TableProperties}
					href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
						workspaceId,
						projectId
					})}
				/>
				<KpiCard
					label={$t('overview.kpiFormsRecords')}
					value={overview.records_total}
					sub={$t('overview.workspaceRecords7d', { values: { count: overview.records_last_7d } })}
					icon={CheckCircle2}
					href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
						workspaceId,
						projectId
					})}
				/>
				<KpiCard
					label={$t('overview.sitesOverview')}
					value={overview.sites.published}
					sub={overview.sites.published > 0
						? $t('overview.publishedSites', { values: { count: overview.sites.published } })
						: $t('overview.noPublishedSites')}
					icon={Globe}
					href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/sites', {
						workspaceId,
						projectId
					})}
				/>
				<KpiCard
					label={$t('overview.botsOverview')}
					value={overview.bots.connected}
					sub={overview.bots.running_tasks > 0
						? $t('overview.kpiRunningTasks', { values: { count: overview.bots.running_tasks } })
						: $t('overview.connectedBots', { values: { count: overview.bots.connected } })}
					icon={Bot}
					href={isAdmin
						? resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/settings/execution', {
								workspaceId,
								projectId
							})
						: undefined}
				/>
			{/if}

			<KpiCard
				label={$t('overview.kpiApprovalsAlerts')}
				value={overview.pending_drafts + overview.open_alerts}
				sub={overview.pending_drafts + overview.open_alerts === 0
					? overview.bots.connected > 0
						? $t('overview.connectedBots', { values: { count: overview.bots.connected } })
						: $t('overview.kpiAllClear')
					: $t('overview.kpiApprovalsAlertsSub', {
							values: { drafts: overview.pending_drafts, alerts: overview.open_alerts }
						})}
				tone={overview.open_alerts > 0
					? 'danger'
					: overview.pending_drafts > 0
						? 'warning'
						: 'neutral'}
				icon={ShieldAlert}
				href={isAdmin
					? resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/settings/drafts', {
							workspaceId,
							projectId
						})
					: undefined}
			/>
		</section>

		<!-- Visual Analytics Row (Dev projects) -->
		{#if !isFormProject}
			<div class="grid grid-cols-1 gap-5 lg:grid-cols-2">
				<!-- Left: Health + 14-day Trend -->
				<section class="rounded-card border border-line bg-raised p-5 space-y-5">
					<h2 class="text-subhead font-semibold text-fg">{$t('overview.projectHealth')}</h2>

					<div class="space-y-2">
						<div class="flex items-center justify-between text-caption text-fg-muted">
							<span>{$t('overview.stateBreakdown')}</span>
							<span class="font-medium text-fg">{counts.done} / {counts.total}</span>
						</div>
						<ProgressBar
							showLegend
							segments={[
								{ label: $t('issue.done'), value: counts.done, colorClass: 'bg-success' },
								{
									label: $t('issue.inProgress'),
									value: counts.in_progress,
									colorClass: 'bg-warning'
								},
								{ label: $t('issue.todo'), value: counts.todo, colorClass: 'bg-fg-muted/60' },
								{ label: $t('issue.backlog'), value: counts.backlog, colorClass: 'bg-line-strong' }
							]}
						/>
					</div>

					<div class="space-y-2">
						<div class="text-caption text-fg-muted">{$t('overview.priorityBreakdown')}</div>
						<div class="flex flex-wrap gap-2 text-caption">
							{#each [{ key: 'urgent', cls: 'bg-danger-soft text-danger' }, { key: 'high', cls: 'bg-warning-soft text-warning' }, { key: 'medium', cls: 'bg-surface text-fg' }, { key: 'low', cls: 'bg-surface text-fg-muted' }] as prio (prio.key)}
								<span class={`rounded-full px-2.5 py-0.5 font-medium ${prio.cls}`}>
									{formatPriority(prio.key)}: {counts.by_priority[prio.key] ?? 0}
								</span>
							{/each}
						</div>
					</div>

					<div class="border-t border-line pt-4">
						<TrendChart14d points={overview.trend_14d} />
					</div>
				</section>

				<!-- Right: Team & Agent Workload -->
				<section class="rounded-card border border-line bg-raised p-5 space-y-4">
					<div class="flex items-center justify-between gap-2">
						<h2 class="text-subhead font-semibold text-fg">{$t('overview.teamWorkload')}</h2>
						{#if counts.unassigned > 0}
							<a
								href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
									workspaceId,
									projectId
								})}
								class="inline-flex items-center gap-1 rounded-full bg-surface px-2.5 py-0.5 text-caption font-medium text-fg-muted hover:text-fg"
							>
								<UserX class="h-3.5 w-3.5" aria-hidden={true} />
								{$t('overview.unassigned')}: {counts.unassigned}
							</a>
						{/if}
					</div>
					<WorkloadList items={overview.workload} />
				</section>
			</div>
		{/if}

		<!-- Plugin Extensions & Custom Widgets -->
		<ProjectPluginNav {workspaceId} {projectId} />
		<Slot id="project.home.widgets" context={{ project_id: projectId }} {workspaceId} />

		<!-- Action & Business Assets Row -->
		<div class="grid grid-cols-1 gap-5 lg:grid-cols-5">
			<!-- Left: Needs Attention / Recent Updates -->
			{#if !isFormProject}
				<section class="rounded-card border border-line bg-raised p-5 lg:col-span-3">
					<div
						class="mb-4 flex flex-wrap items-center justify-between gap-2 border-b border-line pb-3"
					>
						<div class="flex items-center gap-1.5">
							<button
								type="button"
								onclick={() => (issueTab = 'attention')}
								class="inline-flex items-center gap-1.5 rounded-control px-3 py-1.5 text-meta font-medium motion-safe:transition-colors {issueTab ===
								'attention'
									? 'bg-primary text-on-primary'
									: 'bg-surface text-fg-muted hover:text-fg'}"
							>
								<span>{$t('overview.tabAttention')}</span>
								<span class="text-caption opacity-80">{overview.attention_issues.length}</span>
							</button>
							<button
								type="button"
								onclick={() => (issueTab = 'recent')}
								class="inline-flex items-center gap-1.5 rounded-control px-3 py-1.5 text-meta font-medium motion-safe:transition-colors {issueTab ===
								'recent'
									? 'bg-primary text-on-primary'
									: 'bg-surface text-fg-muted hover:text-fg'}"
							>
								<span>{$t('overview.tabRecentUpdates')}</span>
								<span class="text-caption opacity-80">{overview.recent_issues.length}</span>
							</button>
						</div>

						<a
							href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
								workspaceId,
								projectId
							})}
							class="text-caption font-medium text-fg-muted hover:text-fg hover:underline"
						>
							{$t('project.workItems')} →
						</a>
					</div>

					{#if displayedIssues.length === 0}
						<p class="py-8 text-center text-support text-fg-muted">
							{issueTab === 'attention'
								? $t('overview.noAttentionItems')
								: $t('project.noRecentWorkItems')}
						</p>
					{:else}
						<div class="divide-y divide-line">
							{#each displayedIssues as issue (issue.id)}
								<a
									href={resolve(
										'/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]',
										{ workspaceId, projectId, issueId: issue.id }
									)}
									class="-mx-2 flex items-center justify-between gap-3 rounded-control px-2 py-2.5 motion-safe:transition-colors hover:bg-surface/60"
								>
									<div class="min-w-0 flex-1">
										<div class="flex items-center gap-2">
											<span class="shrink-0 font-mono text-caption text-fg-muted">
												{issue.identifier}
											</span>
											<span class="truncate text-support font-medium text-fg">
												{issue.title}
											</span>
										</div>
										<div class="mt-1 flex flex-wrap items-center gap-1.5 text-caption">
											<span class={`rounded-full px-2 py-0.5 ${statusClass(issue.state)}`}>
												{formatStatus(issue.state)}
											</span>
											<span class={`rounded-full px-2 py-0.5 ${priorityClass(issue.priority)}`}>
												{formatPriority(issue.priority)}
											</span>
											{#if issue.is_overdue}
												<span
													class="rounded-full bg-danger-soft px-2 py-0.5 font-medium text-danger"
												>
													{$t('overview.overdueBadge')}
												</span>
											{/if}
											<span class="text-fg-muted">
												{issue.assignee_name || $t('overview.unassigned')}
											</span>
										</div>
									</div>
									<span class="shrink-0 text-caption text-fg-muted">
										{timeAgo(issue.updated_at, $t)}
									</span>
								</a>
							{/each}
						</div>
					{/if}
				</section>
			{/if}

			<!-- Right: Forms, Sites & Bots Assets -->
			<section
				class="rounded-card border border-line bg-raised p-5 space-y-5 {isFormProject
					? 'lg:col-span-5'
					: 'lg:col-span-2'}"
			>
				<h2 class="text-subhead font-semibold text-fg">{$t('overview.projectAssets')}</h2>

				<!-- Forms Summary -->
				<div class="space-y-2.5">
					<div class="flex items-center justify-between text-meta">
						<span class="inline-flex items-center gap-1.5 font-medium text-fg">
							<TableProperties class="h-4 w-4 text-fg-muted" aria-hidden={true} />
							{$t('overview.formsOverview')}
						</span>
						<a
							href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
								workspaceId,
								projectId
							})}
							class="text-caption font-medium text-fg-muted hover:text-fg hover:underline"
						>
							{$t('overview.manageForms')}
						</a>
					</div>

					{#if overview.forms.length === 0}
						<p class="rounded-control bg-surface px-3 py-2.5 text-caption text-fg-muted">
							{$t('overview.noFormsYet')}
						</p>
					{:else}
						<div class="space-y-1.5">
							{#each overview.forms.slice(0, isFormProject ? 10 : 5) as form (form.id)}
								<!-- eslint-disable svelte/no-navigation-without-resolve -->
								<a
									href={`${resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
										workspaceId,
										projectId
									})}?form=${encodeURIComponent(form.id)}`}
									class="flex items-center justify-between gap-2 rounded-control border border-line px-3 py-2 text-meta motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
								>
									<span class="truncate font-medium text-fg">{form.name}</span>
									<span class="flex shrink-0 items-center gap-1.5 text-caption text-fg-muted">
										<span>{form.record_count}</span>
										{#if form.records_last_7d > 0}
											<span class="text-success">+{form.records_last_7d}</span>
										{/if}
									</span>
								</a>
								<!-- eslint-enable svelte/no-navigation-without-resolve -->
							{/each}
						</div>
					{/if}
				</div>

				<!-- Sites Summary -->
				<div
					class="flex items-center justify-between rounded-control border border-line px-3 py-2.5"
				>
					<div class="flex items-center gap-2 text-meta">
						<Globe class="h-4 w-4 text-fg-muted" aria-hidden={true} />
						<div>
							<div class="font-medium text-fg">{$t('overview.sitesOverview')}</div>
							<div class="text-caption text-fg-muted">
								{overview.sites.published > 0
									? $t('overview.publishedSites', {
											values: { count: overview.sites.published }
										})
									: $t('overview.noPublishedSites')}
							</div>
						</div>
					</div>
					<a
						href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/sites', {
							workspaceId,
							projectId
						})}
						class="text-caption font-medium text-fg-muted hover:text-fg hover:underline"
					>
						{$t('overview.manageSites')}
					</a>
				</div>

				<!-- Bots Summary -->
				<div
					class="flex items-center justify-between rounded-control border border-line px-3 py-2.5"
				>
					<div class="flex items-center gap-2 text-meta">
						<Bot class="h-4 w-4 text-fg-muted" aria-hidden={true} />
						<div>
							<div class="font-medium text-fg">{$t('overview.botsOverview')}</div>
							<div class="text-caption text-fg-muted">
								{$t('overview.connectedBots', { values: { count: overview.bots.connected } })}
								{#if overview.bots.running_tasks > 0}
									· {$t('overview.kpiRunningTasks', {
										values: { count: overview.bots.running_tasks }
									})}
								{/if}
							</div>
						</div>
					</div>
					{#if isAdmin}
						<a
							href={resolve(
								'/(app)/workspace/[workspaceId]/projects/[projectId]/settings/execution',
								{
									workspaceId,
									projectId
								}
							)}
							class="text-caption font-medium text-fg-muted hover:text-fg hover:underline"
						>
							{$t('overview.manageBots')}
						</a>
					{/if}
				</div>
			</section>
		</div>

		{#if proj.workspace_id === workspaceId}
			<FlowSharedBlockList {workspaceId} {projectId} />
		{/if}
	{/if}
</div>

<!-- Quick Create Work Item Modal -->
<Modal bind:open={showQuickCreate} title={$t('overview.quickCreateIssue')}>
	<form
		novalidate
		onsubmit={(e) => {
			e.preventDefault();
			handleQuickCreate();
		}}
		class="space-y-4"
	>
		<Input
			label={$t('overview.quickCreateIssueTitle')}
			placeholder={$t('overview.quickCreateIssueTitlePlaceholder')}
			bind:value={newIssueForm.title}
			error={issueErrors.get('title')}
			oninput={() => issueErrors.clear('title')}
			required
			maxlength={200}
		/>
		<div class="space-y-1">
			<label class="block text-support font-medium text-fg" for="quick-issue-desc">
				{$t('overview.quickCreateIssueDesc')}
			</label>
			<textarea
				id="quick-issue-desc"
				rows="3"
				placeholder={$t('overview.quickCreateIssueDescPlaceholder')}
				bind:value={newIssueForm.description}
				class="block w-full resize-y rounded-control border border-input bg-field px-3 py-2 text-label text-fg placeholder:text-fg-muted"
			></textarea>
		</div>
		<div class="grid grid-cols-2 gap-3">
			<div class="space-y-1">
				<label class="block text-support font-medium text-fg" for="quick-issue-state">
					{$t('overview.quickCreateIssueState')}
				</label>
				<select
					id="quick-issue-state"
					bind:value={newIssueForm.status}
					class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					<option value="backlog">{$t('issue.backlog')}</option>
					<option value="todo">{$t('issue.todo')}</option>
					<option value="in_progress">{$t('issue.inProgress')}</option>
				</select>
			</div>
			<div class="space-y-1">
				<label class="block text-support font-medium text-fg" for="quick-issue-priority">
					{$t('overview.quickCreateIssuePriority')}
				</label>
				<select
					id="quick-issue-priority"
					bind:value={newIssueForm.priority}
					class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					<option value="low">{$t('issue.low')}</option>
					<option value="medium">{$t('issue.medium')}</option>
					<option value="high">{$t('issue.high')}</option>
					<option value="urgent">{$t('issue.urgent')}</option>
				</select>
			</div>
		</div>
	</form>

	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showQuickCreate = false)}>
			{$t('common.cancel')}
		</Button>
		<Button variant="primary" type="submit" loading={creatingIssue} onclick={handleQuickCreate}>
			{$t('common.create')}
		</Button>
	{/snippet}
</Modal>
