<script lang="ts">
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import {
		Bot,
		CheckCircle2,
		Code2,
		Ellipsis,
		Flag,
		FolderKanban,
		Globe,
		Kanban,
		Layers,
		ListChecks,
		Plus,
		Puzzle,
		Repeat,
		Search,
		Settings,
		ShieldAlert,
		Sparkles,
		TableProperties,
		Users,
		Workflow
	} from '@lucide/svelte';
	import EmptyState from '#lib/components/EmptyState.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import Input from '#lib/components/Input.svelte';
	import { pickText } from '#lib/market/logic.js';
	import { friendlyPackageTitle } from '#lib/market/scenario-meta.js';
	import Button from '#lib/ui/button/Button.svelte';
	import DestructiveDialog from '#lib/ui/dialog/DestructiveDialog.svelte';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import FlowSharedBlockList from '#lib/components/flow/FlowSharedBlockList.svelte';
	import KpiCard from '#lib/components/overview/KpiCard.svelte';
	import ProgressBar from '#lib/components/overview/ProgressBar.svelte';
	import WorkloadList from '#lib/components/overview/WorkloadList.svelte';
	import PresetPickerModal from '#lib/spaces/PresetPickerModal.svelte';
	import {
		overviewApi,
		type WorkspaceOverviewResponse,
		type WorkspaceProjectCard
	} from '#lib/api/overview.js';
	import { projectsApi, type ProjectType, type TemplatePackage } from '#lib/api/projects.js';
	import { workflowsApi, type WorkflowSummary } from '#lib/api/workflows.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { toast } from '#lib/stores/toast.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import { timeAgo } from '#lib/utils/timeago.js';
	import { projectTypeDescription, projectTypeName } from '#lib/utils/project-type-i18n.js';
	import { suggestProjectKey } from '#lib/project/preferred-view.js';
	import { isWorkspaceAdminRole, rememberWorkspaceName } from '#lib/workspace/home.js';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));

	let view = $state<'loading' | 'ready' | 'not_found' | 'failed'>('loading');
	let overview = $state<WorkspaceOverviewResponse | null>(null);
	let projectTypes = $state<ProjectType[]>([]);
	let templatePackages = $state<TemplatePackage[]>([]);

	// Project matrix filter & sort
	let searchQuery = $state('');
	let typeFilter = $state<'all' | 'code' | 'form'>('all');
	let sortBy = $state<'recent' | 'name' | 'open'>('recent');
	let openMenuProjectId = $state<string | null>(null);

	// Create project modal
	let showCreateModal = $state(false);
	let showPresetModal = $state(false);
	let keyTouched = $state(false);
	let createForm = $state({
		name: '',
		key: '',
		description: '',
		type_key: 'code_project',
		template_package: ''
	});
	let creating = $state(false);
	const createErrors = new FieldErrors<'name' | 'key'>();

	// Edit project modal
	let showEditModal = $state(false);
	let editingProject = $state<WorkspaceProjectCard | null>(null);
	let editForm = $state({ name: '', description: '', workflow_id: '' });
	let availableWorkflows = $state<WorkflowSummary[]>([]);
	let updating = $state(false);
	const editErrors = new FieldErrors<'name'>();

	// Delete project modal
	let showDeleteModal = $state(false);
	let deletingProject = $state<WorkspaceProjectCard | null>(null);
	let deleteConfirmInput = $state('');
	let deleting = $state(false);
	const deleteNameMatches = $derived(
		deletingProject !== null && deleteConfirmInput.trim() === deletingProject.name
	);

	const isAdmin = $derived(isWorkspaceAdminRole(overview?.role ?? null));

	const selectableProjectTypes = $derived.by(() => {
		const preferred = ['code_project', 'custom_form'];
		const ordered = preferred
			.map((key) => projectTypes.find((item) => item.key === key))
			.filter((item): item is ProjectType => Boolean(item));
		return ordered.length > 0 ? ordered : projectTypes;
	});

	const completionRate = $derived.by(() => {
		if (!overview || overview.kpi.issues_total === 0) return 0;
		return Math.round((overview.kpi.done_issues / overview.kpi.issues_total) * 100);
	});

	const filteredProjects = $derived.by(() => {
		const list = overview?.projects ?? [];
		const q = searchQuery.trim().toLowerCase();
		let result = list.filter((p) => {
			if (typeFilter === 'form' && p.type_key !== 'custom_form') return false;
			if (typeFilter === 'code' && p.type_key === 'custom_form') return false;
			if (!q) return true;
			return (
				p.name.toLowerCase().includes(q) ||
				p.key.toLowerCase().includes(q) ||
				p.description.toLowerCase().includes(q)
			);
		});
		if (sortBy === 'name') {
			result = [...result].sort((a, b) => a.name.localeCompare(b.name));
		} else if (sortBy === 'open') {
			result = [...result].sort((a, b) => openCount(b) - openCount(a));
		} else {
			result = [...result].sort((a, b) => Date.parse(b.updated_at) - Date.parse(a.updated_at));
		}
		return result;
	});

	function openCount(project: WorkspaceProjectCard): number {
		const done = project.issue_counts.by_state?.done ?? 0;
		return Math.max(0, project.issue_counts.total - done);
	}

	function stateCount(
		project: WorkspaceProjectCard,
		state: 'backlog' | 'todo' | 'in_progress' | 'done'
	): number {
		return project.issue_counts.by_state?.[state] ?? 0;
	}

	function projectHref(project: WorkspaceProjectCard): string {
		const params = { workspaceId, projectId: project.id };
		return project.type_key === 'custom_form'
			? resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', params)
			: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]', params);
	}

	function openProject(project: WorkspaceProjectCard) {
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- projectHref uses resolve()
		void goto(projectHref(project));
	}

	function sprintDaysText(endDate: string | null): string | null {
		if (!endDate) return null;
		const end = Date.parse(`${endDate}T23:59:59Z`);
		if (Number.isNaN(end)) return null;
		const diff = Math.ceil((end - Date.now()) / 86_400_000);
		if (diff < 0) return get(t)('overview.sprintEnded');
		return get(t)('overview.sprintDaysLeft', { values: { days: diff } });
	}

	async function load() {
		view = 'loading';
		const [res, typesRes, templatesRes] = await Promise.all([
			overviewApi.getWorkspaceOverview(workspaceId),
			projectsApi.listTypes(workspaceId),
			projectsApi.listTemplatePackages(workspaceId)
		]);

		if (res.code !== 0 || !res.data) {
			if (
				res.code === 403 ||
				res.code === 404 ||
				res.error_code === 'forbidden' ||
				res.error_code === 'not_found'
			) {
				view = 'not_found';
			} else {
				view = 'failed';
			}
			return;
		}

		overview = res.data;
		rememberWorkspaceName(workspaceId, res.data.workspace.name);

		if (typesRes.code === 0 && typesRes.data) {
			projectTypes = typesRes.data.items ?? [];
		}
		if (templatesRes.code === 0 && templatesRes.data) {
			templatePackages = (templatesRes.data.items ?? []).filter(
				(item) => item.tier === 'builtin' && !item.custom_code
			);
		}
		view = 'ready';

		if (page.url.searchParams.get('create') === '1') {
			openCreateModal();
		}
	}

	onMount(() => {
		void load();
	});

	function openCreateModal() {
		createErrors.clear();
		keyTouched = false;
		createForm = {
			name: '',
			key: '',
			description: '',
			type_key: projectTypes.some((item) => item.key === 'code_project')
				? 'code_project'
				: (projectTypes[0]?.key ?? 'code_project'),
			template_package: ''
		};
		showCreateModal = true;
	}

	function handleProjectNameInput(event: Event & { currentTarget: HTMLInputElement }) {
		createErrors.clear('name');
		createForm.name = event.currentTarget.value;
		if (!keyTouched) {
			createForm.key = suggestProjectKey(createForm.name);
		}
	}

	async function handleCreate() {
		if (creating) return;
		createErrors.clear();
		if (!createForm.name.trim()) createErrors.set('name', get(t)('project.enterName'));
		const effectiveKey = (
			createForm.key.trim() || suggestProjectKey(createForm.name)
		).toUpperCase();
		if (!effectiveKey) createErrors.set('key', get(t)('project.enterKey'));
		else if (!/^[A-Z0-9]{2,10}$/.test(effectiveKey)) {
			createErrors.set('key', get(t)('project.keyValidation'));
		}
		if (createErrors.any) {
			void focusFirstInvalid();
			return;
		}

		creating = true;
		const res = await projectsApi.create(workspaceId, {
			name: createForm.name.trim(),
			key: effectiveKey,
			description: createForm.description.trim() || undefined,
			type_key: createForm.template_package ? undefined : createForm.type_key || 'code_project',
			template_package: createForm.template_package || undefined
		});
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else if (res.data) {
			toast.success(get(t)('project.createSuccess'));
			showCreateModal = false;
			void projectOptionsStore.ensureLoaded(true);
			await load();
		}
		creating = false;
	}

	async function openEditModal(project: WorkspaceProjectCard, event: Event) {
		event.stopPropagation();
		openMenuProjectId = null;
		editErrors.clear();
		editingProject = project;
		editForm = {
			name: project.name,
			description: project.description || '',
			workflow_id: ''
		};
		const wfRes = await workflowsApi.listByWorkspace(workspaceId);
		if (wfRes.code === 0 && wfRes.data) {
			availableWorkflows = wfRes.data.items ?? [];
		}
		showEditModal = true;
	}

	async function handleUpdate() {
		if (!editingProject) return;
		editErrors.clear();
		if (!editForm.name.trim()) {
			editErrors.set('name', get(t)('project.enterName'));
			void focusFirstInvalid();
			return;
		}
		updating = true;
		const res = await projectsApi.update(editingProject.id, {
			name: editForm.name.trim(),
			description: editForm.description.trim() || undefined,
			expected_updated_at: editingProject.updated_at
		});
		if (res.code !== 0) {
			toast.error(describeResult(res));
			updating = false;
			return;
		}
		if (editForm.workflow_id !== '') {
			const wfRes = await workflowsApi.setProjectWorkflow(
				editingProject.id,
				editForm.workflow_id || null
			);
			if (wfRes.code !== 0) {
				toast.error(describeResult(wfRes));
				updating = false;
				return;
			}
		}
		toast.success(get(t)('project.updateSuccess'));
		showEditModal = false;
		void projectOptionsStore.ensureLoaded(true);
		await load();
		updating = false;
	}

	function openDeleteModal(project: WorkspaceProjectCard, event: Event) {
		event.stopPropagation();
		openMenuProjectId = null;
		deletingProject = project;
		deleteConfirmInput = '';
		showDeleteModal = true;
	}

	async function handleDelete() {
		if (!deletingProject || !deleteNameMatches) return;
		deleting = true;
		const res = await projectsApi.delete(deletingProject.id);
		if (res.code !== 0) {
			toast.error(describeResult(res));
		} else {
			toast.success(get(t)('project.deleteSuccess'));
			showDeleteModal = false;
			deleteConfirmInput = '';
			void projectOptionsStore.ensureLoaded(true);
			await load();
		}
		deleting = false;
	}
