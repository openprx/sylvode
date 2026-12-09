<svelte:options runes />

<script lang="ts">
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import Tag from '#lib/components/Tag.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { tick, untrack } from 'svelte';
	import { get } from 'svelte/store';
	import { directoryName, someoneText } from '#lib/people/display.js';
	import { t } from 'svelte-i18n';
	import { Plus, X, ArrowRightLeft } from '@lucide/svelte';
	import { workflowStateLabel } from '#lib/utils/workflow-state.js';
	import { page } from '$app/state';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { labelsApi, type Label } from '#lib/api/labels.js';
	import { issuesApi, type Issue, type IssuePriority, type IssueStatus } from '#lib/api/issues.js';
	import { workflowsApi, type WorkflowStateDef } from '#lib/api/workflows.js';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import { toast } from '#lib/stores/toast.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import Button from '#lib/ui/button/Button.svelte';
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import Badge from '#lib/components/Badge.svelte';
	import Avatar from '#lib/components/Avatar.svelte';
	import BotIcon from '#lib/components/BotIcon.svelte';
	import IssueCreateModal from '#lib/components/IssueCreateModal.svelte';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));

	let workflowStates = $state<WorkflowStateDef[]>([]);
	const columns = $derived.by(() => workflowStates.map((state) => state.key as IssueStatus));

	function getColumnName(status: IssueStatus): string {
		const stateDef = workflowStates.find((s) => s.key === status);
		return workflowStateLabel(stateDef ?? { key: status }, get(t));
	}

	const BOARD_LIMIT = 500;
	let issues = $state<Issue[]>([]);
	let totalIssues = $state(0);
	let sprints = $state<Sprint[]>([]);
	let workspaceLabels = $state<Label[]>([]);
	let memberNameMap = $state<Record<string, string>>({});
	let memberEntityTypeMap = $state<Record<string, string>>({});
	let loading = $state(true);
	let updatingIssueId = $state<string | null>(null);
	let boardLoadGen = 0;

	let keywordInput = $state('');
	let keyword = $state('');
	let keywordTimer: ReturnType<typeof setTimeout> | undefined;
	let priorityFilter = $state<'all' | IssuePriority>('all');
	let assigneeFilter = $state('all');
	let sprintFilter = $state('all');
	let labelFilter = $state('all');
	const urlSprintId = $derived(page.url.searchParams.get('sprintId') ?? '');

	$effect(() => {
		const raw = keywordInput;
		clearTimeout(keywordTimer);
		if (raw === '') {
			keyword = '';
			return;
		}
		keywordTimer = setTimeout(() => {
			keyword = raw;
		}, 150);
		return () => clearTimeout(keywordTimer);
	});

	$effect(() => {
		if (urlSprintId) {
			sprintFilter = urlSprintId;
		}
	});

	let showCreateModal = $state(false);
	let activeInlineColumn = $state<IssueStatus | null>(null);
	let inlineTitle = $state('');
	let creatingColumn = $state<IssueStatus | null>(null);
	let inlineInputEl = $state<HTMLInputElement | null>(null);

	let draggingIssueId = $state<string | null>(null);
	let dropTargetStatus = $state<IssueStatus | null>(null);

	$effect(() => {
		const wsId = workspaceId;
		const projId = projectId;
		if (!wsId || !projId) return;
		const gen = ++boardLoadGen;
		untrack(() => {
			issues = [];
			totalIssues = 0;
			sprints = [];
			workspaceLabels = [];
			workflowStates = [];
			clearTimeout(keywordTimer);
			keywordInput = '';
			keyword = '';
			priorityFilter = 'all';
			assigneeFilter = 'all';
			sprintFilter = urlSprintId || 'all';
			labelFilter = 'all';
			activeInlineColumn = null;
			inlineTitle = '';
			loading = true;
			void Promise.all([
				loadWorkflow(projId, gen),
				loadIssues(projId, gen),
				loadMembers(wsId, gen),
				loadSprints(projId, gen),
				loadLabels(wsId, gen)
			]);
		});
	});

	async function loadWorkflow(projId: string, gen: number) {
		const response = await workflowsApi.getEffectiveByProject(projId);
		if (gen !== boardLoadGen) return;
		if (response.code === 0 && response.data?.states?.length) {
			workflowStates = response.data.states;
		} else {
			workflowStates = [
				{
					key: 'backlog',
					display_name: get(t)('issue.backlog'),
					category: 'active',
					position: 1,
					is_initial: true,
					is_terminal: false
				},
				{
					key: 'todo',
					display_name: get(t)('issue.todo'),
					category: 'active',
					position: 2,
					is_initial: false,
					is_terminal: false
				},
				{
					key: 'in_progress',
					display_name: get(t)('issue.inProgress'),
					category: 'active',
					position: 3,
					is_initial: false,
					is_terminal: false
				},
				{
					key: 'done',
					display_name: get(t)('issue.done'),
					category: 'done',
					position: 4,
					is_initial: false,
					is_terminal: true
				}
			];
		}
	}

	async function loadIssues(projId: string, gen: number) {
		loading = true;
		const response = await issuesApi.list(projId, { page: 1, per_page: BOARD_LIMIT });
		if (gen !== boardLoadGen) return;

		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else if (response.data) {
			issues = response.data.items ?? [];
			totalIssues = response.data.total ?? issues.length;
		}

		loading = false;
	}

	async function loadMembers(wsId: string, gen: number) {
		try {
			const res = await membersApi.list(wsId);
			if (gen !== boardLoadGen) return;
			if (res.code === 0 && res.data) {
				const nameMap: Record<string, string> = {};
				const entityMap: Record<string, string> = {};
				for (const m of (res.data.items ?? []) as Array<WorkspaceMember & { id: string }>) {
					const memberId = m.user_id || m.id;
					nameMap[memberId] = directoryName(m, get(t));
					entityMap[memberId] = m.entity_type || 'human';
				}
				memberNameMap = nameMap;
				memberEntityTypeMap = entityMap;
			}
		} catch {
			// Member names are non-blocking enrichment; cards still render cleanly without them.
		}
	}

	async function loadSprints(projId: string, gen: number) {
		const response = await sprintsApi.list(projId);
		if (gen !== boardLoadGen) return;
		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}
		if (response.data) {
			sprints = response.data.items ?? [];
		}
	}

	async function loadLabels(wsId: string, gen: number) {
		const response = await labelsApi.list(wsId);
		if (gen !== boardLoadGen) return;
		if (response.code === 0 && response.data) {
			workspaceLabels = response.data.items ?? [];
		}
	}

	const assigneeOptions = $derived.by(() => {
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection
		const ids = new Set<string>(Object.keys(memberNameMap));
		for (const issue of issues) {
			if (issue.assignee_id) ids.add(issue.assignee_id);
		}
		return [...ids].sort((a, b) => getAssigneeLabel(a).localeCompare(getAssigneeLabel(b)));
	});

	const labelOptions = $derived.by(() => {
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection
		const map = new Map<string, { id: string; name: string }>();
		for (const label of workspaceLabels) {
			map.set(label.id, { id: label.id, name: label.name });
		}
		for (const issue of issues) {
			for (const label of issue.labels ?? []) {
				if (!map.has(label.id)) map.set(label.id, { id: label.id, name: label.name });
			}
		}
		return [...map.values()].sort((a, b) => a.name.localeCompare(b.name));
	});

	const hasActiveFilters = $derived(
		keywordInput.trim().length > 0 ||
			priorityFilter !== 'all' ||
			assigneeFilter !== 'all' ||
			sprintFilter !== 'all' ||
			labelFilter !== 'all'
	);

	function clearFilters() {
		clearTimeout(keywordTimer);
		keywordInput = '';
		keyword = '';
		priorityFilter = 'all';
		assigneeFilter = 'all';
		sprintFilter = 'all';
		labelFilter = 'all';
	}

	const filteredIssues = $derived.by(() => {
		const query = keyword.trim().toLowerCase();
		return issues.filter((issue) => {
			const keywordMatched =
				query.length === 0 ||
				issue.title.toLowerCase().includes(query) ||
				issue.description?.toLowerCase().includes(query) ||
				issue.id.toLowerCase().includes(query) ||
				issue.identifier.toLowerCase().includes(query);

			const priorityMatched = priorityFilter === 'all' || issue.priority === priorityFilter;
			const assigneeMatched =
				assigneeFilter === 'all' ||
				(assigneeFilter === 'unassigned'
					? !issue.assignee_id
					: issue.assignee_id === assigneeFilter);
			const sprintMatched =
				sprintFilter === 'all' ||
				(sprintFilter === 'none' ? !issue.sprint_id : issue.sprint_id === sprintFilter);
			const labelMatched =
				labelFilter === 'all' || Boolean(issue.labels?.some((l) => l.id === labelFilter));

			return keywordMatched && priorityMatched && assigneeMatched && sprintMatched && labelMatched;
		});
	});

	const sprintNameMap = $derived.by(() => {
		const map: Record<string, string> = {};
		for (const sprint of sprints) {
			map[sprint.id] = sprint.name;
		}
		return map;
	});

	const issuesByStatus = $derived.by(() => {
		const grouped: Record<string, Issue[]> = {};
		for (const issue of filteredIssues) {
			(grouped[issue.status] ??= []).push(issue);
		}
		return grouped;
	});

	function getIssuesByStatus(status: IssueStatus): Issue[] {
		return issuesByStatus[status] ?? [];
	}

	function getIssueCode(issue: Issue): string {
		return issue.identifier;
	}

	function getPriorityBarClass(priority: IssuePriority): string {
		const classes: Record<IssuePriority, string> = {
			low: 'bg-control',
			medium: 'bg-fg-muted',
			high: 'bg-warning',
			urgent: 'bg-danger'
		};
		return classes[priority];
	}

	function isBotAssignee(assigneeId: string): boolean {
		return memberEntityTypeMap[assigneeId] === 'bot';
	}

	function getAssigneeLabel(assigneeId: string): string {
		const name = memberNameMap[assigneeId] || someoneText(get(t));
		return isBotAssignee(assigneeId) ? `${name} (${get(t)('admin.botBadge')})` : name;
	}

	async function openInlineAdd(column: IssueStatus) {
		activeInlineColumn = column;
		inlineTitle = '';
		await tick();
		inlineInputEl?.focus();
	}

	function closeInlineAdd() {
		activeInlineColumn = null;
		inlineTitle = '';
	}

	async function handleInlineCreate(column: IssueStatus) {
		if (creatingColumn) return;
		const title = inlineTitle.trim();
		if (!title) {
			closeInlineAdd();
			return;
		}

		creatingColumn = column;
		const response = await issuesApi.create(projectId, {
			title,
			status: column,
			priority: 'medium',
			sprint_id: sprintFilter !== 'all' && sprintFilter !== 'none' ? sprintFilter : undefined
		});
		creatingColumn = null;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}
		if (response.data) {
			issues = [response.data, ...issues];
			inlineTitle = '';
			toast.success(get(t)('issue.createSuccess'));
			await tick();
			inlineInputEl?.focus();
		}
	}

	function handleDetailedCreated(issue: Issue) {
		issues = [issue, ...issues];
	}

	function handleDragStart(issueId: string) {
		draggingIssueId = issueId;
	}

	function handleDragEnd() {
		draggingIssueId = null;
		dropTargetStatus = null;
	}

	function handleDragOver(event: DragEvent) {
		event.preventDefault();
	}

	function handleDragEnter(status: IssueStatus) {
		if (draggingIssueId) {
			dropTargetStatus = status;
		}
	}

	function handleDragLeave(event: DragEvent, status: IssueStatus) {
		const current = event.currentTarget;
		const related = event.relatedTarget;

		if (current instanceof HTMLElement && related instanceof Node && current.contains(related)) {
			return;
		}

		if (dropTargetStatus === status) {
			dropTargetStatus = null;
		}
	}

	async function moveIssueToStatus(issueId: string, targetStatus: IssueStatus) {
		const currentIssue = issues.find((issue) => issue.id === issueId);
		if (!currentIssue || currentIssue.status === targetStatus) {
			return;
		}

		const previousIssues = issues;
		issues = issues.map((issue) =>
			issue.id === issueId
				? { ...issue, status: targetStatus, updated_at: new Date().toISOString() }
				: issue
		);
		updatingIssueId = issueId;

		const response = await issuesApi.update(issueId, { status: targetStatus });
		updatingIssueId = null;

		if (response.code !== 0) {
			issues = previousIssues;
			toast.error(describeResult(response));
			return;
		}

		if (response.data) {
			const updatedIssue = response.data;
			issues = issues.map((issue) => (issue.id === issueId ? updatedIssue : issue));
		}
	}

	async function handleDrop(event: DragEvent, targetStatus: IssueStatus) {
		event.preventDefault();
		dropTargetStatus = null;

		if (!draggingIssueId) {
			return;
		}

		const issueId = draggingIssueId;
		draggingIssueId = null;
		await moveIssueToStatus(issueId, targetStatus);
	}
