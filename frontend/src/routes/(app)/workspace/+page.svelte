<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { itemFieldActivityText } from '#lib/project/issue-detail/activity-text.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { workspacesApi } from '#lib/api/workspaces.js';
	import { myApi, type MyActivity, type MyIssue } from '#lib/api/my.js';
	import {
		overviewApi,
		type MyOverviewKpi,
		type WorkspaceOverviewCard
	} from '#lib/api/overview.js';
	import { issuesApi } from '#lib/api/issues.js';
	import { toast } from '#lib/stores/toast.js';
	import { goto } from '$app/navigation';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Input from '#lib/components/Input.svelte';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import EmptyState from '#lib/components/EmptyState.svelte';
	import KpiCard from '#lib/components/overview/KpiCard.svelte';
	import ProgressBar from '#lib/components/overview/ProgressBar.svelte';
	import { suggestWorkspaceSlug } from '#lib/project/preferred-view.js';
	import { timeAgo } from '#lib/utils/timeago.js';
	import { milestoneActivityText } from '#lib/milestones/rules.js';
	import { nameOrSomeone, personLabelById, type Person } from '#lib/people/display.js';
	import {
		AlertTriangle,
		Bell,
		CheckCircle2,
		Circle,
		Clock,
		Ellipsis,
		FolderKanban,
		Inbox,
		PlayCircle,
		ShieldAlert,
		TableProperties,
		Users
	} from '@lucide/svelte';

	type TaskFilter = 'open' | 'in_progress' | 'urgent' | 'done';

	let loading = $state(true);
	let loadingTasks = $state(true);
	let loadingActivities = $state(true);
	let tasksLoadGen = 0;

	let kpi = $state<MyOverviewKpi>({
		total_assigned: 0,
		open_total: 0,
		backlog: 0,
		todo: 0,
		in_progress: 0,
		done: 0,
		urgent_high: 0,
		overdue: 0,
		unread_notifications: 0,
		pending_approvals: 0
	});
	let workspaces = $state<WorkspaceOverviewCard[]>([]);

	// My tasks filter & pagination
	let taskFilter = $state<TaskFilter>('open');
	let selectedWorkspaceFilter = $state<string>('');
	let myIssues = $state<MyIssue[]>([]);
	let issuesTotal = $state(0);
	let issuesPage = $state(1);
	let issuesTotalPages = $state(1);
	let loadingMoreIssues = $state(false);
	let updatingIssueId = $state<string | null>(null);

	// Activity feed
	let myActivities = $state<MyActivity[]>([]);
	let activityPeople = $state<Record<string, Person>>({});
	let activitiesPage = $state(1);
	let activitiesTotalPages = $state(1);
	let loadingMoreActivities = $state(false);

	// Card action menu state
	let openMenuWsId = $state<string | null>(null);

	// Create / Edit / Delete modals
	let showCreateModal = $state(false);
	let createForm = $state({ slug: '', name: '' });
	let slugTouched = $state(false);
	let creating = $state(false);
	const createErrors = new FieldErrors<'name' | 'slug'>();

	let showEditModal = $state(false);
	let editingWorkspace = $state<WorkspaceOverviewCard | null>(null);
	let editForm = $state({ name: '' });
	let updating = $state(false);
	const editErrors = new FieldErrors<'name'>();

	let showDeleteModal = $state(false);
	let deletingWorkspace = $state<WorkspaceOverviewCard | null>(null);
	let deleting = $state(false);

	const firstPendingApprovalHref = $derived.by(() => {
		const ws = workspaces.find((w) => w.pending_drafts > 0);
		if (!ws) return undefined;
		return resolve('/(app)/workspace/[workspaceId]/settings/drafts', { workspaceId: ws.id });
	});

	onMount(async () => {
		await Promise.all([loadOverview(), loadTasks(1), loadActivities(1)]);
	});

	async function loadOverview(silent = false) {
		if (!silent) loading = true;
		const res = await overviewApi.getMyOverview();
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else if (res.data) {
			kpi = res.data.kpi;
			workspaces = res.data.workspaces ?? [];
		}
		if (!silent) loading = false;
	}

	async function loadTasks(targetPage = 1, append = false, silent = false) {
		const gen = ++tasksLoadGen;
		if (append) loadingMoreIssues = true;
		else if (!silent) loadingTasks = true;

		const params: Parameters<typeof myApi.getMyIssues>[0] = {
			page: targetPage,
			per_page: 20
		};
		if (selectedWorkspaceFilter) params.workspace_id = selectedWorkspaceFilter;

		if (taskFilter === 'open') {
			params.exclude_done = true;
		} else if (taskFilter === 'in_progress') {
			params.state = 'in_progress';
		} else if (taskFilter === 'urgent') {
			params.exclude_done = true;
			params.priority = 'urgent';
		} else if (taskFilter === 'done') {
			params.state = 'done';
		}

		const res = await myApi.getMyIssues(params);
		if (gen !== tasksLoadGen) return;
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else if (res.data) {
			let items = res.data.items ?? [];
			// If urgent filter returns empty but there are high-priority items, also surface high priority
			if (
				taskFilter === 'urgent' &&
				targetPage === 1 &&
				items.length === 0 &&
				kpi.urgent_high > 0
			) {
				const highRes = await myApi.getMyIssues({
					...params,
					priority: 'high'
				});
				if (gen !== tasksLoadGen) return;
				if (highRes.code === 0 && highRes.data) {
					items = highRes.data.items ?? [];
					issuesTotal = highRes.data.total ?? items.length;
					issuesPage = highRes.data.page ?? 1;
					issuesTotalPages = highRes.data.total_pages ?? 1;
					myIssues = items;
					loadingTasks = false;
					loadingMoreIssues = false;
					return;
				}
			}
			myIssues = append ? [...myIssues, ...items] : items;
			issuesTotal = res.data.total ?? myIssues.length;
			issuesPage = res.data.page ?? targetPage;
			issuesTotalPages = res.data.total_pages ?? 1;
		}

		loadingTasks = false;
		loadingMoreIssues = false;
	}

	async function loadActivities(targetPage = 1, append = false) {
		if (append) loadingMoreActivities = true;
		else loadingActivities = true;

		const res = await myApi.getMyActivities({ page: targetPage, per_page: 10 });
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else if (res.data) {
			const incoming = res.data.items ?? [];
			myActivities = append ? [...myActivities, ...incoming] : incoming;
			activityPeople = append ? { ...res.data.people, ...activityPeople } : res.data.people;
			activitiesPage = res.data.page;
			activitiesTotalPages = res.data.total_pages;
		}

		loadingActivities = false;
		loadingMoreActivities = false;
	}

	function selectTaskFilter(next: TaskFilter) {
		if (taskFilter === next) return;
		taskFilter = next;
		void loadTasks(1, false);
	}

	function onWorkspaceFilterChange() {
		void loadTasks(1, false);
	}

	function nextQuickStatus(current: string): 'in_progress' | 'done' | 'todo' {
		if (current === 'done') return 'todo';
		if (current === 'in_progress') return 'done';
		return 'in_progress';
	}

	async function quickToggleStatus(issue: MyIssue, event: Event) {
		event.stopPropagation();
		if (updatingIssueId) return;
		updatingIssueId = issue.id;
		const next = nextQuickStatus(issue.status);
		const previousIssues = myIssues;
		myIssues = myIssues.map((item) => (item.id === issue.id ? { ...item, status: next } : item));
		const res = await issuesApi.update(issue.id, { status: next });
		if (res.code !== 0) {
			myIssues = previousIssues;
			toast.error(describeResult(res));
		} else {
			toast.success(get(t)('overview.statusUpdated'));
			await Promise.all([loadOverview(true), loadTasks(1, false, true)]);
		}
		updatingIssueId = null;
	}

	function goToProject(workspaceId: string, projectId: string, typeKey: string, event: Event) {
		event.stopPropagation();
		const target =
			typeKey === 'custom_form'
				? resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
						workspaceId,
						projectId
					})
				: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]', {
						workspaceId,
						projectId
					});
		void goto(target);
	}

	function goToIssue(workspaceId: string, projectId: string, issueId: string) {
		void goto(
			resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
				workspaceId,
				projectId,
				issueId
			})
		);
	}

	function openCreateModal() {
		createForm = { slug: '', name: '' };
		slugTouched = false;
		createErrors.clear();
		showCreateModal = true;
	}

	function handleNameInput(event: Event & { currentTarget: HTMLInputElement }) {
		createErrors.clear('name');
		createForm.name = event.currentTarget.value;
		if (!slugTouched) {
			createForm.slug = suggestWorkspaceSlug(createForm.name);
		}
	}

	async function handleCreate() {
		if (creating) return;
		createErrors.clear();
		if (!createForm.name.trim()) {
			createErrors.set('name', get(t)('workspace.enterName'));
		}
		const effectiveSlug = (createForm.slug.trim() || suggestWorkspaceSlug(createForm.name)).trim();
		if (!effectiveSlug) {
			createErrors.set('slug', get(t)('workspace.enterSlug'));
		} else if (!/^[a-z0-9-]+$/.test(effectiveSlug)) {
			createErrors.set('slug', get(t)('workspace.slugHint'));
		}
		if (createErrors.any) {
			void focusFirstInvalid();
			return;
		}

		creating = true;
		const res = await workspacesApi.create({
			slug: effectiveSlug,
			name: createForm.name.trim()
		});
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else if (res.data) {
			toast.success(get(t)('workspace.createSuccess'));
			showCreateModal = false;
			await goto(resolve('/(app)/workspace/[workspaceId]', { workspaceId: res.data.id }));
		}
		creating = false;
	}

	function openEditModal(workspace: WorkspaceOverviewCard, event: Event) {
		event.stopPropagation();
		openMenuWsId = null;
		editErrors.clear();
		editingWorkspace = workspace;
		editForm = { name: workspace.name };
		showEditModal = true;
	}

	async function handleUpdate() {
		if (!editingWorkspace) return;
		editErrors.clear();
		if (!editForm.name.trim()) {
			editErrors.set('name', get(t)('workspace.enterName'));
			void focusFirstInvalid();
			return;
		}
		updating = true;
		const res = await workspacesApi.update(editingWorkspace.id, { name: editForm.name.trim() });
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else {
			toast.success(get(t)('workspace.updateSuccess'));
			showEditModal = false;
			await loadOverview(true);
		}
		updating = false;
	}

	function openDeleteModal(workspace: WorkspaceOverviewCard, event: Event) {
		event.stopPropagation();
		openMenuWsId = null;
		deletingWorkspace = workspace;
		showDeleteModal = true;
	}

	async function handleDelete() {
		if (!deletingWorkspace) return;
		deleting = true;
		const res = await workspacesApi.delete(deletingWorkspace.id);
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else {
			toast.success(get(t)('workspace.deleteSuccess'));
			showDeleteModal = false;
			await loadOverview(true);
		}
		deleting = false;
	}

	function formatStatus(status: string): string {
		const map: Record<string, string> = {
			backlog: $t('issue.backlog'),
			todo: $t('issue.todo'),
			in_progress: $t('issue.inProgress'),
			done: $t('issue.done')
		};
		return map[status] || status;
	}

	function formatPriority(priority: string): string {
		const map: Record<string, string> = {
			low: $t('issue.low'),
			medium: $t('issue.medium'),
			high: $t('issue.high'),
			urgent: $t('issue.urgent')
		};
		return map[priority] || priority;
	}

	function getStatusClass(status: string): string {
		const map: Record<string, string> = {
			backlog: 'bg-surface text-fg-muted',
			todo: 'bg-surface text-fg',
			in_progress: 'bg-warning-soft text-warning',
			done: 'bg-success-soft text-success'
		};
		return map[status] || 'bg-surface text-fg';
	}

	function getPriorityClass(priority: string): string {
		const map: Record<string, string> = {
			low: 'bg-surface text-fg-muted',
			medium: 'bg-surface text-fg',
			high: 'bg-warning-soft text-warning',
			urgent: 'bg-danger-soft text-danger'
		};
		return map[priority] || 'bg-surface text-fg';
	}

	function isOverdue(issue: MyIssue): boolean {
		if (issue.status === 'done' || !issue.due_at) return false;
		const ts = Date.parse(issue.due_at);
		return !Number.isNaN(ts) && ts < Date.now();
	}

	function completionRate(done: number, open: number): number {
		const total = done + open;
		return total > 0 ? Math.round((done / total) * 100) : 0;
	}

	function formatActivity(activity: MyActivity): string {
		const detail = activity.detail || {};
		const from = typeof detail.from === 'string' ? detail.from : '';
		const to = typeof detail.to === 'string' ? detail.to : '';
		const labelName = typeof detail.label_name === 'string' ? detail.label_name : '';

		switch (activity.action) {
			case 'assigned':
				return to
					? $t('activity.assigned', {
							values: { name: personLabelById(activityPeople, to, $t) }
						})
					: $t('activity.unassigned');
			case 'status_changed':
				return $t('activity.statusChanged', {
					values: { from: formatStatus(from), to: formatStatus(to) }
				});
			case 'priority_changed':
				return $t('activity.priorityChanged', {
					values: { from: formatPriority(from), to: formatPriority(to) }
				});
			case 'sprint_changed':
				return to
					? $t('activity.sprintChanged', { values: { name: $t('people.unknownSprint') } })
					: $t('activity.sprintRemoved');
			case 'milestone_changed':
				return milestoneActivityText($t, detail, () => null);
			case 'label_added':
				return $t('activity.labelAdded', { values: { name: labelName } });
			case 'label_removed':
				return $t('activity.labelRemoved', { values: { name: labelName } });
			case 'comment_added':
				return $t('activity.commentAdded');
			case 'comment_edited':
				return $t('activity.commentEdited');
			case 'comment_deleted': {
				const preview =
					typeof detail.content_preview === 'string' ? detail.content_preview.trim() : '';
				return preview
					? $t('activity.commentDeletedWithPreview', { values: { preview } })
					: $t('activity.commentDeleted');
			}
			default:
				return (
					itemFieldActivityText($t, activity.action, detail) ??
					(activity.action || $t('common.unknownAction'))
				);
		}
	}
