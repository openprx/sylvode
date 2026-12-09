<svelte:options runes />

<script lang="ts">
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import Tag from '#lib/components/Tag.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { onMount, untrack } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { confirmMoves, selectionLimit } from '#lib/milestones/selection.js';
	import { get } from 'svelte/store';
	import { directoryName, someoneText } from '#lib/people/display.js';
	import { locale, t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { SlidersHorizontal, X, Plus, Search } from '@lucide/svelte';
	import { authStore } from '#lib/stores/auth.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { issuesApi, type Issue, type IssuePriority, type IssueStatus } from '#lib/api/issues.js';
	import { workflowsApi, type WorkflowStateDef } from '#lib/api/workflows.js';
	import { labelsApi, type Label } from '#lib/api/labels.js';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import { milestonesApi, type Milestone } from '#lib/api/milestones.js';
	import { loadAllMilestones, sortMilestones } from '#lib/milestones/rules.js';
	import { toast } from '#lib/stores/toast.js';
	import { workflowStateLabel } from '#lib/utils/workflow-state.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import Badge from '#lib/components/Badge.svelte';
	import Avatar from '#lib/components/Avatar.svelte';
	import BotIcon from '#lib/components/BotIcon.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import IssueCreateModal from '#lib/components/IssueCreateModal.svelte';

	type QuickFilter = 'all' | 'mine' | 'open' | 'high';

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));
	const currentUserId = $derived($authStore.user?.id ?? '');

	let issues = $state<Issue[]>([]);
	let selection = $state<Issue[]>([]);
	let bulkMilestoneTarget = $state('');
	let bulkStatusTarget = $state('');
	let bulkPriorityTarget = $state<'' | IssuePriority>('');
	let saving = $state(false);
	const inlineUpdatingIds = new SvelteSet<string>();
	let listGeneration = 0;

	let sprints = $state<Sprint[]>([]);
	let milestones = $state<Milestone[]>([]);
	let sprintFilter = $state('all');
	// `all`, `none` (items in no milestone) or a milestone id.
	let milestoneFilter = $state('all');
	let loading = $state(true);
	let keyword = $state('');
	let quickFilter = $state<QuickFilter>('all');
	let workflowStates = $state<WorkflowStateDef[]>([]);
	let statusFilter = $state<'all' | IssueStatus>('all');
	let priorityFilter = $state<'all' | IssuePriority>('all');
	let assigneeFilter = $state('all');
	let workspaceLabels = $state<Label[]>([]);
	let selectedLabelIds = $state<string[]>([]);
	let showMoreFilters = $state(false);
	let moreFiltersContainer = $state<HTMLDivElement | null>(null);
	let memberNameMap = $state<Record<string, string>>({});
	let memberEntityTypeMap = $state<Record<string, string>>({});
	let sortBy = $state<'updated_at' | 'created_at' | 'priority' | 'title'>('updated_at');
	let sortOrder = $state<'asc' | 'desc'>('desc');
	let showCreateModal = $state(false);
	let currentPage = $state(1);
	let totalPages = $state(1);
	let total = $state(0);
	const perPage = 15;
	let searchTimer: ReturnType<typeof setTimeout> | null = null;

	const effectiveWorkflowStates = $derived.by<WorkflowStateDef[]>(() => {
		if (workflowStates.length > 0) return workflowStates;
		return [
			{
				key: 'backlog',
				display_name: $t('issue.backlog'),
				category: 'active',
				position: 1,
				is_initial: true,
				is_terminal: false
			},
			{
				key: 'todo',
				display_name: $t('issue.todo'),
				category: 'active',
				position: 2,
				is_initial: false,
				is_terminal: false
			},
			{
				key: 'in_progress',
				display_name: $t('issue.inProgress'),
				category: 'active',
				position: 3,
				is_initial: false,
				is_terminal: false
			},
			{
				key: 'done',
				display_name: $t('issue.done'),
				category: 'done',
				position: 4,
				is_initial: false,
				is_terminal: true
			}
		];
	});

	const terminalStateKeys = $derived.by(() => {
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection, not reactive state
		const keys = new Set<string>();
		for (const state of effectiveWorkflowStates) {
			if (state.is_terminal || state.category === 'done' || state.category === 'completed') {
				keys.add(state.key);
			}
		}
		if (keys.size === 0) keys.add('done');
		return keys;
	});

	const moreFiltersCount = $derived.by(() => {
		let count = 0;
		if (statusFilter !== 'all') count += 1;
		if (priorityFilter !== 'all') count += 1;
		if (assigneeFilter !== 'all') count += 1;
		if (milestoneFilter !== 'all') count += 1;
		if (selectedLabelIds.length > 0) count += 1;
		return count;
	});

	const hasActiveFilters = $derived(
		keyword.trim().length > 0 ||
			quickFilter !== 'all' ||
			sprintFilter !== 'all' ||
			moreFiltersCount > 0
	);

	const allPageSelected = $derived(
		issues.length > 0 && issues.every((issue) => selection.some((item) => item.id === issue.id))
	);
	const somePageSelected = $derived(
		issues.length > 0 &&
			!allPageSelected &&
			issues.some((issue) => selection.some((item) => item.id === issue.id))
	);

	function toggleItem(issue: Issue) {
		if (selection.some((item) => item.id === issue.id))
			selection = selection.filter((item) => item.id !== issue.id);
		else if (selection.length < selectionLimit) selection = [...selection, issue];
	}

	function toggleSelectAllOnPage() {
		if (saving || issues.length === 0) return;
		if (allPageSelected) {
			const pageIds = new Set(issues.map((item) => item.id));
			selection = selection.filter((item) => !pageIds.has(item.id));
			return;
		}
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection, not reactive state
		const existing = new Set(selection.map((item) => item.id));
		const next = [...selection];
		for (const issue of issues) {
			if (next.length >= selectionLimit) break;
			if (!existing.has(issue.id)) {
				next.push(issue);
				existing.add(issue.id);
			}
		}
		selection = next;
	}

	function clearSelection() {
		selection = [];
		bulkMilestoneTarget = '';
		bulkStatusTarget = '';
		bulkPriorityTarget = '';
	}

	async function applyMilestone() {
		if (saving || !selection.length || !bulkMilestoneTarget) return;
		const batch = selection,
			workspace = workspaceId,
			project = projectId;
		const destination =
			bulkMilestoneTarget === 'none'
				? null
				: milestones.find((m) => m.id === bulkMilestoneTarget && m.status === 'open');
		if (destination === undefined) return;
		saving = true;
		try {
			if (destination) {
				const sources = batch.flatMap((item) =>
					item.milestone_id && item.milestone_id !== destination.id
						? [
								milestones.find((m) => m.id === item.milestone_id)?.name ??
									get(t)('milestones.field.label')
							]
						: []
				);
				if (!(await confirmMoves(get(t), destination.name, sources))) return;
			}
			if (project !== projectId || workspace !== workspaceId) return;
			const response = await milestonesApi.setItems(
				workspace,
				destination?.id ?? null,
				batch.map((item) => ({ work_item_id: item.id, from: item.milestone_id ?? null }))
			);
			if (project !== projectId || workspace !== workspaceId) return;
			if (response.code) {
				if (response.error_code !== 'milestone_selection_changed') {
					toast.error(describeResult(response));
					return;
				}
				toast.error(get(t)('milestones.selection.changed'));
			} else toast.success(get(t)('milestones.selection.updated'));
			clearSelection();
			await loadIssues();
		} finally {
			saving = false;
		}
	}

	async function applyBulkStatus() {
		if (saving || !selection.length || !bulkStatusTarget) return;
		const batch = selection;
		const nextStatus = bulkStatusTarget as IssueStatus;
		const ownerProject = projectId;
		saving = true;
		try {
			const results = await Promise.all(
				batch.map((item) => issuesApi.update(item.id, { status: nextStatus }))
			);
			if (ownerProject !== projectId) return;
			const failed = results.filter((res) => res.code !== 0).length;
			if (failed === 0) {
				toast.success(
					get(t)('uxWork.issues.bulkStatusUpdated', { values: { count: batch.length } })
				);
			} else {
				toast.error(
					get(t)('uxWork.issues.bulkPartialFailed', {
						values: { failed, total: batch.length }
					})
				);
			}
			clearSelection();
			await loadIssues();
		} finally {
			saving = false;
		}
	}

	async function applyBulkPriority() {
		if (saving || !selection.length || !bulkPriorityTarget) return;
		const batch = selection;
		const nextPriority = bulkPriorityTarget as IssuePriority;
		const ownerProject = projectId;
		saving = true;
		try {
			const results = await Promise.all(
				batch.map((item) => issuesApi.update(item.id, { priority: nextPriority }))
			);
			if (ownerProject !== projectId) return;
			const failed = results.filter((res) => res.code !== 0).length;
			if (failed === 0) {
				toast.success(
					get(t)('uxWork.issues.bulkPriorityUpdated', { values: { count: batch.length } })
				);
			} else {
				toast.error(
					get(t)('uxWork.issues.bulkPartialFailed', {
						values: { failed, total: batch.length }
					})
				);
			}
			clearSelection();
			await loadIssues();
		} finally {
			saving = false;
		}
	}

	async function updateInlineField(
		issue: Issue,
		patch: { status?: IssueStatus; priority?: IssuePriority }
	) {
		if (inlineUpdatingIds.has(issue.id)) return;
		const previousIssue = issue;
		issues = issues.map((item) =>
			item.id === issue.id
				? {
						...item,
						status: patch.status ?? item.status,
						priority: patch.priority ?? item.priority,
						updated_at: new Date().toISOString()
					}
				: item
		);
		inlineUpdatingIds.add(issue.id);
		try {
			const response = await issuesApi.update(issue.id, patch);
			if (response.code !== 0) {
				issues = issues.map((item) => (item.id === issue.id ? previousIssue : item));
				toast.error(describeResult(response));
				return;
			}
			if (response.data) {
				const updated = response.data;
				issues = issues.map((item) => (item.id === issue.id ? updated : item));
			}
			toast.success(get(t)(patch.status ? 'issue.statusUpdated' : 'issue.priorityUpdated'));
		} finally {
			inlineUpdatingIds.delete(issue.id);
		}
	}

	onMount(() => {
		const handleDocumentClick = (event: MouseEvent) => {
			const node = event.target;
			if (!(node instanceof Node)) return;
			if (moreFiltersContainer?.contains(node)) return;
			showMoreFilters = false;
		};
		const handleDocumentKeydown = (event: KeyboardEvent) => {
			if (event.key === 'Escape' && showMoreFilters) {
				showMoreFilters = false;
			}
		};

		document.addEventListener('click', handleDocumentClick);
		document.addEventListener('keydown', handleDocumentKeydown);

		return () => {
			document.removeEventListener('click', handleDocumentClick);
			document.removeEventListener('keydown', handleDocumentKeydown);
			if (searchTimer) clearTimeout(searchTimer);
		};
	});

	$effect(() => {
		void projectId;
		void workspaceId;
		if (searchTimer) {
			clearTimeout(searchTimer);
			searchTimer = null;
		}
		clearSelection();
		inlineUpdatingIds.clear();
		issues = [];
		sprints = [];
		workflowStates = [];
		milestones = [];
		keyword = '';
		quickFilter = 'all';
		sprintFilter = 'all';
		statusFilter = 'all';
		priorityFilter = 'all';
		assigneeFilter = 'all';
		milestoneFilter = 'all';
		selectedLabelIds = [];
		showMoreFilters = false;
		currentPage = 1;
		loading = true;
		untrack(() => {
			void loadWorkflow();
			void loadSprints();
			void loadMilestones();
			void loadMembers();
			void loadLabels();
			void loadIssues(1);
		});
	});

	function scheduleSearch() {
		if (searchTimer) clearTimeout(searchTimer);
		searchTimer = setTimeout(() => {
			searchTimer = null;
			resetPageAndLoad();
		}, 250);
	}

	function setQuickFilter(next: QuickFilter) {
		if (quickFilter === next) return;
		quickFilter = next;
		if (next === 'all') {
			statusFilter = 'all';
			priorityFilter = 'all';
			assigneeFilter = 'all';
		} else if (next === 'mine') {
			assigneeFilter = 'all';
		} else if (next === 'open') {
			statusFilter = 'all';
		} else if (next === 'high') {
			priorityFilter = 'all';
		}
		resetPageAndLoad();
	}

	function clearAllFilters() {
		if (searchTimer) {
			clearTimeout(searchTimer);
			searchTimer = null;
		}
		keyword = '';
		quickFilter = 'all';
		sprintFilter = 'all';
		statusFilter = 'all';
		priorityFilter = 'all';
		assigneeFilter = 'all';
		milestoneFilter = 'all';
		selectedLabelIds = [];
		showMoreFilters = false;
		resetPageAndLoad();
	}

	async function loadIssues(pageToLoad: number = currentPage) {
		const generation = ++listGeneration;
		const owner = projectId;
		loading = true;

		const effectiveAssignee =
			assigneeFilter !== 'all' && assigneeFilter !== 'unassigned'
				? assigneeFilter
				: quickFilter === 'mine' && currentUserId
					? currentUserId
					: undefined;

		const needsClientFiltering =
			quickFilter === 'open' ||
			quickFilter === 'high' ||
			sprintFilter === 'none' ||
			assigneeFilter === 'unassigned';

		const baseParams = {
			status: statusFilter === 'all' ? undefined : statusFilter,
			priority: priorityFilter === 'all' ? undefined : priorityFilter,
			assignee_id: effectiveAssignee,
			sprint_id: sprintFilter !== 'all' && sprintFilter !== 'none' ? sprintFilter : undefined,
			milestone_id: milestoneFilter === 'all' ? undefined : milestoneFilter,
			label_ids: selectedLabelIds.length ? selectedLabelIds.join(',') : undefined,
			search: keyword.trim() || undefined,
			sort_by: sortBy,
			sort_order: sortOrder
		};

		if (!needsClientFiltering) {
			const response = await issuesApi.list(projectId, {
				...baseParams,
				page: pageToLoad,
				per_page: perPage
			});

			if (generation !== listGeneration || owner !== projectId) return;
			if (response.code !== 0) {
				toast.error(describeResult(response));
				issues = [];
				total = 0;
				totalPages = 1;
			} else if (response.data) {
				issues = response.data.items ?? [];
				total = response.data.total ?? 0;
				const computedTotalPages = response.data.total_pages ?? Math.ceil(total / perPage);
				totalPages = Math.max(1, computedTotalPages);
				currentPage = Math.min(Math.max(1, pageToLoad), totalPages);
			}

			loading = false;
			return;
		}

		// Multi-value quick pills (`open`, `high`) or unassigned/no-sprint filters combine server
		// filtering with client-side predicate filtering over up to 5 pages (500 items).
		const gathered: Issue[] = [];
		let failedMessage: string | null = null;
		for (let batchPage = 1; batchPage <= 5; batchPage += 1) {
			const response = await issuesApi.list(projectId, {
				...baseParams,
				page: batchPage,
				per_page: 100
			});
			if (generation !== listGeneration || owner !== projectId) return;
			if (response.code !== 0) {
				failedMessage = describeResult(response);
				break;
			}
			const items = response.data?.items ?? [];
			gathered.push(...items);
			const serverTotalPages = response.data?.total_pages ?? 1;
			if (batchPage >= serverTotalPages || items.length < 100) break;
		}

		if (generation !== listGeneration || owner !== projectId) return;
		if (failedMessage) {
			toast.error(failedMessage);
			issues = [];
			total = 0;
			totalPages = 1;
			loading = false;
			return;
		}

		const filtered = gathered.filter((item) => {
			if (quickFilter === 'open' && terminalStateKeys.has(item.status)) return false;
			if (quickFilter === 'high' && item.priority !== 'high' && item.priority !== 'urgent')
				return false;
			if (sprintFilter === 'none' && item.sprint_id) return false;
			if (assigneeFilter === 'unassigned' && item.assignee_id) return false;
			return true;
		});

		total = filtered.length;
		totalPages = Math.max(1, Math.ceil(total / perPage));
		currentPage = Math.min(Math.max(1, pageToLoad), totalPages);
		const start = (currentPage - 1) * perPage;
		issues = filtered.slice(start, start + perPage);
		loading = false;
	}

	async function loadMembers() {
		const owner = workspaceId;
		const res = await membersApi.list(workspaceId);
		if (owner !== workspaceId) return;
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
	}

	async function loadSprints() {
		const owner = projectId;
		const response = await sprintsApi.list(projectId);
		if (owner !== projectId) return;
		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}
		if (response.data) {
			sprints = response.data.items ?? [];
		}
	}

	async function loadMilestones() {
		const owner = workspaceId;
		const response = await loadAllMilestones(milestonesApi.list, workspaceId);
		if (owner !== workspaceId) return;
		if (response.code !== 0) {
			toast.error(get(t)('milestones.field.loadFailed'));
			return;
		}
		milestones = response.data ?? [];
	}

	const milestoneFilterOptions = $derived(sortMilestones(milestones, $locale ?? undefined));

	async function loadLabels() {
		const owner = workspaceId;
		const res = await labelsApi.list(workspaceId);
		if (owner !== workspaceId) return;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			workspaceLabels = [];
			return;
		}
		workspaceLabels = res.data?.items ?? [];
	}

	async function loadWorkflow() {
		const owner = projectId;
		const response = await workflowsApi.getEffectiveByProject(projectId);
		if (owner !== projectId) return;
		if (response.code === 0 && response.data?.states?.length) {
			workflowStates = response.data.states;
		}
	}

	const assigneeOptions = $derived.by(() => {
		return Object.keys(memberNameMap);
	});

	const sprintNameMap = $derived.by(() => {
		const map: Record<string, string> = {};
		for (const sprint of sprints) {
			map[sprint.id] = sprint.name;
		}
		return map;
	});

	function issueHref(issueId: string): string {
		return resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
			workspaceId,
			projectId,
			issueId
		});
	}

	function goToIssue(issueId: string, newTab = false) {
		const href = issueHref(issueId);
		if (newTab) {
			window.open(href, '_blank', 'noopener,noreferrer');
			return;
		}
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- issueHref calls resolve(...)
		void goto(href);
	}

	// The title link opens the issue itself (keyboard, middle click); the row click is a pointer
	// convenience and must not fire a second open when the click came from an interactive control.
	function onRowClick(event: MouseEvent, issueId: string) {
		if ((event.target as HTMLElement | null)?.closest('a, button, input, label, select')) return;
		goToIssue(issueId, event.metaKey || event.ctrlKey);
	}

	function formatIssueCode(issue: Issue): string {
		return issue.identifier;
	}

	function formatDate(dateText: string): string {
		return new Date(dateText).toLocaleString(get(locale) === 'en' ? 'en-US' : 'zh-CN', {
			year: 'numeric',
			month: '2-digit',
			day: '2-digit',
			hour: '2-digit',
			minute: '2-digit'
		});
	}

	function isBotAssignee(assigneeId: string): boolean {
		return memberEntityTypeMap[assigneeId] === 'bot';
	}

	function getAssigneeLabel(assigneeId: string): string {
		const name = memberNameMap[assigneeId] || someoneText(get(t));
		return isBotAssignee(assigneeId) ? `${name} (${get(t)('admin.botBadge')})` : name;
	}

	function toggleLabelSelection(labelId: string) {
		if (selectedLabelIds.includes(labelId)) {
			selectedLabelIds = selectedLabelIds.filter((id) => id !== labelId);
		} else {
			selectedLabelIds = [...selectedLabelIds, labelId];
		}
		resetPageAndLoad();
	}

	function handleIssueCreated(issue: Issue) {
		void issue;
		currentPage = 1;
		void loadIssues(1);
	}

	function getPageNumbers(current: number, totalCount: number): Array<number | '...'> {
		if (totalCount <= 7) {
			return Array.from({ length: totalCount }, (_, i) => i + 1);
		}

		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection, not reactive state
		const pages = new Set<number>([1, totalCount, current - 1, current, current + 1]);
		if (current <= 3) {
			pages.add(2);
			pages.add(3);
		}
		if (current >= totalCount - 2) {
			pages.add(totalCount - 1);
			pages.add(totalCount - 2);
		}

		const sorted = [...pages].filter((p) => p >= 1 && p <= totalCount).sort((a, b) => a - b);
		const result: Array<number | '...'> = [];
		for (let i = 0; i < sorted.length; i += 1) {
			const pageNum = sorted[i];
			const prev = sorted[i - 1];
			if (i > 0 && pageNum - prev > 1) {
				result.push('...');
			}
			result.push(pageNum);
		}
		return result;
	}

	function goToPage(pageNum: number) {
		if (pageNum < 1 || pageNum > totalPages || pageNum === currentPage) return;
		currentPage = pageNum;
		void loadIssues(pageNum);
	}

	function resetPageAndLoad() {
		currentPage = 1;
		void loadIssues(1);
	}