</script>

<div class="mx-auto max-w-7xl space-y-5">
	<PageHeader flush title={$t('board.title')}>
		<Button variant="primary" onclick={() => (showCreateModal = true)}>
			<Plus class="h-4 w-4" aria-hidden={true} />
			{$t('issue.create')}
		</Button>
	</PageHeader>

	<div class="rounded-card border border-line bg-raised p-4">
		{#if !loading && (totalIssues > BOARD_LIMIT || issues.length >= BOARD_LIMIT)}
			<div
				role="status"
				data-testid="board-truncated-notice"
				class="mb-3 rounded-control border border-line bg-warning-soft px-3 py-2 text-meta text-fg"
			>
				{$t('board.truncatedNotice', {
					values: {
						shown: String(issues.length),
						total: String(Math.max(totalIssues, issues.length))
					}
				})}
			</div>
		{/if}

		<div class="flex flex-wrap items-center gap-2.5">
			<input
				type="search"
				aria-label={$t('common.search')}
				placeholder={$t('issue.searchPlaceholder')}
				bind:value={keywordInput}
				class="min-w-[13rem] flex-1 rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			/>

			<select
				aria-label={$t('uxWork.board.sprintFilter')}
				bind:value={sprintFilter}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="all">{$t('uxWork.board.allSprints')}</option>
				<option value="none">{$t('uxWork.board.noSprint')}</option>
				{#each sprints as sprint (sprint.id)}
					<option value={sprint.id}>{sprint.name}</option>
				{/each}
			</select>

			<select
				id="priorityFilter"
				aria-label={$t('common.priority')}
				bind:value={priorityFilter}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="all">{$t('uxWork.board.allPriorities')}</option>
				<option value="low">{$t('issue.low')}</option>
				<option value="medium">{$t('issue.medium')}</option>
				<option value="high">{$t('issue.high')}</option>
				<option value="urgent">{$t('issue.urgent')}</option>
			</select>

			<select
				id="assigneeFilter"
				aria-label={$t('common.assignee')}
				bind:value={assigneeFilter}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="all">{$t('uxWork.board.allAssignees')}</option>
				<option value="unassigned">{$t('uxWork.board.unassigned')}</option>
				{#each assigneeOptions as assigneeId (assigneeId)}
					<option value={assigneeId}>{getAssigneeLabel(assigneeId)}</option>
				{/each}
			</select>

			<select
				aria-label={$t('uxWork.board.labelFilter')}
				bind:value={labelFilter}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="all">{$t('uxWork.board.allLabels')}</option>
				{#each labelOptions as label (label.id)}
					<option value={label.id}>{label.name}</option>
				{/each}
			</select>

			{#if hasActiveFilters}
				<button
					type="button"
					class="inline-flex items-center gap-1 rounded-control px-2.5 py-2 text-label text-fg-muted hover:bg-surface hover:text-fg"
					onclick={clearFilters}
				>
					<X class="h-3.5 w-3.5" aria-hidden={true} />
					{$t('uxWork.board.clearFilters')}
				</button>
			{/if}
		</div>
	</div>

	{#if loading}
		<div class="flex items-start gap-4 overflow-x-auto pb-2">
			{#each columns.length ? columns : ['backlog', 'todo', 'in_progress', 'done'] as col (col)}
				<div
					class="min-w-[236px] max-w-[320px] flex-1 shrink-0 rounded-card border border-line bg-surface p-3"
				>
					<div class="mb-3"><Skeleton width="96px" height="20px" /></div>
					<div class="space-y-3">
						{#each Array(2)}
							<Skeleton height="96px" />
						{/each}
					</div>
				</div>
			{/each}
		</div>
	{:else}
		<div class="flex items-start gap-4 overflow-x-auto pb-2">
			{#each columns as column (column)}
				<div
					class={`min-w-[236px] max-w-[320px] flex-1 shrink-0 rounded-card border p-3 transition-colors ${
						dropTargetStatus === column ? 'border-fg bg-surface' : 'border-line bg-surface'
					}`}
					role="region"
					aria-label={getColumnName(column)}
					ondragover={handleDragOver}
					ondragenter={() => handleDragEnter(column)}
					ondragleave={(event) => handleDragLeave(event, column)}
					ondrop={(event) => handleDrop(event, column)}
				>
					<div class="mb-3 flex items-center justify-between">
						<h2 class="text-support font-semibold text-fg">
							{getColumnName(column)}
						</h2>
						<span class="rounded-full bg-raised px-2 py-0.5 text-meta font-medium text-fg-muted">
							{getIssuesByStatus(column).length}
						</span>
					</div>

					<div class="space-y-2.5">
						{#each getIssuesByStatus(column) as issue (issue.id)}
							<div
								draggable="true"
								role="article"
								ondragstart={() => handleDragStart(issue.id)}
								ondragend={handleDragEnd}
								class={`group relative overflow-hidden rounded-control border border-line bg-raised p-3 transition hover:border-line-strong ${draggingIssueId === issue.id ? 'opacity-50' : ''}`}
							>
								<div
									class={`absolute inset-y-0 left-0 w-1 ${getPriorityBarClass(issue.priority)}`}
								></div>
								<div class="ml-2 space-y-2">
									<div class="flex items-start justify-between gap-2">
										<a
											href={resolve(
												'/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]',
												{ workspaceId, projectId, issueId: issue.id }
											)}
											class="line-clamp-2 text-support font-medium text-fg hover:underline"
										>
											{issue.title}
										</a>
										{#if updatingIssueId === issue.id}
											<span class="shrink-0 text-caption text-fg-muted"
												>{$t('common.updating')}</span
											>
										{/if}
									</div>
									{#if issue.labels?.length}
										<div class="flex flex-wrap gap-1">
											{#each issue.labels as label, idx (idx)}
												<Tag label={label.name} color={label.color} />
											{/each}
										</div>
									{/if}
									{#if issue.sprint_id}
										<span
											class="inline-flex w-fit items-center rounded-full border border-line bg-surface px-2 py-0.5 text-meta font-medium text-fg"
										>
											<svg
												class="mr-1 h-3.5 w-3.5"
												fill="none"
												stroke="currentColor"
												viewBox="0 0 24 24"
											>
												<path
													stroke-linecap="round"
													stroke-linejoin="round"
													stroke-width="2"
													d="M5 4v16m0-14h10l-2 4 2 4H5"
												></path>
											</svg>
											{sprintNameMap[issue.sprint_id] ?? $t('issue.sprint')}
										</span>
									{/if}
									<div class="flex items-center justify-between gap-2">
										<div class="flex items-center gap-2">
											<Badge kind="priority" value={issue.priority} />
											<span class="font-mono text-meta text-fg-muted">{getIssueCode(issue)}</span>
										</div>
										<div class="flex items-center gap-1.5">
											{#if columns.length > 1}
												<label
													class="relative inline-flex items-center gap-1 rounded-control border border-line bg-surface px-1.5 py-0.5 text-caption text-fg-muted opacity-0 transition group-focus-within:opacity-100 group-hover:opacity-100 focus-within:border-fg focus-within:opacity-100 pointer-coarse:opacity-100"
												>
													<ArrowRightLeft class="h-3 w-3 shrink-0" aria-hidden={true} />
													<span>{$t('uxWork.board.move')}</span>
													<select
														aria-label={$t('board.moveToColumn', {
															values: { title: issue.title }
														})}
														data-testid="board-card-move"
														value={issue.status}
														disabled={updatingIssueId === issue.id}
														onchange={(event) => {
															const next = event.currentTarget.value as IssueStatus;
															void moveIssueToStatus(issue.id, next);
														}}
														class="absolute inset-0 h-full w-full cursor-pointer opacity-0 disabled:cursor-not-allowed"
													>
														{#each columns as targetCol (targetCol)}
															<option value={targetCol}>{getColumnName(targetCol)}</option>
														{/each}
													</select>
												</label>
											{/if}
											{#if issue.assignee_id}
												<div class="flex items-center gap-1">
													<Avatar name={memberNameMap[issue.assignee_id]} />
													{#if isBotAssignee(issue.assignee_id)}
														<BotIcon
															class="h-3.5 w-3.5 text-fg-muted"
															title={$t('admin.botBadge')}
														/>
													{/if}
												</div>
											{/if}
										</div>
									</div>
								</div>
							</div>
						{/each}

						{#if getIssuesByStatus(column).length === 0}
							<div
								class="rounded-control border border-dashed border-input bg-raised p-4 text-center text-support text-fg-muted"
							>
								{$t('issue.none')}
							</div>
						{/if}

						{#if activeInlineColumn === column}
							<div class="space-y-2 rounded-control border border-input bg-raised p-2">
								<input
									bind:this={inlineInputEl}
									type="text"
									bind:value={inlineTitle}
									disabled={creatingColumn === column}
									placeholder={$t('uxWork.board.addCardPlaceholder')}
									class="w-full bg-transparent text-label text-fg outline-none placeholder:text-fg-muted"
									onkeydown={(event) => {
										if (event.key === 'Enter' && !event.isComposing) {
											event.preventDefault();
											void handleInlineCreate(column);
										} else if (event.key === 'Escape') {
											event.preventDefault();
											closeInlineAdd();
										}
									}}
								/>
								<div class="flex items-center justify-end gap-1.5">
									<Button
										variant="text"
										size="sm"
										disabled={creatingColumn === column}
										onclick={closeInlineAdd}
									>
										{$t('common.cancel')}
									</Button>
									<Button
										variant="primary"
										size="sm"
										loading={creatingColumn === column}
										disabled={!inlineTitle.trim()}
										onclick={() => void handleInlineCreate(column)}
									>
										{$t('common.save')}
									</Button>
								</div>
							</div>
						{:else}
							<button
								type="button"
								class="flex w-full items-center gap-1.5 rounded-control px-2 py-1.5 text-left text-meta font-medium text-fg-muted transition hover:bg-raised hover:text-fg"
								onclick={() => openInlineAdd(column)}
							>
								<Plus class="h-3.5 w-3.5" aria-hidden={true} />
								<span>{$t('uxWork.board.addCard')}</span>
							</button>
						{/if}
					</div>
				</div>
			{/each}
		</div>
	{/if}
</div>

<IssueCreateModal
	bind:open={showCreateModal}
	{workspaceId}
	{projectId}
	initialStatus={(workflowStates.find((s) => s.is_initial)?.key ||
		workflowStates[0]?.key ||
		'backlog') as IssueStatus}
	initialSprintId={sprintFilter !== 'all' && sprintFilter !== 'none' ? sprintFilter : ''}
	{workflowStates}
	onCreated={handleDetailedCreated}
/>