</script>

<svelte:window
	onclick={() => (openMenuWsId = null)}
	onkeydown={(event) => {
		if (event.key === 'Escape' && openMenuWsId !== null) {
			openMenuWsId = null;
		}
	}}
/>

<div class="mx-auto max-w-7xl space-y-6">
	<!-- Header -->
	<PageHeader
		flush
		title={$authStore.user
			? $t('uxP4.overview.welcomeUser', {
					values: { name: $authStore.user.name || $authStore.user.email }
				})
			: $t('workspace.welcome')}
		description={$t('overview.personalHallSubtitle')}
		primary={{
			id: 'create-workspace',
			label: $t('workspace.createWorkspace'),
			kind: 'primary',
			run: openCreateModal
		}}
	/>

	<!-- KPI Strip -->
	<section
		class="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5"
		aria-label={$t('overview.kpiLabel')}
	>
		<KpiCard
			label={$t('overview.kpiInProgress')}
			value={kpi.in_progress}
			sub={$t('overview.kpiOpenSub', { values: { count: kpi.open_total } })}
			icon={PlayCircle}
			active={taskFilter === 'in_progress'}
			onclick={() => selectTaskFilter('in_progress')}
		/>
		<KpiCard
			label={$t('overview.kpiTodo')}
			value={kpi.todo + kpi.backlog}
			sub={`${$t('issue.done')} ${kpi.done}`}
			icon={CheckCircle2}
			active={taskFilter === 'open'}
			onclick={() => selectTaskFilter('open')}
		/>
		<KpiCard
			label={$t('overview.kpiUrgentOverdue')}
			value={kpi.urgent_high}
			sub={kpi.overdue > 0
				? $t('overview.kpiOverdueSub', { values: { count: kpi.overdue } })
				: $t('overview.kpiAllClear')}
			tone={kpi.overdue > 0 || kpi.urgent_high > 0 ? 'danger' : 'neutral'}
			icon={AlertTriangle}
			active={taskFilter === 'urgent'}
			onclick={() => selectTaskFilter('urgent')}
		/>
		<KpiCard
			label={$t('overview.kpiUnread')}
			value={kpi.unread_notifications}
			tone={kpi.unread_notifications > 0 ? 'accent' : 'neutral'}
			icon={Bell}
			href={resolve('/(app)/inbox')}
		/>
		<KpiCard
			label={$t('overview.kpiPendingApprovals')}
			value={kpi.pending_approvals}
			sub={kpi.pending_approvals === 0 ? $t('overview.kpiAllClear') : undefined}
			tone={kpi.pending_approvals > 0 ? 'warning' : 'neutral'}
			icon={ShieldAlert}
			href={firstPendingApprovalHref}
		/>
	</section>

	<!-- Workspaces Section -->
	<section class="space-y-3">
		<div class="flex items-center justify-between">
			<h2 class="text-subhead font-semibold text-fg">
				{$t('overview.workspacesSection')}
				{#if !loading}
					<span class="ml-1.5 text-support font-normal text-fg-muted">({workspaces.length})</span>
				{/if}
			</h2>
		</div>

		{#if loading}
			<div class="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
				{#each [1, 2, 3] as idx (idx)}
					<div class="h-44 animate-pulse rounded-card border border-line bg-raised p-5"></div>
				{/each}
			</div>
		{:else if workspaces.length === 0}
			<EmptyState icon="office" title={$t('workspace.none')} description={$t('workspace.noneDesc')}>
				{#snippet action()}
					<Button variant="primary" onclick={openCreateModal}>
						{$t('workspace.createWorkspace')}
					</Button>
				{/snippet}
			</EmptyState>
		{:else}
			<div class="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
				{#each workspaces as ws (ws.id)}
					{@const totalIssues = ws.open_issues + ws.done_issues}
					{@const rate = completionRate(ws.done_issues, ws.open_issues)}
					{@const isAdmin = ws.role === 'owner' || ws.role === 'admin'}
					<article
						class="group relative flex flex-col justify-between gap-4 rounded-card border border-line bg-raised p-5 text-left motion-safe:transition-all hover:-translate-y-0.5 hover:border-line-strong hover:bg-surface/40"
					>
						<div class="space-y-3">
							<div class="flex items-start justify-between gap-3">
								<div class="flex min-w-0 items-center gap-3">
									<div
										class="flex h-10 w-10 shrink-0 items-center justify-center rounded-card bg-avatar text-body font-semibold text-on-avatar"
									>
										{ws.name.charAt(0).toUpperCase()}
									</div>
									<div class="min-w-0">
										<div class="flex items-center gap-2">
											<h3 class="truncate text-subhead font-semibold text-fg">
												<a
													href={resolve('/(app)/workspace/[workspaceId]', { workspaceId: ws.id })}
													class="after:absolute after:inset-0 after:content-[''] focus-visible:outline-none focus-visible:after:rounded-card focus-visible:after:ring-2 focus-visible:after:ring-primary"
												>
													{ws.name}
												</a>
											</h3>
											<span
												class="shrink-0 rounded-full bg-surface px-2 py-0.5 text-caption font-medium text-fg-muted"
											>
												{$t(`roles.${ws.role}`)}
											</span>
										</div>
										<div
											class="mt-0.5 flex flex-wrap items-center gap-x-2.5 text-caption text-fg-muted"
										>
											<span class="inline-flex items-center gap-1">
												<FolderKanban class="h-3.5 w-3.5" aria-hidden={true} />
												{$t('overview.workspaceProjects', { values: { count: ws.project_count } })}
											</span>
											<span class="inline-flex items-center gap-1">
												<Users class="h-3.5 w-3.5" aria-hidden={true} />
												{$t('uxP4.overview.workspaceMembers', {
													values: { humans: ws.member_count, bots: ws.bot_count }
												})}
											</span>
										</div>
									</div>
								</div>

								{#if isAdmin}
									<div class="relative z-10 shrink-0">
										<button
											type="button"
											class="rounded-control p-1.5 text-fg-muted motion-safe:transition-colors hover:bg-surface hover:text-fg"
											aria-label={$t('overview.moreActions')}
											title={$t('overview.moreActions')}
											onclick={(e) => {
												e.stopPropagation();
												openMenuWsId = openMenuWsId === ws.id ? null : ws.id;
											}}
										>
											<Ellipsis class="h-4 w-4" aria-hidden={true} />
										</button>
										{#if openMenuWsId === ws.id}
											<div
												class="absolute right-0 top-full z-20 mt-1 w-36 rounded-card border border-line bg-raised py-1 shadow-md"
												role="menu"
											>
												<button
													type="button"
													role="menuitem"
													class="block w-full px-3 py-1.5 text-left text-meta text-fg hover:bg-surface"
													onclick={(e) => openEditModal(ws, e)}
												>
													{$t('common.edit')}
												</button>
												<button
													type="button"
													role="menuitem"
													class="block w-full px-3 py-1.5 text-left text-meta text-fg hover:bg-surface"
													onclick={(e) => {
														e.stopPropagation();
														openMenuWsId = null;
														void goto(
															resolve('/(app)/workspace/[workspaceId]/settings', {
																workspaceId: ws.id
															})
														);
													}}
												>
													{$t('overview.openSettings')}
												</button>
												<button
													type="button"
													role="menuitem"
													class="block w-full px-3 py-1.5 text-left text-meta text-danger hover:bg-danger-soft"
													onclick={(e) => openDeleteModal(ws, e)}
												>
													{$t('workspace.deleteWorkspace')}
												</button>
											</div>
										{/if}
									</div>
								{/if}
							</div>

							<!-- Progress / Business Data Summary -->
							{#if totalIssues > 0}
								<div class="space-y-1.5">
									<div class="flex items-center justify-between text-caption">
										<span class="text-fg-muted">
											{$t('overview.workspaceOpenCount', { values: { count: ws.open_issues } })}
										</span>
										<span class="font-medium text-fg">
											{$t('overview.workspaceDoneRate', { values: { rate } })}
										</span>
									</div>
									<ProgressBar done={ws.done_issues} total={totalIssues} compact />
								</div>
							{:else if ws.form_count > 0 || ws.record_count > 0}
								<div
									class="flex items-center gap-2 rounded-control bg-surface px-3 py-2 text-caption text-fg-muted"
								>
									<TableProperties class="h-4 w-4 shrink-0" aria-hidden={true} />
									<span>
										{ws.form_count}
										{$t('shell.projectNav.forms')} ·
										{$t('overview.workspaceRecords', { values: { count: ws.record_count } })}
										{#if ws.records_last_7d > 0}
											· <strong class="text-fg"
												>{$t('overview.workspaceRecords7d', {
													values: { count: ws.records_last_7d }
												})}</strong
											>
										{/if}
									</span>
								</div>
							{/if}

							<!-- Alert / Draft Signals -->
							{#if ws.urgent_issues > 0 || ws.pending_drafts > 0 || ws.open_alerts > 0}
								<div class="flex flex-wrap gap-1.5">
									{#if ws.urgent_issues > 0}
										<span
											class="rounded-full bg-danger-soft px-2 py-0.5 text-caption font-medium text-danger"
										>
											{$t('overview.workspaceUrgent', { values: { count: ws.urgent_issues } })}
										</span>
									{/if}
									{#if ws.pending_drafts > 0}
										<span
											class="rounded-full bg-warning-soft px-2 py-0.5 text-caption font-medium text-warning"
										>
											{$t('overview.workspacePendingDrafts', {
												values: { count: ws.pending_drafts }
											})}
										</span>
									{/if}
									{#if ws.open_alerts > 0}
										<span
											class="rounded-full bg-danger-soft px-2 py-0.5 text-caption font-medium text-danger"
										>
											{$t('overview.workspaceAlerts', { values: { count: ws.open_alerts } })}
										</span>
									{/if}
								</div>
							{/if}
						</div>

						<!-- Footer: Quick project pills + Last active -->
						<div
							class="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3"
						>
							<div class="flex flex-wrap items-center gap-1.5">
								{#each ws.recent_projects as proj (proj.id)}
									<button
										type="button"
										onclick={(e) => goToProject(ws.id, proj.id, proj.type_key, e)}
										class="relative z-10 inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2 py-0.5 text-caption font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-raised"
										title={proj.name}
									>
										<span class="font-mono text-fg-muted">{proj.key}</span>
										<span class="max-w-24 truncate">{proj.name}</span>
									</button>
								{/each}
							</div>
							<span class="text-caption text-fg-muted">
								{#if ws.last_activity_at}
									{$t('overview.workspaceLastActive', {
										values: { time: timeAgo(ws.last_activity_at, $t) }
									})}
								{:else}
									{timeAgo(ws.updated_at, $t)}
								{/if}
							</span>
						</div>
					</article>
				{/each}
			</div>
		{/if}
	</section>

	<!-- Bottom 2-Column Area: My Tasks + Needs Attention / Activity -->
	{#if workspaces.length > 0}
		<div class="grid grid-cols-1 gap-6 xl:grid-cols-5">
			<!-- Left: Actionable My Tasks -->
			<section class="rounded-card border border-line bg-raised p-5 xl:col-span-3">
				<div class="mb-4 flex flex-wrap items-center justify-between gap-3">
					<div class="flex items-center gap-2">
						<h2 class="text-subhead font-semibold text-fg">{$t('overview.myTasksSection')}</h2>
						<span
							class="rounded-full bg-surface px-2 py-0.5 text-caption font-medium text-fg-muted"
						>
							{issuesTotal}
						</span>
					</div>
					<div class="flex flex-wrap items-center gap-2">
						{#if workspaces.length > 1}
							<select
								aria-label={$t('overview.filterAllWorkspaces')}
								bind:value={selectedWorkspaceFilter}
								onchange={onWorkspaceFilterChange}
								class="rounded-control border border-input bg-field px-2.5 py-1 text-meta text-fg"
							>
								<option value="">{$t('overview.filterAllWorkspaces')}</option>
								{#each workspaces as ws (ws.id)}
									<option value={ws.id}>{ws.name}</option>
								{/each}
							</select>
						{/if}
						<a
							href={resolve('/(app)/my-work')}
							class="text-meta font-medium text-fg-muted hover:text-fg hover:underline"
						>
							{$t('overview.viewAllMyWork')}
						</a>
					</div>
				</div>

				<!-- Filter Tabs -->
				<div class="mb-4 flex flex-wrap gap-1.5 border-b border-line pb-3">
					{#each [{ id: 'open', label: $t('overview.filterOpen'), count: kpi.open_total }, { id: 'in_progress', label: $t('overview.filterInProgress'), count: kpi.in_progress }, { id: 'urgent', label: $t('overview.filterUrgent'), count: kpi.urgent_high }, { id: 'done', label: $t('overview.filterDone'), count: kpi.done }] as tab (tab.id)}
						<button
							type="button"
							onclick={() => selectTaskFilter(tab.id as TaskFilter)}
							class="inline-flex items-center gap-1.5 rounded-control px-3 py-1.5 text-meta font-medium motion-safe:transition-colors {taskFilter ===
							tab.id
								? 'bg-primary text-on-primary'
								: 'bg-surface text-fg-muted hover:text-fg'}"
						>
							<span>{tab.label}</span>
							<span class="text-caption opacity-80">{tab.count}</span>
						</button>
					{/each}
				</div>

				{#if loadingTasks}
					<div class="py-10 text-center text-support text-fg-muted">{$t('common.loading')}</div>
				{:else if myIssues.length === 0}
					<div class="py-10 text-center text-support text-fg-muted">
						{$t('overview.noTasksInFilter')}
					</div>
				{:else}
					<div class="divide-y divide-line">
						{#each myIssues as issue (issue.id)}
							{@const overdue = isOverdue(issue)}
							<div
								class="group flex items-center gap-3 py-2.5 motion-safe:transition-colors hover:bg-surface/50 -mx-2 px-2 rounded-control"
							>
								<button
									type="button"
									disabled={updatingIssueId === issue.id}
									onclick={(e) => quickToggleStatus(issue, e)}
									title={issue.status === 'done'
										? $t('overview.markTodo')
										: issue.status === 'in_progress'
											? $t('overview.markDone')
											: $t('overview.markInProgress')}
									class="shrink-0 text-fg-muted motion-safe:transition-colors hover:text-fg disabled:opacity-40"
								>
									{#if issue.status === 'done'}
										<CheckCircle2 class="h-4 w-4 text-success" />
									{:else if issue.status === 'in_progress'}
										<PlayCircle class="h-4 w-4 text-warning" />
									{:else}
										<Circle class="h-4 w-4" />
									{/if}
								</button>

								<button
									type="button"
									onclick={() => goToIssue(issue.workspace_id, issue.project_id, issue.id)}
									class="min-w-0 flex-1 text-left"
								>
									<div class="flex items-center gap-2">
										<span class="shrink-0 font-mono text-caption text-fg-muted">
											{issue.identifier}
										</span>
										<span
											class="truncate text-support font-medium {issue.status === 'done'
												? 'text-fg-muted line-through'
												: 'text-fg'}"
										>
											{issue.title}
										</span>
									</div>
									<div class="mt-1 flex flex-wrap items-center gap-1.5 text-caption">
										<span class={`rounded-full px-2 py-0.5 ${getStatusClass(issue.status)}`}>
											{formatStatus(issue.status)}
										</span>
										<span class={`rounded-full px-2 py-0.5 ${getPriorityClass(issue.priority)}`}>
											{formatPriority(issue.priority)}
										</span>
										{#if overdue}
											<span class="rounded-full bg-danger-soft px-2 py-0.5 font-medium text-danger">
												{$t('overview.overdueBadge')}
											</span>
										{/if}
										<span class="text-fg-muted">{issue.project_name}</span>
									</div>
								</button>

								<span class="shrink-0 text-caption text-fg-muted">
									{timeAgo(issue.updated_at, $t)}
								</span>
							</div>
						{/each}
					</div>

					<div
						class="mt-4 flex items-center justify-between border-t border-line pt-3 text-caption text-fg-muted"
					>
						<span>
							{$t('overview.showingCount', {
								values: { shown: myIssues.length, total: issuesTotal }
							})}
						</span>
						{#if issuesPage < issuesTotalPages}
							<button
								type="button"
								disabled={loadingMoreIssues}
								onclick={() => loadTasks(issuesPage + 1, true)}
								class="rounded-control border border-line px-3 py-1 text-meta font-medium text-fg hover:bg-surface disabled:opacity-50"
							>
								{loadingMoreIssues ? $t('common.loading') : $t('overview.loadMoreIssues')}
							</button>
						{/if}
					</div>
				{/if}
			</section>

			<!-- Right: Needs Attention + Activity -->
			<div class="space-y-5 xl:col-span-2">
				{#if kpi.unread_notifications > 0 || kpi.pending_approvals > 0}
					<section class="rounded-card border border-line bg-raised p-5 space-y-3">
						<h2 class="text-subhead font-semibold text-fg">{$t('overview.needsAttention')}</h2>
						<div class="space-y-2">
							{#if kpi.pending_approvals > 0 && firstPendingApprovalHref}
								<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- resolved above -->
								<a
									href={firstPendingApprovalHref}
									class="flex items-center justify-between gap-2 rounded-control border border-warning/30 bg-warning-soft/40 px-3 py-2.5 text-support text-warning motion-safe:transition-colors hover:bg-warning-soft"
								>
									<span class="inline-flex items-center gap-2 font-medium">
										<ShieldAlert class="h-4 w-4 shrink-0" aria-hidden={true} />
										{$t('overview.kpiPendingApprovals')}
									</span>
									<span class="font-semibold">{kpi.pending_approvals}</span>
								</a>
							{/if}
							{#if kpi.unread_notifications > 0}
								<a
									href={resolve('/(app)/inbox')}
									class="flex items-center justify-between gap-2 rounded-control border border-line bg-surface px-3 py-2.5 text-support text-fg motion-safe:transition-colors hover:border-line-strong"
								>
									<span class="inline-flex items-center gap-2 font-medium">
										<Inbox class="h-4 w-4 shrink-0 text-fg-muted" aria-hidden={true} />
										{$t('overview.kpiUnread')}
									</span>
									<span
										class="rounded-full bg-primary px-2 py-0.5 text-caption font-semibold text-on-primary"
									>
										{kpi.unread_notifications}
									</span>
								</a>
							{/if}
						</div>
					</section>
				{/if}

				<section class="rounded-card border border-line bg-raised p-5">
					<div class="mb-4 flex items-center justify-between">
						<h2 class="flex items-center gap-2 text-subhead font-semibold text-fg">
							<Clock class="h-4 w-4 text-fg-muted" aria-hidden={true} />
							{$t('overview.recentActivity')}
						</h2>
						<a
							href={resolve('/(app)/inbox')}
							class="text-caption font-medium text-fg-muted hover:text-fg hover:underline"
						>
							{$t('overview.viewAllNotifications')}
						</a>
					</div>

					{#if loadingActivities}
						<div class="py-8 text-center text-support text-fg-muted">{$t('common.loading')}</div>
					{:else if myActivities.length === 0}
						<div class="py-8 text-center text-support text-fg-muted">
							{$t('workspace.noActivity')}
						</div>
					{:else}
						<div class="space-y-3">
							{#each myActivities as activity, index (activity.id)}
								<div class="flex items-start gap-2.5">
									<div class="flex min-h-9 flex-col items-center pt-1.5">
										<div class="h-2 w-2 rounded-full bg-fg-muted"></div>
										<div
											class="mt-1 w-px flex-1 bg-line"
											class:opacity-0={index === myActivities.length - 1}
										></div>
									</div>
									<button
										type="button"
										class="min-w-0 flex-1 rounded-control px-1.5 py-0.5 text-left hover:bg-surface"
										onclick={() =>
											goToIssue(activity.workspace_id, activity.project_id, activity.issue_id)}
									>
										<p class="text-meta text-fg">
											<span class="font-medium">
												{nameOrSomeone(activity.author_name, $t)}
											</span>
											<span class="ml-1 text-fg-muted">{formatActivity(activity)}</span>
										</p>
										<p class="truncate text-caption text-fg-muted">
											{activity.identifier} · {activity.issue_title} · {timeAgo(
												activity.created_at,
												$t
											)}
										</p>
									</button>
								</div>
							{/each}
						</div>
						{#if activitiesPage < activitiesTotalPages}
							<div class="mt-4 flex justify-center">
								<button
									type="button"
									onclick={() => loadActivities(activitiesPage + 1, true)}
									disabled={loadingMoreActivities}
									class="rounded-control px-3 py-1.5 text-meta font-medium text-fg hover:bg-surface disabled:opacity-50"
								>
									{loadingMoreActivities ? $t('common.loading') : $t('workspace.loadMore')}
								</button>
							</div>
						{/if}
					{/if}
				</section>
			</div>
		</div>
	{/if}
</div>

<!-- Create Workspace Modal (Simplified: only name required, slug auto-generated & collapsible) -->
<Modal bind:open={showCreateModal} title={$t('workspace.createWorkspace')}>
	<form
		novalidate
		onsubmit={(e) => {
			e.preventDefault();
			handleCreate();
		}}
		class="space-y-4"
	>
		<Input
			label={$t('workspace.name')}
			placeholder={$t('workspace.namePlaceholder')}
			value={createForm.name}
			error={createErrors.get('name')}
			oninput={handleNameInput}
			required
			maxlength={50}
		/>
		{#if createForm.slug && !slugTouched}
			<p class="text-caption text-fg-muted">
				{$t('overview.autoGeneratedSlug', { values: { slug: createForm.slug } })}
			</p>
		{/if}
		<details class="rounded-control border border-line bg-surface/50 px-3 py-2">
			<summary class="cursor-pointer text-meta font-medium text-fg-muted">
				{$t('overview.advancedOptions')}
			</summary>
			<div class="mt-3">
				<Input
					label={$t('workspace.slug')}
					placeholder={$t('workspace.slugPlaceholder')}
					bind:value={createForm.slug}
					error={createErrors.get('slug')}
					oninput={() => {
						slugTouched = true;
						createErrors.clear('slug');
					}}
					pattern="[a-z0-9-]+"
					maxlength={30}
					helperText={$t('workspace.slugHint')}
				/>
			</div>
		</details>
	</form>

	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showCreateModal = false)}>
			{$t('common.cancel')}
		</Button>
		<Button variant="primary" type="button" loading={creating} onclick={handleCreate}>
			{$t('common.create')}
		</Button>
	{/snippet}
</Modal>

<!-- Edit Workspace Modal -->
<Modal bind:open={showEditModal} title={$t('workspace.editWorkspace')}>
	<form
		novalidate
		onsubmit={(e) => {
			e.preventDefault();
			handleUpdate();
		}}
		class="space-y-4"
	>
		<Input
			label={$t('workspace.name')}
			placeholder={$t('workspace.namePlaceholder')}
			bind:value={editForm.name}
			error={editErrors.get('name')}
			oninput={() => editErrors.clear('name')}
			required
			maxlength={50}
		/>
	</form>

	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showEditModal = false)}>
			{$t('common.cancel')}
		</Button>
		<Button variant="primary" type="submit" loading={updating} onclick={handleUpdate}>
			{$t('common.save')}
		</Button>
	{/snippet}
</Modal>

<!-- Delete Workspace Modal -->
<Modal bind:open={showDeleteModal} title={$t('workspace.deleteWorkspace')}>
	<div class="space-y-4">
		<p class="text-fg">
			{$t('workspace.deleteConfirm', { values: { name: deletingWorkspace?.name } })}
		</p>
		<div class="rounded-control border bg-danger-soft p-4">
			<p class="text-support text-danger">{$t('workspace.deleteWarning')}</p>
		</div>
	</div>

	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showDeleteModal = false)}>
			{$t('common.cancel')}
		</Button>
		<Button variant="danger-quiet" loading={deleting} onclick={handleDelete}>
			{$t('workspace.confirmDelete')}
		</Button>
	{/snippet}
</Modal>