</script>

<svelte:window onclick={() => (openMenuProjectId = null)} />

<div class="mx-auto max-w-7xl space-y-6">
	{#if view === 'loading'}
		<div class="space-y-4" role="status" aria-live="polite">
			<div class="h-14 animate-pulse rounded-card border border-line bg-raised"></div>
			<div class="grid grid-cols-2 gap-3 lg:grid-cols-6">
				{#each [1, 2, 3, 4, 5, 6] as idx (idx)}
					<div class="h-24 animate-pulse rounded-card border border-line bg-raised"></div>
				{/each}
			</div>
			<div class="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
				{#each [1, 2, 3] as idx (idx)}
					<div class="h-52 animate-pulse rounded-card border border-line bg-raised"></div>
				{/each}
			</div>
		</div>
	{:else if view === 'not_found'}
		<div data-testid="workspace-home-not-found" role="alert" class="space-y-4">
			<EmptyState
				icon="office"
				title={$t('workspace.home.notFoundTitle')}
				description={$t('workspace.home.notFoundBody')}
			>
				{#snippet action()}
					<a
						href={resolve('/(app)/workspace')}
						class="inline-flex min-h-11 items-center rounded-control border border-line px-4 text-support font-medium text-fg hover:bg-surface"
					>
						{$t('workspace.home.backToList')}
					</a>
					<Button variant="secondary" onclick={() => void load()}>{$t('common.retry')}</Button>
				{/snippet}
			</EmptyState>
		</div>
	{:else if view === 'failed'}
		<div
			class="flex flex-col gap-3 rounded-card border bg-danger-soft p-6 text-danger"
			role="alert"
		>
			<p>{$t('workspace.home.loadFailed')}</p>
			<Button variant="secondary" onclick={() => void load()}>{$t('common.retry')}</Button>
		</div>
	{:else if overview}
		{@const ws = overview.workspace}
		{@const kpi = overview.kpi}

		<!-- Unified Workspace Header -->
		<header
			class="flex flex-col gap-4 border-b border-line pb-5 lg:flex-row lg:items-center lg:justify-between"
		>
			<div class="flex min-w-0 items-center gap-3.5">
				<div
					class="flex h-12 w-12 shrink-0 items-center justify-center rounded-card bg-avatar text-title font-semibold text-on-avatar"
				>
					{ws.name.charAt(0).toUpperCase()}
				</div>
				<div class="min-w-0">
					<div class="flex flex-wrap items-center gap-2.5">
						<h1 class="truncate text-page font-semibold text-fg" data-testid="workspace-home-name">
							{ws.name}
						</h1>
						<span
							class="rounded-full border border-line bg-surface px-2.5 py-0.5 text-caption font-medium text-fg-muted"
							data-testid="workspace-home-role"
						>
							{$t(`roles.${overview.role}`)}
						</span>
					</div>
					<p class="mt-0.5 text-support text-fg-muted">
						{$t('overview.workspaceWorkbenchSubtitle')}
					</p>
				</div>
			</div>

			<div class="flex flex-wrap items-center gap-2">
				{#if overview.flow_enabled}
					<a
						href={resolve('/(app)/workspace/[workspaceId]/flow', { workspaceId })}
						class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
					>
						<Workflow class="h-4 w-4 text-fg-muted" aria-hidden={true} />
						{$t('overview.openFlow')}
					</a>
				{:else if isAdmin}
					<a
						href={resolve('/(app)/workspace/[workspaceId]/settings/flow', { workspaceId })}
						class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg-muted motion-safe:transition-colors hover:border-line-strong hover:text-fg"
					>
						<Workflow class="h-4 w-4" aria-hidden={true} />
						{$t('workspace.home.flowEnable')}
					</a>
				{/if}

				<a
					href={resolve('/(app)/workspace/[workspaceId]/spaces', { workspaceId })}
					class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
					data-testid="workspace-home-spaces-link"
				>
					<Layers class="h-4 w-4 text-fg-muted" aria-hidden={true} />
					{$t('spaces.quickEntry')}
				</a>

				<button
					type="button"
					onclick={() => (showPresetModal = true)}
					class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
					data-testid="workspace-home-preset-btn"
				>
					<Sparkles class="h-4 w-4 text-fg-muted" aria-hidden={true} />
					{$t('spaces.presetQuickAction')}
				</button>

				<a
					href={resolve('/(app)/workspace/[workspaceId]/milestones', { workspaceId })}
					class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
				>
					<Flag class="h-4 w-4 text-fg-muted" aria-hidden={true} />
					{$t('overview.openMilestones')}
				</a>

				<a
					href={resolve('/(app)/workspace/[workspaceId]/market', { workspaceId })}
					class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
				>
					<Puzzle class="h-4 w-4 text-fg-muted" aria-hidden={true} />
					{$t('overview.openMarket')}
				</a>

				{#if isAdmin}
					<a
						href={resolve('/(app)/workspace/[workspaceId]/settings', { workspaceId })}
						class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-3 py-2 text-meta font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
					>
						<Settings class="h-4 w-4 text-fg-muted" aria-hidden={true} />
						{$t('overview.openSettings')}
					</a>
				{/if}

				<Button variant="primary" onclick={openCreateModal}>
					<Plus class="mr-1 inline h-4 w-4" aria-hidden={true} />
					{$t('project.create')}
				</Button>
			</div>
		</header>

		<!-- 6-Dimension Workspace Health KPI Strip -->
		<section
			class="grid grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-6"
			aria-label={$t('overview.workspaceKpiLabel')}
		>
			<KpiCard
				label={$t('overview.kpiProjects')}
				value={kpi.project_total}
				sub={$t('overview.kpiProjectsSub', {
					values: { code: kpi.code_projects, form: kpi.form_projects }
				})}
				icon={FolderKanban}
			/>
			<KpiCard
				label={$t('overview.kpiIssuesOpen')}
				value={kpi.open_issues}
				sub={$t('overview.kpiCompletion', { values: { rate: completionRate } })}
				tone={kpi.overdue > 0 ? 'warning' : 'neutral'}
				icon={CheckCircle2}
			/>
			<KpiCard
				label={$t('overview.kpiActiveSprints')}
				value={kpi.active_sprints + kpi.active_milestones}
				sub={$t('overview.kpiActiveSprintsSub', {
					values: { sprints: kpi.active_sprints, milestones: kpi.active_milestones }
				})}
				icon={Repeat}
				href={resolve('/(app)/workspace/[workspaceId]/milestones', { workspaceId })}
			/>
			<KpiCard
				label={$t('overview.kpiFormsRecords')}
				value={kpi.records_total}
				sub={$t('uxP4.overview.kpiFormsRecordsSub', {
					values: { forms: kpi.forms_total, recent: kpi.records_last_7d }
				})}
				icon={TableProperties}
			/>
			<KpiCard
				label={$t('overview.kpiTeamBots')}
				value={kpi.human_members + kpi.bot_members}
				sub={kpi.running_ai_tasks > 0
					? $t('overview.kpiRunningTasks', { values: { count: kpi.running_ai_tasks } })
					: $t('uxP4.overview.kpiTeamBotsSub', {
							values: { humans: kpi.human_members, bots: kpi.bot_members }
						})}
				icon={Users}
				href={isAdmin
					? resolve('/(app)/workspace/[workspaceId]/members', { workspaceId })
					: undefined}
			/>
			<KpiCard
				label={$t('overview.kpiApprovalsAlerts')}
				value={kpi.pending_drafts + kpi.open_alerts}
				sub={kpi.pending_drafts + kpi.open_alerts === 0
					? $t('overview.kpiAllClear')
					: $t('overview.kpiApprovalsAlertsSub', {
							values: { drafts: kpi.pending_drafts, alerts: kpi.open_alerts }
						})}
				tone={kpi.open_alerts > 0 ? 'danger' : kpi.pending_drafts > 0 ? 'warning' : 'neutral'}
				icon={ShieldAlert}
				href={isAdmin
					? resolve('/(app)/workspace/[workspaceId]/settings/drafts', { workspaceId })
					: undefined}
			/>
		</section>

		<!-- Unified Project Matrix -->
		<section class="space-y-4" data-testid="workspace-home-projects">
			<div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
				<div class="flex flex-wrap items-center gap-2">
					<h2 class="text-subhead font-semibold text-fg">
						{$t('project.title')}
						<span class="ml-1 text-support font-normal text-fg-muted">
							({filteredProjects.length})
						</span>
					</h2>
					<div class="ml-1 flex items-center gap-1 rounded-control bg-surface p-0.5">
						{#each [{ id: 'all', label: $t('overview.filterAllProjects') }, { id: 'code', label: $t('overview.filterCodeProjects') }, { id: 'form', label: $t('overview.filterFormProjects') }] as tab (tab.id)}
							<button
								type="button"
								onclick={() => (typeFilter = tab.id as 'all' | 'code' | 'form')}
								class="rounded-control px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {typeFilter ===
								tab.id
									? 'bg-raised text-fg shadow-xs'
									: 'text-fg-muted hover:text-fg'}"
							>
								{tab.label}
							</button>
						{/each}
					</div>
				</div>

				<div class="flex flex-wrap items-center gap-2">
					<div class="relative flex-1 sm:w-64 sm:flex-none">
						<Search
							class="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-muted"
							aria-hidden={true}
						/>
						<input
							type="search"
							placeholder={$t('project.searchPlaceholder')}
							bind:value={searchQuery}
							class="w-full rounded-control border border-input bg-field py-1.5 pl-8 pr-3 text-meta text-fg placeholder:text-fg-muted"
						/>
					</div>
					<select
						aria-label={$t('overview.sortRecent')}
						bind:value={sortBy}
						class="rounded-control border border-input bg-field py-1.5 pl-2.5 pr-7 text-meta text-fg"
					>
						<option value="recent">{$t('overview.sortRecent')}</option>
						<option value="name">{$t('overview.sortName')}</option>
						<option value="open">{$t('overview.sortProgress')}</option>
					</select>
				</div>
			</div>

			{#if overview.projects.length === 0}
				<div data-testid="workspace-home-empty">
					<EmptyState icon="box" title={$t('project.none')} description={$t('project.noneDesc')}>
						{#snippet action()}
							<Button variant="primary" onclick={openCreateModal}>{$t('project.create')}</Button>
						{/snippet}
					</EmptyState>
				</div>
			{:else if filteredProjects.length === 0}
				<EmptyState
					icon="search"
					title={$t('project.notFound')}
					description={$t('project.notFoundDesc')}
				/>
			{:else}
				<div class="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
					{#each filteredProjects as project (project.id)}
						{@const isForm = project.type_key === 'custom_form'}
						{@const backlog = stateCount(project, 'backlog')}
						{@const todo = stateCount(project, 'todo')}
						{@const inProgress = stateCount(project, 'in_progress')}
						{@const done = stateCount(project, 'done')}
						{@const total = project.issue_counts.total}
						{@const pct = total > 0 ? Math.round((done / total) * 100) : 0}
						{@const sprintDays = project.active_sprint
							? sprintDaysText(project.active_sprint.end_date)
							: null}
						<!-- svelte-ignore a11y_no_noninteractive_element_to_interactive_role -->
						<article
							role="button"
							tabindex="0"
							onclick={() => openProject(project)}
							onkeydown={(e) => {
								if (e.key === 'Enter' || e.key === ' ') {
									e.preventDefault();
									openProject(project);
								}
							}}
							class="group relative flex cursor-pointer flex-col justify-between gap-4 rounded-card border border-line bg-raised p-5 text-left motion-safe:transition-all hover:-translate-y-0.5 hover:border-line-strong hover:bg-surface/35"
						>
							<div class="space-y-3">
								<div class="flex items-start justify-between gap-2">
									<div class="min-w-0">
										<div class="flex items-center gap-2">
											<span
												class="shrink-0 rounded bg-surface px-1.5 py-0.5 font-mono text-caption font-semibold text-fg-muted"
											>
												{project.key}
											</span>
											<h3 class="truncate text-subhead font-semibold text-fg">
												{project.name}
											</h3>
										</div>
										<p class="mt-1.5 line-clamp-2 min-h-9 text-meta text-fg-muted">
											{project.description || $t('project.noDescription')}
										</p>
									</div>

									{#if isAdmin}
										<div class="relative shrink-0">
											<button
												type="button"
												class="rounded-control p-1.5 text-fg-muted motion-safe:transition-colors hover:bg-surface hover:text-fg"
												aria-label={$t('overview.moreActions')}
												onclick={(e) => {
													e.stopPropagation();
													openMenuProjectId = openMenuProjectId === project.id ? null : project.id;
												}}
											>
												<Ellipsis class="h-4 w-4" aria-hidden={true} />
											</button>
											{#if openMenuProjectId === project.id}
												<div
													class="absolute right-0 top-full z-20 mt-1 w-36 rounded-card border border-line bg-raised py-1 shadow-md"
													role="menu"
												>
													<button
														type="button"
														role="menuitem"
														class="block w-full px-3 py-1.5 text-left text-meta text-fg hover:bg-surface"
														onclick={(e) => openEditModal(project, e)}
													>
														{$t('common.edit')}
													</button>
													<button
														type="button"
														role="menuitem"
														class="block w-full px-3 py-1.5 text-left text-meta text-fg hover:bg-surface"
														onclick={(e) => {
															e.stopPropagation();
															openMenuProjectId = null;
															void goto(
																resolve(
																	'/(app)/workspace/[workspaceId]/projects/[projectId]/settings',
																	{ workspaceId, projectId: project.id }
																)
															);
														}}
													>
														{$t('shell.projectNav.settings')}
													</button>
													<button
														type="button"
														role="menuitem"
														class="block w-full px-3 py-1.5 text-left text-meta text-danger hover:bg-danger-soft"
														onclick={(e) => openDeleteModal(project, e)}
													>
														{$t('common.delete')}
													</button>
												</div>
											{/if}
										</div>
									{/if}
								</div>

								{#if isForm}
									<div class="grid grid-cols-2 gap-2">
										<div class="rounded-control bg-surface px-3 py-2">
											<div class="text-body font-semibold text-fg">{project.form_count}</div>
											<div class="text-caption text-fg-muted">{$t('shell.projectNav.forms')}</div>
										</div>
										<div class="rounded-control bg-surface px-3 py-2">
											<div class="flex items-baseline gap-1.5">
												<span class="text-body font-semibold text-fg">{project.record_count}</span>
												{#if project.records_last_7d > 0}
													<span class="text-caption text-success">+{project.records_last_7d}</span>
												{/if}
											</div>
											<div class="text-caption text-fg-muted">
												{$t('overview.recordsLabel')}
											</div>
										</div>
									</div>
									<div class="flex flex-wrap items-center gap-2 text-caption text-fg-muted">
										<span class="inline-flex items-center gap-1">
											<Globe class="h-3.5 w-3.5" aria-hidden={true} />
											{project.published_site_count > 0
												? $t('overview.publishedSites', {
														values: { count: project.published_site_count }
													})
												: $t('overview.noPublishedSites')}
										</span>
									</div>
								{:else}
									<!-- 4-state Progress Bar + Counters -->
									<div class="space-y-2">
										<div class="flex items-center justify-between text-caption">
											<span class="text-fg-muted">
												{$t('overview.kpiCompletion', { values: { rate: pct } })}
											</span>
											<span class="font-medium text-fg">{done} / {total}</span>
										</div>
										<ProgressBar
											compact
											segments={[
												{ label: $t('issue.done'), value: done, colorClass: 'bg-success' },
												{
													label: $t('issue.inProgress'),
													value: inProgress,
													colorClass: 'bg-warning'
												},
												{ label: $t('issue.todo'), value: todo, colorClass: 'bg-fg-muted/60' },
												{ label: $t('issue.backlog'), value: backlog, colorClass: 'bg-line-strong' }
											]}
										/>
										<div class="grid grid-cols-4 gap-1.5 text-center">
											<div class="rounded bg-surface py-1">
												<div class="text-meta font-semibold text-fg-muted">{backlog}</div>
												<div class="text-caption text-fg-muted">{$t('workflow.backlog')}</div>
											</div>
											<div class="rounded bg-surface py-1">
												<div class="text-meta font-semibold text-fg">{todo}</div>
												<div class="text-caption text-fg-muted">{$t('workflow.todo')}</div>
											</div>
											<div class="rounded bg-warning-soft/70 py-1">
												<div class="text-meta font-semibold text-warning">{inProgress}</div>
												<div class="text-caption text-warning">{$t('workflow.inProgress')}</div>
											</div>
											<div class="rounded bg-success-soft/70 py-1">
												<div class="text-meta font-semibold text-success">{done}</div>
												<div class="text-caption text-success">{$t('workflow.done')}</div>
											</div>
										</div>
									</div>

									<!-- Active Sprint + Bots + Risk Chips -->
									<div class="flex flex-wrap items-center gap-1.5 text-caption">
										{#if project.active_sprint}
											<span
												class="inline-flex items-center gap-1 rounded-full bg-surface px-2 py-0.5 text-fg-muted"
											>
												<Repeat class="h-3 w-3" aria-hidden={true} />
												{project.active_sprint.name}
												{#if sprintDays}· {sprintDays}{/if}
											</span>
										{/if}
										{#if project.connected_bots > 0}
											<span
												class="inline-flex items-center gap-1 rounded-full bg-surface px-2 py-0.5 text-fg-muted"
											>
												<Bot class="h-3 w-3" aria-hidden={true} />
												{project.connected_bots}
												{#if project.running_ai_tasks > 0}
													<span class="text-warning">({project.running_ai_tasks})</span>
												{/if}
											</span>
										{/if}
										{#if project.urgent_issues > 0}
											<span class="rounded-full bg-danger-soft px-2 py-0.5 font-medium text-danger">
												{$t('overview.workspaceUrgent', {
													values: { count: project.urgent_issues }
												})}
											</span>
										{/if}
										{#if project.pending_drafts > 0}
											<span
												class="rounded-full bg-warning-soft px-2 py-0.5 font-medium text-warning"
											>
												{$t('overview.workspacePendingDrafts', {
													values: { count: project.pending_drafts }
												})}
											</span>
										{/if}
										{#if project.open_alerts > 0}
											<span class="rounded-full bg-danger-soft px-2 py-0.5 font-medium text-danger">
												{$t('overview.workspaceAlerts', { values: { count: project.open_alerts } })}
											</span>
										{/if}
									</div>
								{/if}
							</div>

							<!-- Quick Jump Footer -->
							<div class="flex items-center justify-between gap-2 border-t border-line pt-3">
								<div class="flex flex-wrap items-center gap-1.5">
									{#if isForm}
										<a
											href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
												workspaceId,
												projectId: project.id
											})}
											onclick={(e) => e.stopPropagation()}
											class="inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2 py-0.5 text-caption font-medium text-fg hover:border-line-strong"
										>
											<TableProperties class="h-3 w-3" aria-hidden={true} />
											{$t('overview.quickForms')}
										</a>
										<a
											href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/sites', {
												workspaceId,
												projectId: project.id
											})}
											onclick={(e) => e.stopPropagation()}
											class="inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2 py-0.5 text-caption font-medium text-fg hover:border-line-strong"
										>
											<Globe class="h-3 w-3" aria-hidden={true} />
											{$t('overview.quickSites')}
										</a>
									{:else}
										<a
											href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/board', {
												workspaceId,
												projectId: project.id
											})}
											onclick={(e) => e.stopPropagation()}
											class="inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2 py-0.5 text-caption font-medium text-fg hover:border-line-strong"
										>
											<Kanban class="h-3 w-3" aria-hidden={true} />
											{$t('overview.quickBoard')}
										</a>
										<a
											href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
												workspaceId,
												projectId: project.id
											})}
											onclick={(e) => e.stopPropagation()}
											class="inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2 py-0.5 text-caption font-medium text-fg hover:border-line-strong"
										>
											<ListChecks class="h-3 w-3" aria-hidden={true} />
											{$t('overview.quickIssues')}
										</a>
										{#if project.form_count > 0}
											<a
												href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
													workspaceId,
													projectId: project.id
												})}
												onclick={(e) => e.stopPropagation()}
												class="inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2 py-0.5 text-caption font-medium text-fg hover:border-line-strong"
											>
												<TableProperties class="h-3 w-3" aria-hidden={true} />
												{$t('overview.quickForms')} ({project.form_count})
											</a>
										{/if}
									{/if}
								</div>
								<span class="shrink-0 text-caption text-fg-muted">
									{timeAgo(project.updated_at)}
								</span>
							</div>
						</article>
					{/each}
				</div>
			{/if}
		</section>

		<!-- Bottom Row: Team & Agent Workload + Quick Admin Links -->
		{#if overview.workload.length > 0 || isAdmin}
			<div class="grid grid-cols-1 gap-6 lg:grid-cols-3">
				<section class="rounded-card border border-line bg-raised p-5 lg:col-span-2">
					<h2 class="mb-4 text-subhead font-semibold text-fg">{$t('overview.teamWorkload')}</h2>
					<WorkloadList items={overview.workload} />
				</section>

				{#if isAdmin}
					<section
						class="rounded-card border border-line bg-raised p-5 space-y-3"
						data-testid="workspace-home-admin"
					>
						<h2 class="text-subhead font-semibold text-fg">{$t('workspace.home.adminTitle')}</h2>
						<div class="grid grid-cols-1 gap-2">
							<a
								href={resolve('/(app)/workspace/[workspaceId]/members', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('overview.openMembers')}</span>
								<span class="text-caption text-fg-muted">{kpi.human_members + kpi.bot_members}</span
								>
							</a>
							<a
								href={resolve('/(app)/workspace/[workspaceId]/settings/drafts', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('overview.openDrafts')}</span>
								{#if kpi.pending_drafts > 0}
									<span
										class="rounded-full bg-warning-soft px-2 py-0.5 text-caption font-semibold text-warning"
									>
										{kpi.pending_drafts}
									</span>
								{:else}
									<span class="text-caption text-fg-muted">0</span>
								{/if}
							</a>
							<a
								href={resolve('/(app)/workspace/[workspaceId]/webhooks', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('nav.webhook')}</span>
							</a>
							<a
								href={resolve('/(app)/workspace/[workspaceId]/workflows', { workspaceId })}
								class="flex items-center justify-between rounded-control border border-line px-3 py-2.5 text-meta font-medium text-fg hover:border-line-strong hover:bg-surface"
							>
								<span>{$t('shell.sections.workflows')}</span>
							</a>
						</div>
					</section>
				{/if}
			</div>
		{/if}

		<FlowSharedBlockList {workspaceId} canManageTarget={isAdmin} />
	{/if}
</div>

<!-- Simplified Create Project Modal -->
<Modal bind:open={showCreateModal} title={$t('project.create')} maxWidthClass="max-w-3xl">
	<form
		novalidate
		onsubmit={(e) => {
			e.preventDefault();
			handleCreate();
		}}
		class="space-y-5"
	>
		<div class="space-y-2">
			<p class="text-support font-medium text-fg">{$t('overview.step1Type')}</p>
			<div class="grid gap-3 md:grid-cols-2">
				{#each selectableProjectTypes as item (item.key)}
					{@const Icon = item.key === 'code_project' ? Code2 : TableProperties}
					<button
						type="button"
						onclick={() => (createForm.type_key = item.key)}
						class="rounded-card border p-4 text-left motion-safe:transition-colors {createForm.type_key ===
						item.key
							? 'border-fg bg-surface'
							: 'border-line bg-raised hover:border-line-strong hover:bg-surface'}"
					>
						<div class="flex items-start justify-between gap-2">
							<div class="min-w-0">
								<div class="flex items-center gap-2">
									<Icon class="h-5 w-5 text-fg-muted" />
									<p class="truncate text-support font-semibold text-fg">
										{projectTypeName(item.key, projectTypes, $t)}
									</p>
								</div>
								<p class="mt-2 line-clamp-2 text-meta text-fg-muted">
									{projectTypeDescription(item, $t)}
								</p>
							</div>
							{#if createForm.type_key === item.key}
								<CheckCircle2 class="h-5 w-5 shrink-0 text-fg" />
							{/if}
						</div>
					</button>
				{/each}
			</div>
		</div>

		<div class="space-y-3">
			<p class="text-support font-medium text-fg">{$t('overview.step2Info')}</p>
			<Input
				label={$t('project.name')}
				placeholder={$t('project.namePlaceholder')}
				value={createForm.name}
				error={createErrors.get('name')}
				oninput={handleProjectNameInput}
				required
				maxlength={100}
			/>
			{#if createForm.key && !keyTouched}
				<p class="text-caption text-fg-muted">
					{$t('overview.autoGeneratedKey', { values: { key: createForm.key } })}
				</p>
			{:else}
				<p class="text-caption text-fg-muted">{$t('overview.createProjectEasyHint')}</p>
			{/if}

			<div class="grid gap-3 sm:grid-cols-2">
				<Input
					label={$t('project.key')}
					placeholder={$t('project.keyPlaceholder')}
					bind:value={createForm.key}
					error={createErrors.get('key')}
					oninput={(e) => {
						keyTouched = true;
						const input = e.currentTarget;
						input.value = input.value.toUpperCase();
						createForm.key = input.value;
						createErrors.clear('key');
					}}
					required
					maxlength={10}
					hint={$t('project.keyHint')}
				/>
				{#if templatePackages.length > 0}
					<div class="space-y-1">
						<label class="block text-support font-medium text-fg" for="ws-create-template">
							{$t('project.template')}
						</label>
						<select
							id="ws-create-template"
							class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
							bind:value={createForm.template_package}
						>
							<option value="">{$t('project.noTemplate')}</option>
							{#each templatePackages as item (item.id)}
								{@const tplLang = $locale ?? 'zh'}
								{@const tplTitle = friendlyPackageTitle(item, tplLang)}
								{@const tplSummary = pickText(item.summary, tplLang).trim()}
								<option value={item.package_key}>
									{tplTitle}{tplSummary && tplSummary !== tplTitle ? ` — ${tplSummary}` : ''}
								</option>
							{/each}
						</select>
					</div>
				{/if}
			</div>

			<div class="space-y-1">
				<label class="block text-support font-medium text-fg" for="ws-create-desc">
					{$t('project.description')}
				</label>
				<textarea
					id="ws-create-desc"
					class="block w-full resize-y rounded-control border border-input bg-field px-3 py-2 text-label text-fg placeholder:text-fg-muted"
					placeholder={$t('project.descriptionPlaceholder')}
					bind:value={createForm.description}
					maxlength={350}
					rows="2"></textarea>
			</div>
		</div>
	</form>

	{#snippet footer()}
		<Button variant="secondary" onclick={() => (showCreateModal = false)}>
			{$t('common.cancel')}
		</Button>
		<Button variant="primary" type="submit" loading={creating} onclick={handleCreate}>
			{$t('common.create')}
		</Button>
	{/snippet}
</Modal>

<!-- Edit Project Modal -->
<Modal bind:open={showEditModal} title={$t('project.editProject')}>
	<form
		novalidate
		onsubmit={(e) => {
			e.preventDefault();
			handleUpdate();
		}}
		class="space-y-4"
	>
		<Input
			label={$t('project.name')}
			placeholder={$t('project.namePlaceholder')}
			bind:value={editForm.name}
			error={editErrors.get('name')}
			oninput={() => editErrors.clear('name')}
			required
			maxlength={100}
		/>
		<div class="space-y-1">
			<label class="block text-support font-medium text-fg" for="ws-edit-desc">
				{$t('project.description')}
			</label>
			<textarea
				id="ws-edit-desc"
				class="block w-full resize-y rounded-control border border-input bg-field px-3 py-2 text-label text-fg placeholder:text-fg-muted"
				placeholder={$t('project.descriptionPlaceholder')}
				bind:value={editForm.description}
				maxlength={350}
				rows="3"></textarea>
		</div>
		{#if availableWorkflows.length > 0}
			<div class="space-y-1">
				<label class="block text-support font-medium text-fg" for="ws-edit-wf">
					{$t('project.workflow')}
				</label>
				<select
					id="ws-edit-wf"
					bind:value={editForm.workflow_id}
					class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					<option value="">{$t('workflow.useWorkspaceDefault')}</option>
					{#each availableWorkflows as wf (wf.id)}
						<option value={wf.id}
							>{wf.name}{wf.is_system_default ? $t('overview.systemDefaultSuffix') : ''}</option
						>
					{/each}
				</select>
			</div>
		{/if}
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

<!-- Delete Project Dialog -->
{#if deletingProject}
	<DestructiveDialog
		open={showDeleteModal}
		title={$t('uxP4.projectSettings.deleteDialogTitle', {
			values: { name: deletingProject.name }
		})}
		confirmLabel={$t('uxP4.projectSettings.deleteAction')}
		busyLabel={$t('uxP4.projectSettings.deleting')}
		busy={deleting}
		confirmDisabled={!deleteNameMatches}
		onconfirm={() => void handleDelete()}
		onclose={() => {
			if (!deleting) {
				showDeleteModal = false;
				deleteConfirmInput = '';
			}
		}}
		testId="workspace-project-delete-dialog"
	>
		<div class="space-y-4">
			<p class="text-support text-fg-muted">
				{$t('uxP4.projectSettings.deleteDialogBody', {
					values: { name: deletingProject.name }
				})}
			</p>
			<Input
				label={$t('uxP4.projectSettings.deleteConfirmLabel')}
				placeholder={deletingProject.name}
				bind:value={deleteConfirmInput}
				autocomplete="off"
			/>
		</div>
	</DestructiveDialog>
{/if}

<PresetPickerModal
	open={showPresetModal}
	{workspaceId}
	onclose={() => (showPresetModal = false)}
	onapplied={async () => {
		void projectOptionsStore.ensureLoaded(true);
		await goto(resolve('/(app)/workspace/[workspaceId]/spaces', { workspaceId }));
	}}
/>