</script>

{#snippet checkbox(issue: Issue)}
	{@const checked = selection.some((item) => item.id === issue.id)}
	<input
		type="checkbox"
		aria-label={issue.identifier}
		{checked}
		disabled={saving || (!checked && selection.length >= selectionLimit)}
		onchange={() => toggleItem(issue)}
	/>
{/snippet}

<div class="mx-auto max-w-7xl space-y-5">
	<PageHeader flush title={$t('issue.list')}>
		<Button variant="primary" onclick={() => (showCreateModal = true)}>
			<Plus class="h-4 w-4" aria-hidden={true} />
			{$t('issue.create')}
		</Button>
	</PageHeader>

	<div class="rounded-card border border-line bg-raised p-4 sm:p-5">
		<div class="flex flex-wrap items-center gap-2.5">
			<div class="relative min-w-[14rem] flex-1">
				<Search
					class="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-fg-muted"
					aria-hidden={true}
				/>
				<input
					id="keyword"
					type="search"
					aria-label={$t('common.search')}
					bind:value={keyword}
					oninput={scheduleSearch}
					placeholder={$t('issue.searchPlaceholder')}
					class="w-full rounded-control border border-input bg-field py-2 pr-3 pl-9 text-label text-fg"
				/>
			</div>

			<div
				class="inline-flex flex-wrap items-center gap-1 rounded-control border border-line bg-surface p-1"
				role="group"
				aria-label={$t('uxWork.issues.quickAll')}
			>
				{#each [['all', 'uxWork.issues.quickAll'], ['mine', 'uxWork.issues.quickMine'], ['open', 'uxWork.issues.quickOpen'], ['high', 'uxWork.issues.quickHigh']] as [key, labelKey] (key)}
					<button
						type="button"
						aria-pressed={quickFilter === key}
						class={`rounded-control px-2.5 py-1 text-meta font-medium transition ${
							quickFilter === key ? 'bg-raised text-fg shadow-xs' : 'text-fg-muted hover:text-fg'
						}`}
						onclick={() => setQuickFilter(key as QuickFilter)}
					>
						{$t(labelKey)}
					</button>
				{/each}
			</div>

			<select
				aria-label={$t('uxWork.issues.sprintFilter')}
				bind:value={sprintFilter}
				onchange={resetPageAndLoad}
				class="rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="all">{$t('uxWork.issues.allSprints')}</option>
				<option value="none">{$t('uxWork.issues.noSprint')}</option>
				{#each sprints as sprint (sprint.id)}
					<option value={sprint.id}>{sprint.name}</option>
				{/each}
			</select>

			<div class="relative" bind:this={moreFiltersContainer}>
				<button
					type="button"
					aria-expanded={showMoreFilters}
					aria-haspopup="dialog"
					class={`inline-flex items-center gap-1.5 rounded-control border px-3 py-2 text-label transition ${
						moreFiltersCount > 0
							? 'border-fg bg-selected text-fg'
							: 'border-input bg-field text-fg hover:bg-surface'
					}`}
					onclick={(event) => {
						event.stopPropagation();
						showMoreFilters = !showMoreFilters;
					}}
				>
					<SlidersHorizontal class="h-3.5 w-3.5" aria-hidden={true} />
					<span>{$t('uxWork.issues.moreFilters')}</span>
					{#if moreFiltersCount > 0}
						<span
							class="inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-primary px-1.5 text-caption font-medium text-on-primary"
						>
							{moreFiltersCount}
						</span>
					{/if}
				</button>

				{#if showMoreFilters}
					<div
						class="absolute right-0 z-30 mt-2 w-80 max-w-[calc(100vw-2rem)] space-y-3 rounded-float border border-overlay-line bg-overlay p-4 shadow-overlay"
					>
						<div>
							<label class="mb-1 block text-meta font-medium text-fg-muted" for="statusFilter"
								>{$t('common.status')}</label
							>
							<select
								id="statusFilter"
								bind:value={statusFilter}
								onchange={() => {
									if (quickFilter === 'open') quickFilter = 'all';
									resetPageAndLoad();
								}}
								class="w-full rounded-control border border-input bg-field px-3 py-1.5 text-label text-fg"
							>
								<option value="all">{$t('issue.all')}</option>
								{#each effectiveWorkflowStates as state (state.key)}
									<option value={state.key}>{workflowStateLabel(state, $t)}</option>
								{/each}
							</select>
						</div>

						<div>
							<label class="mb-1 block text-meta font-medium text-fg-muted" for="priorityFilter"
								>{$t('common.priority')}</label
							>
							<select
								id="priorityFilter"
								bind:value={priorityFilter}
								onchange={() => {
									if (quickFilter === 'high') quickFilter = 'all';
									resetPageAndLoad();
								}}
								class="w-full rounded-control border border-input bg-field px-3 py-1.5 text-label text-fg"
							>
								<option value="all">{$t('issue.all')}</option>
								<option value="low">{$t('issue.low')}</option>
								<option value="medium">{$t('issue.medium')}</option>
								<option value="high">{$t('issue.high')}</option>
								<option value="urgent">{$t('issue.urgent')}</option>
							</select>
						</div>

						<div>
							<label class="mb-1 block text-meta font-medium text-fg-muted" for="assigneeFilter"
								>{$t('common.assignee')}</label
							>
							<select
								id="assigneeFilter"
								bind:value={assigneeFilter}
								onchange={() => {
									if (quickFilter === 'mine') quickFilter = 'all';
									resetPageAndLoad();
								}}
								class="w-full rounded-control border border-input bg-field px-3 py-1.5 text-label text-fg"
							>
								<option value="all">{$t('issue.all')}</option>
								<option value="unassigned">{$t('uxWork.issues.unassigned')}</option>
								{#each assigneeOptions as assigneeId (assigneeId)}
									<option value={assigneeId}>{getAssigneeLabel(assigneeId)}</option>
								{/each}
							</select>
						</div>

						<div>
							<label class="mb-1 block text-meta font-medium text-fg-muted" for="milestoneFilter"
								>{$t('milestones.filterItems.label')}</label
							>
							<select
								id="milestoneFilter"
								bind:value={milestoneFilter}
								onchange={resetPageAndLoad}
								class="w-full rounded-control border border-input bg-field px-3 py-1.5 text-label text-fg"
							>
								<option value="all">{$t('milestones.filterItems.all')}</option>
								<option value="none">{$t('milestones.filterItems.none')}</option>
								{#each milestoneFilterOptions as milestone (milestone.id)}
									<option value={milestone.id}
										>{milestone.status === 'closed'
											? `${milestone.name} (${$t('milestones.field.closed')})`
											: milestone.name}</option
									>
								{/each}
							</select>
						</div>

						<div>
							<p class="mb-1 text-meta font-medium text-fg-muted">{$t('common.label')}</p>
							{#if workspaceLabels.length === 0}
								<p class="text-meta text-fg-muted">{$t('issue.noWorkspaceLabels')}</p>
							{:else}
								<div
									class="max-h-40 space-y-1 overflow-y-auto rounded-control border border-line p-1.5"
								>
									{#each workspaceLabels as label (label.id)}
										<label
											class="flex w-full cursor-pointer items-center gap-2 rounded px-2 py-1 text-left text-label hover:bg-surface"
										>
											<input
												type="checkbox"
												class="h-4 w-4 rounded border-input accent-primary"
												checked={selectedLabelIds.includes(label.id)}
												onchange={() => toggleLabelSelection(label.id)}
											/>
											<Tag label={label.name} color={label.color} />
										</label>
									{/each}
								</div>
							{/if}
						</div>
					</div>
				{/if}
			</div>

			<div class="inline-flex items-center gap-1">
				<select
					id="sortBy"
					aria-label={$t('issue.sortBy')}
					bind:value={sortBy}
					onchange={resetPageAndLoad}
					class="rounded-control border border-input bg-field px-2.5 py-2 text-label text-fg"
				>
					<option value="updated_at">{$t('common.updatedAt')}</option>
					<option value="created_at">{$t('common.createdAt')}</option>
					<option value="priority">{$t('common.priority')}</option>
					<option value="title">{$t('issue.title')}</option>
				</select>
				<select
					aria-label={$t('common.desc')}
					bind:value={sortOrder}
					onchange={resetPageAndLoad}
					class="rounded-control border border-input bg-field px-2 py-2 text-label text-fg"
				>
					<option value="desc">{$t('common.desc')}</option>
					<option value="asc">{$t('common.asc')}</option>
				</select>
			</div>

			{#if hasActiveFilters}
				<button
					type="button"
					class="inline-flex items-center gap-1 rounded-control px-2.5 py-2 text-label text-fg-muted hover:bg-surface hover:text-fg"
					onclick={clearAllFilters}
				>
					<X class="h-3.5 w-3.5" aria-hidden={true} />
					{$t('uxWork.issues.clearFilters')}
				</button>
			{/if}
		</div>
	</div>

	{#if selection.length}
		<div
			class="flex flex-wrap items-center gap-3 rounded-card border border-line bg-raised p-4"
			data-testid="issues-bulk-bar"
		>
			<span class="text-support font-medium text-fg">
				{$t('milestones.selection.selected', { values: { count: selection.length } })}
			</span>

			<div class="flex items-center gap-1.5">
				<select
					aria-label={$t('uxWork.issues.bulkStatus')}
					class="rounded-control border border-input bg-field px-2.5 py-1.5 text-label text-fg"
					bind:value={bulkStatusTarget}
					disabled={saving}
				>
					<option value="">{$t('uxWork.issues.chooseStatus')}</option>
					{#each effectiveWorkflowStates as state (state.key)}
						<option value={state.key}>{workflowStateLabel(state, $t)}</option>
					{/each}
				</select>
				<button
					type="button"
					class="rounded-control border border-input bg-surface px-3 py-1.5 text-label font-medium text-fg hover:bg-selected disabled:opacity-50"
					disabled={!bulkStatusTarget || saving}
					onclick={applyBulkStatus}
				>
					{$t('uxWork.issues.bulkStatus')}
				</button>
			</div>

			<div class="flex items-center gap-1.5">
				<select
					aria-label={$t('uxWork.issues.bulkPriority')}
					class="rounded-control border border-input bg-field px-2.5 py-1.5 text-label text-fg"
					bind:value={bulkPriorityTarget}
					disabled={saving}
				>
					<option value="">{$t('uxWork.issues.choosePriority')}</option>
					<option value="low">{$t('issue.low')}</option>
					<option value="medium">{$t('issue.medium')}</option>
					<option value="high">{$t('issue.high')}</option>
					<option value="urgent">{$t('issue.urgent')}</option>
				</select>
				<button
					type="button"
					class="rounded-control border border-input bg-surface px-3 py-1.5 text-label font-medium text-fg hover:bg-selected disabled:opacity-50"
					disabled={!bulkPriorityTarget || saving}
					onclick={applyBulkPriority}
				>
					{$t('uxWork.issues.bulkPriority')}
				</button>
			</div>

			<div class="flex items-center gap-1.5">
				<select
					aria-label={$t('milestones.selection.set')}
					class="rounded-control border border-input bg-field px-2.5 py-1.5 text-label text-fg"
					bind:value={bulkMilestoneTarget}
					disabled={saving}
				>
					<option value="">{$t('milestones.selection.choose')}</option>
					<option value="none">{$t('milestones.field.none')}</option>
					{#each milestoneFilterOptions.filter((m) => m.status === 'open') as m (m.id)}
						<option value={m.id}>{m.name}</option>
					{/each}
				</select>
				<button
					type="button"
					class="rounded-control rf-filled bg-primary px-3 py-1.5 text-label text-on-primary disabled:opacity-50"
					disabled={!bulkMilestoneTarget || saving}
					onclick={applyMilestone}
				>
					{$t('milestones.selection.apply')}
				</button>
			</div>

			<button
				type="button"
				class="ml-auto rounded-control px-3 py-1.5 text-label text-fg-muted hover:bg-surface hover:text-fg"
				disabled={saving}
				onclick={clearSelection}
			>
				{$t('common.cancel')}
			</button>
		</div>
	{/if}

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-4">
			<div class="space-y-3">
				{#each Array(5)}
					<Skeleton height="48px" />
				{/each}
			</div>
		</div>
	{:else if issues.length === 0}
		<div class="rounded-card border border-line bg-raised p-12 text-center">
			<p class="text-subhead font-semibold text-fg">
				{hasActiveFilters
					? $t('uxWork.issues.emptyFilteredTitle')
					: $t('uxWork.issues.emptyProjectTitle')}
			</p>
			<p class="mx-auto mt-1.5 max-w-md text-support text-fg-muted">
				{hasActiveFilters
					? $t('uxWork.issues.emptyFilteredHint')
					: $t('uxWork.issues.emptyProjectHint')}
			</p>
			<div class="mt-5 flex flex-wrap items-center justify-center gap-3">
				{#if hasActiveFilters}
					<button
						type="button"
						class="rounded-control border border-input bg-field px-4 py-2 text-label font-medium text-fg hover:bg-surface"
						onclick={clearAllFilters}
					>
						{$t('uxWork.issues.clearFilters')}
					</button>
				{/if}
				<button
					type="button"
					class="inline-flex items-center gap-1.5 rounded-control rf-filled bg-primary px-4 py-2 text-label font-medium text-on-primary"
					onclick={() => (showCreateModal = true)}
				>
					<Plus class="h-4 w-4" aria-hidden={true} />
					{$t('issue.create')}
				</button>
			</div>
		</div>
	{:else}
		<div class="overflow-hidden rounded-card border border-line bg-raised">
			<div class="hidden overflow-x-auto md:block">
				<table class="min-w-full divide-y divide-line">
					<thead class="bg-nav">
						<tr>
							<th class="w-10 py-3 pl-4 text-left">
								<input
									type="checkbox"
									aria-label={$t('uxWork.issues.selectAllPage')}
									checked={allPageSelected}
									indeterminate={somePageSelected}
									disabled={saving || issues.length === 0}
									onchange={toggleSelectAllOnPage}
								/>
							</th>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('issue.title')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.status')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.priority')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.assignee')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.updatedAt')}</th
							>
						</tr>
					</thead>
					<tbody class="divide-y divide-line bg-raised">
						{#each issues as issue (issue.id)}
							<tr
								class="cursor-pointer hover:bg-surface"
								onclick={(event) => onRowClick(event, issue.id)}
							>
								<td class="w-10 pl-4">{@render checkbox(issue)}</td>
								<td class="px-4 py-3">
									<div class="space-y-1">
										<p class="text-support font-medium text-fg">
											<a
												href={resolve(
													'/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]',
													{
														workspaceId,
														projectId,
														issueId: issue.id
													}
												)}
												class="rounded-control hover:underline"
											>
												{issue.title}
											</a>
										</p>
										<p class="font-mono text-meta text-fg-muted">
											{formatIssueCode(issue)}
										</p>
										{#if issue.labels?.length}
											<div class="mt-1 flex flex-wrap gap-1">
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
									</div>
								</td>
								<td class="px-4 py-3">
									<select
										aria-label={$t('uxWork.issues.quickStatusAria', {
											values: { title: issue.title }
										})}
										value={issue.status}
										disabled={inlineUpdatingIds.has(issue.id)}
										onclick={(event) => event.stopPropagation()}
										onchange={(event) => {
											const next = event.currentTarget.value as IssueStatus;
											void updateInlineField(issue, { status: next });
										}}
										class="rounded-control border border-transparent bg-surface px-2 py-1 text-meta font-medium text-fg hover:border-input focus:border-input focus:bg-field disabled:opacity-60"
									>
										{#if !effectiveWorkflowStates.some((s) => s.key === issue.status)}
											<option value={issue.status}
												>{workflowStateLabel({ key: issue.status }, $t)}</option
											>
										{/if}
										{#each effectiveWorkflowStates as state (state.key)}
											<option value={state.key}>{workflowStateLabel(state, $t)}</option>
										{/each}
									</select>
								</td>
								<td class="px-4 py-3">
									<select
										aria-label={$t('uxWork.issues.quickPriorityAria', {
											values: { title: issue.title }
										})}
										value={issue.priority}
										disabled={inlineUpdatingIds.has(issue.id)}
										onclick={(event) => event.stopPropagation()}
										onchange={(event) => {
											const next = event.currentTarget.value as IssuePriority;
											void updateInlineField(issue, { priority: next });
										}}
										class="rounded-control border border-transparent bg-surface px-2 py-1 text-meta font-medium text-fg hover:border-input focus:border-input focus:bg-field disabled:opacity-60"
									>
										<option value="low">{$t('issue.low')}</option>
										<option value="medium">{$t('issue.medium')}</option>
										<option value="high">{$t('issue.high')}</option>
										<option value="urgent">{$t('issue.urgent')}</option>
									</select>
								</td>
								<td class="px-4 py-3">
									{#if issue.assignee_id}
										<div class="flex items-center gap-2">
											<Avatar name={memberNameMap[issue.assignee_id]} />
											{#if isBotAssignee(issue.assignee_id)}
												<BotIcon class="h-3.5 w-3.5 text-fg-muted" title={$t('admin.botBadge')} />
											{/if}
											<span class="text-meta text-fg-muted"
												>{memberNameMap[issue.assignee_id] || $t('people.someone')}</span
											>
										</div>
									{:else}
										<span class="text-meta text-fg-muted">{$t('common.unassigned')}</span>
									{/if}
								</td>
								<td class="px-4 py-3 text-support text-fg-muted">{formatDate(issue.updated_at)}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>

			<div class="divide-y divide-line md:hidden">
				{#each issues as issue (issue.id)}
					<div class="flex items-start gap-2 pl-4">
						<div class="pt-4">{@render checkbox(issue)}</div>
						<button
							class="w-full space-y-2 p-4 text-left hover:bg-surface"
							onclick={() => goToIssue(issue.id)}
						>
							<div class="flex items-start justify-between gap-3">
								<div>
									<p class="text-support font-medium text-fg">{issue.title}</p>
									<p class="font-mono text-meta text-fg-muted">
										{formatIssueCode(issue)}
									</p>
									{#if issue.labels?.length}
										<div class="mt-1 flex flex-wrap gap-1">
											{#each issue.labels as label, idx (idx)}
												<Tag label={label.name} color={label.color} />
											{/each}
										</div>
									{/if}
									{#if issue.sprint_id}
										<span
											class="inline-flex w-fit items-center rounded-full border bg-surface px-2 py-0.5 text-meta font-medium text-fg"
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
								</div>
								<Badge kind="priority" value={issue.priority} />
							</div>
							<div class="flex items-center justify-between">
								<Badge value={issue.status} />
								{#if issue.assignee_id}
									<div class="flex items-center gap-2">
										<Avatar name={memberNameMap[issue.assignee_id]} />
										{#if isBotAssignee(issue.assignee_id)}
											<BotIcon class="h-3.5 w-3.5 text-fg-muted" title={$t('admin.botBadge')} />
										{/if}
										<span class="text-meta text-fg-muted"
											>{memberNameMap[issue.assignee_id] || $t('people.someone')}</span
										>
									</div>
								{:else}
									<span class="text-meta text-fg-muted">{$t('common.unassigned')}</span>
								{/if}
							</div>
							<p class="text-meta text-fg-muted">
								{$t('project.updatedAt')}
								{formatDate(issue.updated_at)}
							</p>
						</button>
					</div>
				{/each}
			</div>
		</div>

		{#if totalPages > 1}
			<div class="mt-6 flex items-center justify-between px-2">
				<span class="text-support text-fg-muted"
					>{$t('issue.pagination', {
						values: { total, current: currentPage, pages: totalPages }
					})}</span
				>
				<div class="flex items-center gap-1">
					<button
						class="rounded border border-line px-3 py-1 text-label {currentPage === 1
							? 'cursor-not-allowed bg-surface text-fg-muted'
							: 'hover:bg-surface'}"
						onclick={() => goToPage(currentPage - 1)}
						disabled={currentPage === 1}
					>
						{$t('issue.prevPage')}
					</button>
					{#each getPageNumbers(currentPage, totalPages) as p, idx (idx)}
						{#if p === '...'}
							<span class="px-2 text-fg-muted">...</span>
						{:else}
							<button
								class="rounded px-3 py-1 text-label {p === currentPage
									? 'bg-selected text-fg'
									: 'border border-line hover:bg-surface'}"
								onclick={() => goToPage(p)}
							>
								{p}
							</button>
						{/if}
					{/each}
					<button
						class="rounded border border-line px-3 py-1 text-label {currentPage === totalPages
							? 'cursor-not-allowed bg-surface text-fg-muted'
							: 'hover:bg-surface'}"
						onclick={() => goToPage(currentPage + 1)}
						disabled={currentPage === totalPages}
					>
						{$t('issue.nextPage')}
					</button>
				</div>
			</div>
		{/if}
	{/if}
</div>

<IssueCreateModal
	bind:open={showCreateModal}
	{workspaceId}
	{projectId}
	initialStatus={(workflowStates.find((s) => s.is_initial)?.key ||
		workflowStates[0]?.key ||
		'backlog') as IssueStatus}
	{workflowStates}
	onCreated={handleIssueCreated}
/>
