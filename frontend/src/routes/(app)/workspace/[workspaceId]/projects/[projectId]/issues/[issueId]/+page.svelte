<svelte:options runes />

<script lang="ts">
	import { getRailShortcuts } from '#lib/shell/context.js';
	import { shortcutId } from '#lib/shell/shortcuts.svelte.js';
	import { Pin, PinOff, MessageSquareQuote } from '@lucide/svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { tick, untrack } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import { activityApi, type Activity } from '#lib/api/activity.js';
	import { commentsApi, type Comment } from '#lib/api/comments.js';
	import { issuesApi, type Issue, type IssuePriority, type IssueStatus } from '#lib/api/issues.js';
	import { labelsApi, type Label } from '#lib/api/labels.js';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import { milestonesApi, type Milestone } from '#lib/api/milestones.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { projectsApi } from '#lib/api/projects.js';
	import { workflowsApi, type WorkflowStateDef } from '#lib/api/workflows.js';
	import { authStore } from '#lib/stores/auth.js';
	import { isWorkspaceAdminRole } from '#lib/workspace/home.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { renderMarkdown } from '#lib/utils/markdown.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import {
		appendAttachmentsMarkdown,
		extractMarkdownAttachments,
		ISSUE_ATTACHMENT_ACCEPT,
		ISSUE_ATTACHMENT_MAX_SIZE_BYTES,
		type UploadedAttachment
	} from '#lib/utils/attachments.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import { uploadUrl, isImageUploadMime, isAllowedUploadMime } from '#lib/utils/upload.js';
	import { apiClient } from '#lib/api/client.js';
	import Avatar from '#lib/components/Avatar.svelte';
	import FileUpload from '#lib/components/FileUpload.svelte';
	import Input from '#lib/components/Input.svelte';
	import Select from '#lib/components/Select.svelte';
	import Tag from '#lib/components/Tag.svelte';
	import DatePicker from '#lib/ui/date/DatePicker.svelte';
	import IssueCycles from '#lib/project/issue-detail/IssueCycles.svelte';
	import {
		loadAllMilestones,
		milestoneActivityText,
		milestoneChoices,
		milestoneNameOf
	} from '#lib/milestones/rules.js';
	import { workflowStateLabel } from '#lib/utils/workflow-state.js';
	import { dueDateToTimestamp, timestampToDueDate } from '#lib/utils/due-date.js';
	import Textarea from '#lib/components/Textarea.svelte';
	import BotIcon from '#lib/components/BotIcon.svelte';
	import QuoteCommentPopover, {
		type QuoteCommentTarget
	} from '#lib/components/comments/QuoteCommentPopover.svelte';
	import {
		extractSelectionInElement,
		formatQuotedBlock
	} from '#lib/components/comments/quote-comment.js';
	import AgentTasksPanel from '#lib/project/agent-tasks/AgentTasksPanel.svelte';
	import ActivityPanel from '#lib/project/issue-detail/ActivityPanel.svelte';
	import UniversalLinksPanel from '#lib/spaces/UniversalLinksPanel.svelte';
	import { itemFieldActivityText } from '#lib/project/issue-detail/activity-text.js';
	import {
		ACTIVITY_PAGE_SIZE,
		COMMENTS_PAGE_SIZE,
		appendPage,
		nextPageToLoad,
		refreshNewest,
		remainingCount
	} from '#lib/project/issue-detail/paging.js';
	import AlertPanel from '#lib/project/alert-panel/AlertPanel.svelte';
	import LinkedPages from '#lib/project/page-links/LinkedPages.svelte';
	import { pageActivityText } from '#lib/project/page-links/rules.js';
	import {
		directoryName,
		nameOrSomeone,
		personLabel,
		personLabelById,
		someoneText,
		type Person,
		type Translate
	} from '#lib/people/display.js';
	import { absoluteTime, relativeTime } from '#lib/project/agent-tasks/time.js';
	import { swatchColor } from '#lib/ui/select/listbox.js';
	import '#lib/ui/foundations/visually-hidden.css';
	import {
		highlightMentions,
		insertMentionText,
		mentionTrigger,
		pickedIds,
		withPicked,
		type PickedMention
	} from '#lib/people/mentions.js';

	type SelectOption = {
		label: string;
		value: string;
		disabled?: boolean;
		swatch?: string;
	};

	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));
	const issueId = $derived(requireRouteParam(page.params.issueId, 'issueId'));

	let workflowStates = $state<WorkflowStateDef[]>([]);
	const statusOptions = $derived<SelectOption[]>(
		workflowStates.length > 0
			? workflowStates.map((s) => ({
					label: workflowStateLabel(s, $t),
					value: s.key
				}))
			: [
					{ label: $t('issue.backlog'), value: 'backlog' },
					{ label: $t('issue.todo'), value: 'todo' },
					{ label: $t('issue.inProgress'), value: 'in_progress' },
					{ label: $t('issue.done'), value: 'done' }
				]
	);

	const priorityOptions = $derived<SelectOption[]>([
		{ label: $t('issue.low'), value: 'low' },
		{ label: $t('issue.medium'), value: 'medium' },
		{ label: $t('issue.high'), value: 'high' },
		{ label: $t('issue.urgent'), value: 'urgent' }
	]);

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let projectName = $state('');
	let issue = $state<Issue | null>(null);
	let comments = $state<Comment[]>([]);
	let activities = $state<Activity[]>([]);
	// Both lists are newest first; `*Total` is what the server holds, loaded or not.
	let commentsTotal = $state(0);
	let commentsLoadingMore = $state(false);
	let activitiesTotal = $state(0);
	let activitiesLoadingMore = $state(false);
	// The people the activity entries name, by user id (from the activity answer).
	let activityPeople = $state<Record<string, Person>>({});
	let projectLabels = $state<Label[]>([]);
	let issueLabels = $state<Label[]>([]);
	let sprints = $state<Sprint[]>([]);
	let milestones = $state<Milestone[]>([]);
	let workspaceMembers = $state<WorkspaceMember[]>([]);
	let memberNameMap = $state<Record<string, string>>({});
	let memberEntityTypeMap = $state<Record<string, string>>({});

	let editingIssue = $state(false);
	let descriptionTab = $state<'edit' | 'preview'>('edit');
	let issueForm = $state({
		title: '',
		description: ''
	});
	let savingIssue = $state(false);
	let deletingIssue = $state(false);
	let issueDescriptionAttachments = $state<UploadedAttachment[]>([]);

	let statusValue = $state<IssueStatus>('backlog');
	let priorityValue = $state<IssuePriority>('medium');
	let assigneeValue = $state('');
	let cycleBusy = $state(false);
	let cycleReadError = $state('');
	let milestoneValue = $state('');
	let dueValue = $state<string | null>(null);
	let updatingField = $state<'status' | 'priority' | 'assignee' | 'milestone' | 'due' | null>(null);

	let selectedLabelId = $state('');
	let labelSaving = $state(false);
	const defaultLabelColor = '#2563eb';
	let newLabelName = $state('');
	let newLabelColor = $state(defaultLabelColor);
	let creatingLabel = $state(false);
	const shownLabelColor = $derived(swatchColor(newLabelColor) ?? defaultLabelColor);

	let agentTasksRefresh = $state(0);
	let newComment = $state('');
	let commentSubmitting = $state(false);
	let editingCommentId = $state<string | null>(null);
	let editingCommentContent = $state('');
	let commentBusyId = $state<string | null>(null);
	let showMentionDropdown = $state(false);
	let mentionFilter = $state('');
	let mentionAnchorIndex = $state<number | null>(null);
	let commentTextareaEl = $state<HTMLTextAreaElement | null>(null);
	let showEditMentionDropdown = $state(false);
	let editMentionFilter = $state('');
	let editMentionAnchorIndex = $state<number | null>(null);
	let editTextareaEl = $state<HTMLTextAreaElement | null>(null);
	let commentAttachments = $state<UploadedAttachment[]>([]);
	// People picked from the `@` picker; typed `@Name` needs no pick (the server resolves it).
	let pickedNew = $state<PickedMention[]>([]);
	let pickedEdit = $state<PickedMention[]>([]);
	let quoteTarget = $state<QuoteCommentTarget | null>(null);
	let quoteSubmitting = $state(false);

	let pageLoadGen = 0;

	$effect(() => {
		const wsId = workspaceId;
		const projId = projectId;
		const id = issueId;
		if (!wsId || !projId || !id) return;
		untrack(() => {
			editingIssue = false;
			descriptionTab = 'edit';
			editingCommentId = null;
			editingCommentContent = '';
			newComment = '';
			commentAttachments = [];
			issueDescriptionAttachments = [];
			pickedNew = [];
			pickedEdit = [];
			quoteTarget = null;
			selectedLabelId = '';
			void loadPageData();
		});
	});

	const currentUserId = $derived($authStore.user?.id ?? '');

	const assigneeOptions = $derived.by<SelectOption[]>(() => {
		const opts = Object.entries(memberNameMap)
			.sort(([, a], [, b]) => a.localeCompare(b))
			.map(([id, name]) => ({
				label: memberEntityTypeMap[id] === 'bot' ? `${name} (${get(t)('admin.botBadge')})` : name,
				value: id
			}));
		return [{ label: get(t)('common.unassigned'), value: '' }, ...opts];
	});

	const availableLabelOptions = $derived.by<SelectOption[]>(() => {
		const selected = new Set((issueLabels || []).map((item) => item.id));
		return projectLabels
			.filter((item) => !selected.has(item.id))
			.map((item) => ({ label: item.name, value: item.id, swatch: item.color }));
	});

	// "No milestone" and the open milestones of the workspace; a closed milestone is listed only
	// while the item is still in it, and cannot be chosen.
	const milestoneSelectOptions = $derived.by<SelectOption[]>(() =>
		milestoneChoices(milestones, issue?.milestone_id ?? null, {
			none: get(t)('milestones.field.none'),
			closed: get(t)('milestones.field.closed')
		})
	);

	const mentionCandidates = $derived.by(() =>
		workspaceMembers.filter((member) => member.user_id !== currentUserId)
	);

	const filteredMentionMembers = $derived.by(() => {
		const keyword = mentionFilter.trim().toLowerCase();
		return mentionCandidates
			.filter((member) => {
				if (!keyword) {
					return true;
				}

				return (
					member.name.toLowerCase().includes(keyword) ||
					member.email.toLowerCase().includes(keyword)
				);
			})
			.slice(0, 8);
	});

	const filteredEditMentionMembers = $derived.by(() => {
		const keyword = editMentionFilter.trim().toLowerCase();
		return mentionCandidates
			.filter((member) => {
				if (!keyword) {
					return true;
				}

				return (
					member.name.toLowerCase().includes(keyword) ||
					member.email.toLowerCase().includes(keyword)
				);
			})
			.slice(0, 8);
	});

	const existingIssueAttachments = $derived.by(() =>
		extractMarkdownAttachments(issueForm.description)
	);
	const terminalStateDef = $derived.by(() => workflowStates.find((s) => s.is_terminal));
	const terminalStateKey = $derived.by(() => terminalStateDef?.key || 'done');
	const terminalStateLabel = $derived.by(() =>
		workflowStateLabel(terminalStateDef ?? { key: terminalStateKey }, $t)
	);

	async function loadPageData() {
		const gen = ++pageLoadGen;
		const currentWorkspaceId = workspaceId;
		const currentProjectId = projectId;
		const currentIssueId = issueId;
		loading = true;
		loadError = null;
		cycleReadError = '';

		const [
			issueResponse,
			commentsResponse,
			activityResponse,
			labelsResponse,
			sprintsResponse,
			workflowResponse,
			milestonesResponse,
			projectResponse,
			membersResponse
		] = await Promise.all([
			issuesApi.get(currentIssueId),
			commentsApi.list(currentIssueId, 1, COMMENTS_PAGE_SIZE),
			activityApi.list(currentIssueId, 1, ACTIVITY_PAGE_SIZE),
			labelsApi.list(currentWorkspaceId),
			sprintsApi.list(currentProjectId),
			workflowsApi.getEffectiveByProject(currentProjectId),
			loadAllMilestones(milestonesApi.list, currentWorkspaceId),
			projectsApi.get(currentProjectId),
			membersApi.list(currentWorkspaceId)
		]);

		if (gen !== pageLoadGen) return;

		if (projectResponse.code === 0 && projectResponse.data?.name) {
			projectName = projectResponse.data.name;
		}

		if (membersResponse.code === 0 && membersResponse.data) {
			workspaceMembers = membersResponse.data.items ?? [];
			const map: Record<string, string> = {};
			const entityMap: Record<string, string> = {};
			for (const member of membersResponse.data.items ?? []) {
				map[member.user_id] = directoryName(member, get(t));
				entityMap[member.user_id] = member.entity_type || 'human';
			}
			memberNameMap = map;
			memberEntityTypeMap = entityMap;
		}

		if (issueResponse.code !== 0) {
			issue = null;
			loadError = describeResult(issueResponse);
			loading = false;
			return;
		} else if (issueResponse.data) {
			issue = issueResponse.data;
			issueForm = {
				title: issueResponse.data.title,
				description: issueResponse.data.description ?? ''
			};
			statusValue = issueResponse.data.status;
			priorityValue = issueResponse.data.priority;
			assigneeValue = issueResponse.data.assignee_id ?? '';
			milestoneValue = issueResponse.data.milestone_id ?? '';
			dueValue = timestampToDueDate(issueResponse.data.due_at);
			const ext = issueResponse.data as Issue & { issue_labels?: Label[] };
			if (Array.isArray(ext.labels) || Array.isArray(ext.issue_labels)) {
				issueLabels = extractIssueLabels(issueResponse.data);
			} else {
				issueLabels = [];
				void labelsApi.listForIssue(currentIssueId).then((res) => {
					if (gen === pageLoadGen && res.code === 0 && res.data) {
						issueLabels = res.data.items ?? [];
					}
				});
			}
		}

		const secondaryErrors: string[] = [];

		if (commentsResponse.code !== 0) {
			secondaryErrors.push(describeResult(commentsResponse));
		} else if (commentsResponse.data) {
			comments = commentsResponse.data.items ?? [];
			commentsTotal = commentsResponse.data.total;
		}

		if (activityResponse.code !== 0) {
			secondaryErrors.push(describeResult(activityResponse));
		} else if (activityResponse.data) {
			activities = activityResponse.data.items ?? [];
			activitiesTotal = activityResponse.data.total;
			activityPeople = activityResponse.data.people;
		}

		if (labelsResponse.code !== 0) {
			secondaryErrors.push(describeResult(labelsResponse));
		} else if (labelsResponse.data) {
			projectLabels = labelsResponse.data.items ?? [];
		}

		if (sprintsResponse.code !== 0) {
			cycleReadError = describeResult(sprintsResponse);
		} else if (sprintsResponse.data) {
			sprints = sprintsResponse.data.items ?? [];
		}

		if (milestonesResponse.code !== 0) {
			secondaryErrors.push(get(t)('milestones.field.loadFailed'));
		} else if (milestonesResponse.data) {
			milestones = milestonesResponse.data;
		}

		if (secondaryErrors.length > 0) {
			toast.error(secondaryErrors[0]);
		}

		if (workflowResponse.code === 0 && workflowResponse.data?.states?.length) {
			workflowStates = workflowResponse.data.states;
		}

		loading = false;
	}

	function extractIssueLabels(data: Issue): Label[] {
		const ext = data as Issue & { issue_labels?: Label[] };
		if (Array.isArray(ext.labels)) {
			return ext.labels.map((label) => ({
				id: label.id,
				name: label.name,
				color: label.color,
				workspace_id: workspaceId,
				description: '',
				created_at: ''
			}));
		}
		if (Array.isArray(ext.issue_labels)) {
			return ext.issue_labels;
		}
		return [];
	}

	/** A member's name, or the neutral stand-in. Never the id. */
	function creatorName(translate: Translate): string {
		const id = issue?.created_by;
		if (!id) return someoneText(translate);
		const member = workspaceMembers.find((item) => item.user_id === id);
		if (member) return directoryName(member, translate);
		return personLabelById(activityPeople, id, translate);
	}

	function createdPhrase(iso: string): string {
		return relativeTime(iso) || '—';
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

	function formatIssueCode(data: Issue): string {
		return data.identifier;
	}

	async function updateIssue(data: {
		title?: string;
		description?: string;
		status?: IssueStatus;
		priority?: IssuePriority;
		assignee_id?: string | null;
		milestone_id?: string | null;
		due_at?: string | null;
	}): Promise<boolean> {
		if (!issue) {
			return false;
		}

		const response = await issuesApi.update(issue.id, data);
		if (response.code !== 0) {
			toast.error(describeResult(response));
			return false;
		}

		if (response.data) {
			issue = response.data;
			issueLabels = extractIssueLabels(response.data);
			if (!editingIssue || data.title !== undefined || data.description !== undefined) {
				issueForm = {
					title: response.data.title,
					description: response.data.description ?? ''
				};
			}
			statusValue = response.data.status;
			priorityValue = response.data.priority;
			assigneeValue = response.data.assignee_id ?? '';
			milestoneValue = response.data.milestone_id ?? '';
			dueValue = timestampToDueDate(response.data.due_at);
		}

		void reloadActivities();
		return true;
	}

	const railShortcuts = getRailShortcuts();
	const issueShortcutId = $derived(issue ? shortcutId('issue', issue.id) : null);
	const isPinnedToRail = $derived(
		Boolean(railShortcuts && issueShortcutId && railShortcuts.has(issueShortcutId))
	);

	$effect(() => {
		if (!issue || !railShortcuts || !issueShortcutId || !railShortcuts.has(issueShortcutId)) return;
		const code = formatIssueCode(issue);
		railShortcuts.refresh({
			id: issueShortcutId,
			label: code,
			tooltip: `${code} · ${issue.title}`,
			href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
				workspaceId,
				projectId,
				issueId: issue.id
			})
		});
	});

	function togglePinToRail() {
		if (!issue || !railShortcuts || !issueShortcutId) return;
		if (railShortcuts.has(issueShortcutId)) {
			railShortcuts.remove(issueShortcutId);
			toast.success(get(t)('issue.unpinnedFromRail'));
			return;
		}
		const code = formatIssueCode(issue);
		const result = railShortcuts.add({
			id: issueShortcutId,
			kind: 'issue',
			label: code,
			tooltip: `${code} · ${issue.title}`,
			href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
				workspaceId,
				projectId,
				issueId: issue.id
			}),
			workspaceId,
			projectId,
			objectId: issue.id
		});
		if (!result.ok) {
			toast.error(get(t)(result.reason));
		} else {
			toast.success(get(t)('issue.pinnedToRail'));
		}
	}

	async function saveIssueEdit() {
		if (!issue || savingIssue || cycleBusy) {
			return;
		}
		const title = issueForm.title.trim();
		if (!title) {
			toast.error(get(t)('issue.titleRequired'));
			return;
		}

		savingIssue = true;
		const description = appendAttachmentsMarkdown(
			issueForm.description,
			issueDescriptionAttachments
		).trim();
		const success = await updateIssue({
			title,
			description: description || undefined
		});
		savingIssue = false;
		if (success) {
			editingIssue = false;
			issueDescriptionAttachments = [];
			toast.success(get(t)('issue.updated'));
		}
	}

	function toggleIssueEditMode() {
		editingIssue = !editingIssue;
		descriptionTab = 'edit';
		issueDescriptionAttachments = [];
		if (issue) {
			issueForm = {
				title: issue.title,
				description: issue.description ?? ''
			};
		}
	}

	async function handleStatusChange() {
		if (!issue || updatingField || cycleBusy) {
			return;
		}
		if (issue.status === statusValue) {
			return;
		}

		updatingField = 'status';
		const previous = issue.status;
		const success = await updateIssue({ status: statusValue });
		if (!success) {
			statusValue = previous;
		} else {
			toast.success(get(t)('issue.statusUpdated'));
		}
		updatingField = null;
	}

	async function handlePriorityChange() {
		if (!issue || updatingField || cycleBusy) {
			return;
		}
		if (issue.priority === priorityValue) {
			return;
		}

		updatingField = 'priority';
		const previous = issue.priority;
		const success = await updateIssue({ priority: priorityValue });
		if (!success) {
			priorityValue = previous;
		} else {
			toast.success(get(t)('issue.priorityUpdated'));
		}
		updatingField = null;
	}

	async function handleAssigneeChange() {
		if (!issue || updatingField || cycleBusy) {
			return;
		}
		if ((issue.assignee_id ?? '') === assigneeValue) {
			return;
		}

		updatingField = 'assignee';
		const previous = issue.assignee_id ?? '';
		const success = await updateIssue({ assignee_id: assigneeValue || null });
		if (!success) {
			assigneeValue = previous;
		} else {
			toast.success(get(t)('issue.assigneeUpdated'));
		}
		updatingField = null;
	}

	const viewerIsAdmin = $derived(
		isWorkspaceAdminRole(workspaceMembers.find((m) => m.user_id === currentUserId)?.role)
	);
	const itemState = $derived(workflowStates.find((state) => state.key === issue?.status));

	async function refreshCycles() {
		if (!issue) return false;
		const id = issue.id;
		const [detail, catalog] = await Promise.all([issuesApi.get(id), sprintsApi.list(projectId)]);
		if (issue?.id !== id || issueId !== id) return false;
		if (detail.code === 0 && detail.data) issue.sprints = detail.data.sprints;
		if (catalog.code === 0 && catalog.data) sprints = catalog.data.items;
		cycleReadError =
			detail.code !== 0 || !detail.data
				? describeResult(detail)
				: catalog.code !== 0 || !catalog.data
					? describeResult(catalog)
					: '';
		if (!cycleReadError) void reloadActivities();
		return !cycleReadError;
	}

	async function handleMilestoneChange() {
		if (!issue || updatingField || cycleBusy) {
			return;
		}
		if ((issue.milestone_id ?? '') === milestoneValue) {
			return;
		}

		updatingField = 'milestone';
		const previous = issue.milestone_id ?? '';
		const success = await updateIssue({ milestone_id: milestoneValue || null });
		if (!success) {
			milestoneValue = previous;
		} else {
			toast.success(get(t)('milestones.field.updated'));
		}
		updatingField = null;
	}

	async function handleDueChange(next: string | null) {
		if (!issue || updatingField || cycleBusy) {
			return;
		}
		const previous = timestampToDueDate(issue.due_at);
		if (next === previous) {
			return;
		}

		dueValue = next;
		updatingField = 'due';
		const success = await updateIssue({ due_at: dueDateToTimestamp(next) });
		if (!success) {
			dueValue = previous;
		} else {
			toast.success(get(t)('issue.dueDateUpdated'));
		}
		updatingField = null;
	}

	async function handleCloseIssue() {
		if (!issue) {
			return;
		}

		const terminalState = workflowStates.find((s) => s.is_terminal)?.key || 'done';
		if (issue.status === terminalState) {
			return;
		}

		statusValue = terminalState;
		await handleStatusChange();
	}

	async function handleDeleteIssue() {
		if (!issue || deletingIssue) {
			return;
		}

		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('issue.deleteTitle'),
				body: get(t)('issue.deleteBody'),
				confirmLabel: get(t)('issue.deleteAction')
			}))
		) {
			return;
		}

		deletingIssue = true;
		const response = await issuesApi.delete(issue.id);
		deletingIssue = false;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		toast.success(get(t)('issue.deleted'));
		goto(
			resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
				workspaceId,
				projectId
			})
		);
	}

	async function handleAddLabel() {
		if (!issue || !selectedLabelId || labelSaving) {
			return;
		}

		labelSaving = true;
		const response = await labelsApi.addToIssue(issue.id, selectedLabelId);
		labelSaving = false;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		const selectedLabel = projectLabels.find((item) => item.id === selectedLabelId);
		if (selectedLabel && !issueLabels?.some((item) => item.id === selectedLabel.id)) {
			issueLabels = [...(issueLabels || []), selectedLabel];
		}
		selectedLabelId = '';
		void reloadActivities();
		toast.success(get(t)('issue.labelAdded'));
	}

	async function handleRemoveLabel(labelId: string) {
		if (!issue || labelSaving) {
			return;
		}

		labelSaving = true;
		const response = await labelsApi.removeFromIssue(issue.id, labelId);
		labelSaving = false;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		issueLabels = (issueLabels || []).filter((item) => item.id !== labelId);
		void reloadActivities();
		toast.success(get(t)('issue.labelRemoved'));
	}

	async function handleCreateLabel() {
		if (creatingLabel) {
			return;
		}
		const name = newLabelName.trim();
		if (!name) {
			toast.error(get(t)('issue.labelNameRequired'));
			return;
		}

		creatingLabel = true;
		const response = await labelsApi.create(workspaceId, {
			name,
			color: newLabelColor
		});

		if (response.code !== 0) {
			creatingLabel = false;
			toast.error(describeResult(response));
			return;
		}

		if (response.data) {
			const created = response.data;
			projectLabels = [...projectLabels, created];
			newLabelName = '';

			if (issue) {
				const attachRes = await labelsApi.addToIssue(issue.id, created.id);
				creatingLabel = false;
				if (attachRes.code === 0) {
					if (!issueLabels?.some((item) => item.id === created.id)) {
						issueLabels = [...(issueLabels || []), created];
					}
					selectedLabelId = '';
					void reloadActivities();
					toast.success(get(t)('uxWork.issues.labelCreatedAndAdded'));
				} else {
					selectedLabelId = created.id;
					toast.error(describeResult(attachRes));
				}
				return;
			}

			selectedLabelId = created.id;
			toast.success(get(t)('issue.labelCreated'));
		}
		creatingLabel = false;
	}

	function canManageComment(comment: Comment): boolean {
		return Boolean(currentUserId && currentUserId === comment.user_id);
	}

	function handleNewCommentInput(event: Event) {
		const textarea = event.target as HTMLTextAreaElement;
		commentTextareaEl = textarea;
		const mentionState = mentionTrigger(textarea.value, textarea.selectionStart ?? 0);
		mentionAnchorIndex = mentionState.start;
		mentionFilter = mentionState.filter;
		showMentionDropdown = mentionState.start !== null;
	}

	function handleEditCommentInput(event: Event) {
		const textarea = event.target as HTMLTextAreaElement;
		editTextareaEl = textarea;
		const mentionState = mentionTrigger(textarea.value, textarea.selectionStart ?? 0);
		editMentionAnchorIndex = mentionState.start;
		editMentionFilter = mentionState.filter;
		showEditMentionDropdown = mentionState.start !== null;
	}

	function insertMention(
		textarea: HTMLTextAreaElement,
		currentText: string,
		anchorIndex: number | null,
		member: WorkspaceMember
	): { nextText: string; cursorPos: number } {
		const cursorPos = textarea.selectionStart ?? currentText.length;
		const inserted = insertMentionText(
			currentText,
			anchorIndex,
			cursorPos,
			nameOrSomeone(member.name, get(t))
		);
		return { nextText: inserted.text, cursorPos: inserted.cursor };
	}

	async function selectMention(member: WorkspaceMember) {
		if (!commentTextareaEl) {
			return;
		}
		const inserted = insertMention(commentTextareaEl, newComment, mentionAnchorIndex, member);
		newComment = inserted.nextText;
		pickedNew = withPicked(pickedNew, {
			id: member.user_id,
			text: nameOrSomeone(member.name, get(t))
		});
		await tick();
		commentTextareaEl.focus();
		commentTextareaEl.setSelectionRange(inserted.cursorPos, inserted.cursorPos);
		showMentionDropdown = false;
		mentionFilter = '';
		mentionAnchorIndex = null;
	}

	async function selectEditMention(member: WorkspaceMember) {
		if (!editTextareaEl) {
			return;
		}
		const inserted = insertMention(
			editTextareaEl,
			editingCommentContent,
			editMentionAnchorIndex,
			member
		);
		editingCommentContent = inserted.nextText;
		pickedEdit = withPicked(pickedEdit, {
			id: member.user_id,
			text: nameOrSomeone(member.name, get(t))
		});
		await tick();
		editTextareaEl.focus();
		editTextareaEl.setSelectionRange(inserted.cursorPos, inserted.cursorPos);
		showEditMentionDropdown = false;
		editMentionFilter = '';
		editMentionAnchorIndex = null;
	}

	async function uploadClipboardFile(file: File): Promise<string | null> {
		const formData = new FormData();
		formData.append('file', file);
		try {
			const res = await fetch(uploadUrl(workspaceId, projectId), {
				method: 'POST',
				headers: { Authorization: `Bearer ${apiClient.getToken()}` },
				body: formData
			});
			const result = await res.json();
			const url = result?.data?.url ?? result?.url;
			if (!url) {
				toast.error(get(t)('toast.uploadFail'));
				return null;
			}
			const mime = file.type;
			let md: string;
			if (isImageUploadMime(mime)) {
				md = `![image](${url})`;
			} else if (mime.startsWith('video/')) {
				md = `<video controls src="${url}"></video>`;
			} else {
				md = `[${file.name}](${url})`;
			}
			toast.success(get(t)('toast.uploadSuccess'));
			return md;
		} catch {
			toast.error(get(t)('toast.uploadNetworkFail'));
			return null;
		}
	}

	async function pasteUpload(file: File, target: 'description' | 'comment'): Promise<void> {
		const md = await uploadClipboardFile(file);
		if (!md) return;
		if (target === 'description') {
			const suffix = issueForm.description.endsWith('\n') || !issueForm.description ? '' : '\n';
			issueForm.description = `${issueForm.description}${suffix}${md}\n`;
		} else {
			const suffix = newComment.endsWith('\n') || !newComment ? '' : '\n';
			newComment = `${newComment}${suffix}${md}\n`;
		}
	}

	function handleDescriptionPaste(event: ClipboardEvent) {
		const items = event.clipboardData?.items;
		if (!items) return;
		for (const item of items) {
			if (item.kind === 'file' && isAllowedUploadMime(item.type)) {
				event.preventDefault();
				const file = item.getAsFile();
				if (file) void pasteUpload(file, 'description');
				return;
			}
		}
	}

	function handleCommentPaste(event: ClipboardEvent) {
		const items = event.clipboardData?.items;
		if (!items) return;
		for (const item of items) {
			if (item.kind === 'file' && isAllowedUploadMime(item.type)) {
				event.preventDefault();
				const file = item.getAsFile();
				if (file) void pasteUpload(file, 'comment');
				return;
			}
		}
	}

	function handleDescriptionUpload(detail: { url: string; filename: string }) {
		const { url, filename } = detail;
		const att = issueDescriptionAttachments.find((a) => a.url === url);
		const mime = att?.mimeType ?? '';
		if (isImageUploadMime(mime)) {
			const md = `![${filename}](${url})`;
			const suffix = issueForm.description.endsWith('\n') || !issueForm.description ? '' : '\n';
			issueForm.description = `${issueForm.description}${suffix}${md}\n`;
		} else if (mime.startsWith('video/')) {
			const md = `<video controls src="${url}"></video>`;
			const suffix = issueForm.description.endsWith('\n') || !issueForm.description ? '' : '\n';
			issueForm.description = `${issueForm.description}${suffix}${md}\n`;
		}
	}

	function handleCommentUpload(detail: { url: string; filename: string }) {
		const { url, filename } = detail;
		const att = commentAttachments.find((a) => a.url === url);
		const mime = att?.mimeType ?? '';
		if (isImageUploadMime(mime)) {
			const md = `![${filename}](${url})`;
			const suffix = newComment.endsWith('\n') || !newComment ? '' : '\n';
			newComment = `${newComment}${suffix}${md}\n`;
		} else if (mime.startsWith('video/')) {
			const md = `<video controls src="${url}"></video>`;
			const suffix = newComment.endsWith('\n') || !newComment ? '' : '\n';
			newComment = `${newComment}${suffix}${md}\n`;
		}
	}

	async function handleCreateComment() {
		if (commentSubmitting) {
			return;
		}

		const content = appendAttachmentsMarkdown(newComment, commentAttachments).trim();
		if (!content) {
			return;
		}

		commentSubmitting = true;
		const mentionIds = pickedIds(newComment, pickedNew);
		const response = await commentsApi.create(issueId, {
			content,
			mentions: mentionIds.length > 0 ? mentionIds : undefined
		});
		commentSubmitting = false;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		if (response.data) {
			comments = appendPage([response.data], comments);
			commentsTotal += 1;
			agentTasksRefresh += 1;
			void reloadActivities();
			newComment = '';
			pickedNew = [];
			commentAttachments = [];
			showMentionDropdown = false;
			mentionFilter = '';
			mentionAnchorIndex = null;
			toast.success(get(t)('issue.commentAdded'));
		}
	}

	function handleQuoteContextMenu(
		event: MouseEvent,
		sourceKind: 'comment' | 'description',
		comment?: Comment
	) {
		// Hold Shift + right-click to keep the native browser context menu.
		if (event.shiftKey) {
			return;
		}
		const container = event.currentTarget as HTMLElement | null;
		const quote = extractSelectionInElement(container, window.getSelection());
		if (!quote) {
			return;
		}
		event.preventDefault();

		const translate = get(t);
		let authorMember: WorkspaceMember | null = null;
		let authorLabel: string | null = null;

		if (sourceKind === 'comment' && comment) {
			authorMember = workspaceMembers.find((m) => m.user_id === comment.user_id) ?? null;
			authorLabel = authorMember
				? nameOrSomeone(authorMember.name, translate)
				: personLabel(comment.author, translate);
		} else if (sourceKind === 'description' && issue?.created_by) {
			authorMember = workspaceMembers.find((m) => m.user_id === issue?.created_by) ?? null;
			authorLabel = authorMember
				? nameOrSomeone(authorMember.name, translate)
				: creatorName(translate);
		}

		quoteTarget = {
			quote,
			authorLabel,
			authorMember,
			sourceKind,
			anchorX: event.clientX,
			anchorY: event.clientY
		};
	}

	async function handleSubmitQuotedComment(payload: {
		content: string;
		mentions: string[];
	}): Promise<boolean> {
		if (quoteSubmitting) {
			return false;
		}
		quoteSubmitting = true;
		const response = await commentsApi.create(issueId, {
			content: payload.content,
			mentions: payload.mentions.length > 0 ? payload.mentions : undefined
		});
		quoteSubmitting = false;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return false;
		}

		if (response.data) {
			comments = appendPage([response.data], comments);
			commentsTotal += 1;
			agentTasksRefresh += 1;
			void reloadActivities();
			toast.success(get(t)('issue.commentAdded'));
			return true;
		}
		return false;
	}

	async function handleQuoteCommentButton(comment: Comment) {
		const translate = get(t);
		const authorMember = workspaceMembers.find((m) => m.user_id === comment.user_id) ?? null;
		const authorLabel = authorMember
			? nameOrSomeone(authorMember.name, translate)
			: personLabel(comment.author, translate);
		const quoted = formatQuotedBlock(comment.content, authorLabel);
		if (!quoted) return;
		await handleTransferQuotedComment({
			content: `${quoted}\n\n`,
			picked: []
		});
	}

	async function handleTransferQuotedComment(payload: {
		content: string;
		picked: PickedMention[];
	}) {
		const prefix = newComment.trim() ? `${newComment.trimEnd()}\n\n` : '';
		newComment = `${prefix}${payload.content}`;
		for (const item of payload.picked) {
			pickedNew = withPicked(pickedNew, item);
		}
		await tick();
		commentTextareaEl?.scrollIntoView({ behavior: 'smooth', block: 'center' });
		commentTextareaEl?.focus();
		const end = newComment.length;
		commentTextareaEl?.setSelectionRange(end, end);
	}

	function startEditComment(comment: Comment) {
		if (!canManageComment(comment)) {
			return;
		}
		editingCommentId = comment.id;
		editingCommentContent = comment.content;
		pickedEdit = comment.mentions.flatMap((person) =>
			person.name ? [{ id: person.id, text: person.name }] : []
		);
	}

	function cancelEditComment() {
		editingCommentId = null;
		editingCommentContent = '';
		pickedEdit = [];
		showEditMentionDropdown = false;
		editMentionFilter = '';
		editMentionAnchorIndex = null;
		editTextareaEl = null;
	}

	async function handleUpdateComment() {
		if (!editingCommentId || !editingCommentContent.trim() || commentBusyId) {
			return;
		}

		commentBusyId = editingCommentId;
		const mentionIds = pickedIds(editingCommentContent, pickedEdit);
		const response = await commentsApi.update(editingCommentId, {
			content: editingCommentContent.trim(),
			mentions: mentionIds.length > 0 ? mentionIds : undefined
		});
		commentBusyId = null;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		if (response.data) {
			comments = comments.map((item) => (item.id === response.data?.id ? response.data : item));
			cancelEditComment();
			void reloadActivities();
			toast.success(get(t)('issue.commentUpdated'));
		}
	}

	async function handleDeleteComment(id: string) {
		if (commentBusyId) {
			return;
		}
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('issue.commentDeleteTitle'),
				body: get(t)('issue.commentDeleteBody'),
				confirmLabel: get(t)('issue.commentDeleteAction')
			}))
		) {
			return;
		}

		commentBusyId = id;
		const response = await commentsApi.delete(id);
		commentBusyId = null;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		comments = comments.filter((item) => item.id !== id);
		commentsTotal = Math.max(0, commentsTotal - 1);
		void reloadActivities();
		if (editingCommentId === id) {
			cancelEditComment();
		}
		toast.success(get(t)('issue.commentDeleted'));
	}

	function formatStatus(status: string): string {
		return workflowStateLabel(
			workflowStates.find((s) => s.key === status) ?? { key: status },
			get(t)
		);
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

	// Who made an activity entry or got an item: the person the answer carries, else the member
	// list, else the neutral text. Never an id.
	function getMemberDisplay(userId: string | undefined): string {
		if (!userId) {
			return '';
		}
		const person = activityPeople[userId];
		if (person) {
			return personLabel(person, get(t));
		}
		return memberNameMap[userId] || someoneText(get(t));
	}

	// Highlights only the people the saved comment mentions; a plain `@word` stays plain.
	function renderCommentContent(comment: Comment): string {
		return highlightMentions(renderMarkdown(comment.content), comment.mentions, get(t));
	}

	function isBotMember(member: WorkspaceMember): boolean {
		return member.entity_type === 'bot';
	}

	function getSprintDisplay(sprintId: string | undefined): string {
		if (!sprintId) {
			return '';
		}
		return sprints.find((item) => item.id === sprintId)?.name || get(t)('people.unknownSprint');
	}

	/** Reads the newest activity again; the older entries already loaded stay below it. */
	async function reloadActivities() {
		const response = await activityApi.list(issueId, 1, ACTIVITY_PAGE_SIZE);
		if (response.code === 0 && response.data) {
			activities = refreshNewest(activities, response.data.items ?? []);
			activitiesTotal = response.data.total;
			activityPeople = { ...activityPeople, ...response.data.people };
		}
	}

	async function loadMoreActivities() {
		activitiesLoadingMore = true;
		const response = await activityApi.list(
			issueId,
			nextPageToLoad(activities.length, ACTIVITY_PAGE_SIZE),
			ACTIVITY_PAGE_SIZE
		);
		activitiesLoadingMore = false;
		if (response.code !== 0 || !response.data) {
			toast.error(describeResult(response));
			return;
		}
		activities = appendPage(activities, response.data.items ?? []);
		activitiesTotal = response.data.total;
		activityPeople = { ...activityPeople, ...response.data.people };
	}

	async function loadMoreComments() {
		commentsLoadingMore = true;
		const response = await commentsApi.list(
			issueId,
			nextPageToLoad(comments.length, COMMENTS_PAGE_SIZE),
			COMMENTS_PAGE_SIZE
		);
		commentsLoadingMore = false;
		if (response.code !== 0 || !response.data) {
			toast.error(describeResult(response));
			return;
		}
		comments = appendPage(comments, response.data.items ?? []);
		commentsTotal = response.data.total;
	}

	function getActivityAuthor(activity: Activity): string {
		return personLabelById(activityPeople, activity.user_id, get(t));
	}

	function formatActivity(activity: Activity): string {
		const detail = activity.detail || {};
		const from = typeof detail.from === 'string' ? detail.from : '';
		const to = typeof detail.to === 'string' ? detail.to : '';
		const labelName = typeof detail.label_name === 'string' ? detail.label_name : '';

		switch (activity.action) {
			case 'assigned':
				if (to) {
					return get(t)('activity.assigned', { values: { name: getMemberDisplay(to) } });
				}
				return get(t)('activity.unassigned');
			case 'status_changed':
				return get(t)('activity.statusChanged', {
					values: { from: formatStatus(from), to: formatStatus(to) }
				});
			case 'priority_changed':
				return get(t)('activity.priorityChanged', {
					values: { from: formatPriority(from), to: formatPriority(to) }
				});
			case 'sprint_added':
			case 'sprint_removed':
			case 'sprint_carried':
				return get(t)(`issueCycles.activity.${activity.action}`, {
					values: {
						name: getSprintDisplay(
							typeof detail.sprint_id === 'string' ? detail.sprint_id : undefined
						),
						target: getSprintDisplay(
							typeof detail.carried_to === 'string' ? detail.carried_to : undefined
						)
					}
				});
			case 'sprint_changed':
				if (to) {
					return get(t)('activity.sprintChanged', {
						values: { name: getSprintDisplay(to) }
					});
				}
				return get(t)('activity.sprintRemoved');
			case 'milestone_changed':
				return milestoneActivityText(get(t), detail, (id) => milestoneNameOf(milestones, id));
			case 'label_added':
				return get(t)('activity.labelAdded', { values: { name: labelName } });
			case 'label_removed':
				return get(t)('activity.labelRemoved', { values: { name: labelName } });
			case 'comment_added':
				return get(t)('activity.commentAdded');
			case 'comment_edited':
				return get(t)('activity.commentEdited');
			case 'comment_deleted': {
				const preview =
					typeof detail.content_preview === 'string' ? detail.content_preview.trim() : '';
				return preview
					? get(t)('activity.commentDeletedWithPreview', { values: { preview } })
					: get(t)('activity.commentDeleted');
			}
			case 'page_linked':
			case 'page_unlinked':
				return pageActivityText(get(t), activity.action, detail) ?? '';
			default:
				return (
					itemFieldActivityText(get(t), activity.action, detail) ??
					(activity.action || get(t)('common.unknownAction'))
				);
		}
	}
</script>

<div class="mx-auto max-w-7xl pb-44 md:pb-0">
	{#if loading}
		<div class="space-y-4" role="status" aria-label={$t('issue.loadingDetail')}>
			<div class="rounded-card border border-line bg-raised p-4">
				<Skeleton width="45%" height="20px" />
			</div>
			<div class="grid grid-cols-1 gap-4 lg:grid-cols-10">
				<div class="space-y-4 lg:col-span-7">
					<div class="space-y-3 rounded-card border border-line bg-raised p-5">
						<Skeleton width="18%" height="14px" />
						<Skeleton width="72%" height="28px" />
						<Skeleton height="120px" />
					</div>
					<div class="space-y-3 rounded-card border border-line bg-raised p-5">
						<Skeleton width="25%" height="20px" />
						<Skeleton height="72px" />
					</div>
				</div>
				<div class="space-y-4 lg:col-span-3">
					<div class="space-y-3 rounded-card border border-line bg-raised p-5">
						<Skeleton height="36px" />
						<Skeleton height="36px" />
						<Skeleton height="36px" />
						<Skeleton height="36px" />
					</div>
				</div>
			</div>
		</div>
	{:else if loadError}
		<div class="rounded-card border border-line bg-raised p-10">
			<StateBlock
				kind="loadFailed"
				thing={$t('issue.title')}
				message={loadError}
				action={{ run: () => void loadPageData() }}
			/>
		</div>
	{:else if !issue}
		<div class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
			{$t('issue.notFound')}
		</div>
	{:else}
		<div class="space-y-4">
			<div
				class="flex flex-col gap-3 rounded-card border border-line bg-raised p-4 sm:flex-row sm:items-center sm:justify-between"
			>
				<div class="text-support text-fg-muted">
					<a href={resolve('/(app)/workspace')} class="hover:underline">{$t('nav.myWorkspace')}</a>
					<span class="mx-1 text-fg-muted">/</span>
					<a
						href={resolve('/(app)/workspace/[workspaceId]/projects', { workspaceId })}
						class="hover:underline">{$t('project.title')}</a
					>
					<span class="mx-1 text-fg-muted">/</span>
					<a
						href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]', {
							workspaceId,
							projectId
						})}
						class="hover:underline">{projectName || $t('project.detail')}</a
					>
					<span class="mx-1 text-fg-muted">/</span>
					<a
						href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
							workspaceId,
							projectId
						})}
						class="hover:underline">{$t('issue.list')}</a
					>
					<span class="mx-1 text-fg-muted">/</span>
					<span class="font-medium text-fg">{formatIssueCode(issue)}</span>
				</div>
				<div class="flex flex-wrap gap-2">
					{#if railShortcuts}
						<Button
							variant={isPinnedToRail ? 'secondary' : 'text'}
							size="sm"
							onclick={togglePinToRail}
						>
							{#if isPinnedToRail}
								<PinOff class="mr-1 inline h-3.5 w-3.5" aria-hidden={true} />
								{$t('issue.unpinFromRail')}
							{:else}
								<Pin class="mr-1 inline h-3.5 w-3.5" aria-hidden={true} />
								{$t('issue.pinToRail')}
							{/if}
						</Button>
					{/if}
					<Button variant="text" size="sm" onclick={toggleIssueEditMode}>
						{editingIssue ? $t('issue.cancelEdit') : $t('common.edit')}
					</Button>
					<Button
						variant="danger-quiet"
						size="sm"
						onclick={handleDeleteIssue}
						loading={deletingIssue}
					>
						{$t('common.delete')}
					</Button>
					<Button
						variant="secondary"
						size="sm"
						onclick={handleCloseIssue}
						loading={updatingField === 'status'}
						disabled={issue.status === terminalStateKey}
					>
						{$t('uxWork.issues.markAsState', { values: { state: terminalStateLabel } })}
					</Button>
				</div>
			</div>

			<div class="grid grid-cols-1 gap-4 lg:grid-cols-10">
				<div class="space-y-4 lg:col-span-7">
					<div class="rounded-card border border-line bg-raised p-5">
						<p class="mb-2 text-meta font-mono text-fg-muted">
							{formatIssueCode(issue)}
						</p>
						{#if issue.proposal_id || issue.governance_exempt}
							<div class="mb-3 flex flex-wrap items-center gap-2">
								{#if issue.proposal_id}
									<a
										href={resolve('/(app)/proposals/[id]', { id: issue.proposal_id })}
										class="inline-flex items-center rounded-full border border-line bg-surface px-2.5 py-0.5 text-meta font-medium text-fg hover:bg-selected"
									>
										{$t('uxWork.issues.viewSourceProposal')}
									</a>
								{/if}
								{#if issue.governance_exempt}
									<span
										class="inline-flex items-center rounded-full border bg-warning-soft px-2 py-0.5 text-meta font-medium text-warning"
										title={issue.governance_exempt_reason || ''}
									>
										{$t('issue.governanceExempt')}
									</span>
								{/if}
							</div>
						{/if}
						{#if editingIssue}
							<div class="space-y-3">
								<Input
									label={$t('issue.title')}
									bind:value={issueForm.title}
									maxlength={200}
									required
								/>
								<div class="space-y-2">
									<div class="flex items-center justify-between">
										<label class="text-support font-medium text-fg" for="editIssueDescription"
											>{$t('issue.addDescription')}</label
										>
										<div class="inline-flex rounded-control border border-line bg-surface p-0.5">
											<button
												type="button"
												class={`rounded px-2 py-1 text-meta ${
													descriptionTab === 'edit'
														? 'bg-raised text-fg'
														: 'text-fg-muted hover:text-fg'
												}`}
												onclick={() => (descriptionTab = 'edit')}
											>
												{$t('issue.editMode')}
											</button>
											<button
												type="button"
												class={`rounded px-2 py-1 text-meta ${
													descriptionTab === 'preview'
														? 'bg-raised text-fg'
														: 'text-fg-muted hover:text-fg'
												}`}
												onclick={() => (descriptionTab = 'preview')}
											>
												{$t('issue.previewMode')}
											</button>
										</div>
									</div>

									{#if descriptionTab === 'edit'}
										<Textarea
											id="editIssueDescription"
											bind:value={issueForm.description}
											rows={8}
											placeholder={$t('issue.descriptionInputPlaceholder')}
											onpaste={handleDescriptionPaste}
										/>
									{:else}
										<div class="min-h-[12rem] rounded-control border border-line bg-surface p-4">
											{#if issueForm.description.trim()}
												<div class="prose prose-sm max-w-none markdown-body text-support text-fg">
													<!-- eslint-disable-next-line svelte/no-at-html-tags -- renderMarkdown escapes its input before it builds markup (tests/markdown-sanitize.test.ts) -->
													{@html renderMarkdown(issueForm.description)}
												</div>
											{:else}
												<p class="text-support text-fg-muted">
													{$t('issue.noDescriptionPreview')}
												</p>
											{/if}
										</div>
									{/if}
								</div>
								<FileUpload
									{workspaceId}
									{projectId}
									bind:value={issueDescriptionAttachments}
									accept={ISSUE_ATTACHMENT_ACCEPT}
									maxSize={ISSUE_ATTACHMENT_MAX_SIZE_BYTES}
									multiple
									onupload={handleDescriptionUpload}
								/>
								{#if existingIssueAttachments.length > 0}
									<div class="rounded-control border border-line bg-surface px-3 py-2 text-support">
										<p class="mb-1 font-medium text-fg">
											{$t('issue.existingAttachments')}
										</p>
										<div class="space-y-1">
											{#each existingIssueAttachments as attachment (attachment.url)}
												<!-- eslint-disable svelte/no-navigation-without-resolve -- attachment and user-supplied URLs are not app routes -->
												<a
													href={attachment.url}
													target="_blank"
													rel="noreferrer"
													class="block truncate text-fg underline"
												>
													{attachment.isImage ? '🖼️' : '📎'}
													{attachment.filename}
												</a>
												<!-- eslint-enable svelte/no-navigation-without-resolve -->
											{/each}
										</div>
									</div>
								{/if}
								<div class="flex gap-2">
									<Button variant="primary" onclick={saveIssueEdit} loading={savingIssue}
										>{$t('issue.saveChanges')}</Button
									>
									<Button variant="text" onclick={toggleIssueEditMode}>{$t('common.cancel')}</Button
									>
								</div>
							</div>
						{:else}
							<h1 class="mb-4 text-page font-semibold text-fg">
								{issue.title}
							</h1>
							<div class="rounded-control border border-line bg-surface p-4">
								{#if issue.description?.trim()}
									<!-- svelte-ignore a11y_no_static_element_interactions -->
									<div
										class="prose prose-sm max-w-none markdown-body text-support text-fg"
										oncontextmenu={(event) => handleQuoteContextMenu(event, 'description')}
									>
										<!-- eslint-disable-next-line svelte/no-at-html-tags -- renderMarkdown escapes its input before it builds markup (tests/markdown-sanitize.test.ts) -->
										{@html renderMarkdown(issue.description)}
									</div>
								{:else}
									<p class="text-support text-fg-muted">
										{$t('issue.noDescriptionPreview')}
									</p>
								{/if}
							</div>
						{/if}
					</div>

					<AlertPanel
						{issueId}
						{workspaceId}
						{projectId}
						isAdmin={viewerIsAdmin}
						refreshKey={agentTasksRefresh}
					/>

					<LinkedPages {issueId} {workspaceId} onchange={reloadActivities} />

					<div class="rounded-card border border-line bg-raised p-5">
						<h2 class="mb-4 flex items-center gap-2 text-subhead font-semibold text-fg">
							<span>{$t('issue.comments')}</span>
							<span
								class="inline-flex items-center rounded-full bg-surface px-2 py-0.5 text-meta font-medium text-fg-muted"
							>
								{commentsTotal}
							</span>
						</h2>
						<div class="space-y-4">
							{#if comments.length === 0}
								<p class="text-support text-fg-muted">{$t('issue.noComments')}</p>
							{:else}
								{#each comments as comment (comment.id)}
									<div class="group rounded-card border border-line p-4">
										<div class="mb-2 flex items-start justify-between gap-3">
											<div>
												<p class="text-support font-medium text-fg">
													{personLabel(comment.author, $t)}
												</p>
												<p class="text-meta text-fg-muted">
													{formatDate(comment.created_at)}
												</p>
											</div>
											<div class="flex items-center gap-1">
												<button
													type="button"
													aria-label={$t('uxWork.issues.quoteCommentAria')}
													title={$t('uxWork.issues.quoteComment')}
													class="inline-flex items-center gap-1 rounded-control px-2 py-1 text-meta text-fg-muted opacity-0 transition group-focus-within:opacity-100 group-hover:opacity-100 hover:bg-surface hover:text-fg focus:opacity-100 pointer-coarse:opacity-100"
													onclick={() => handleQuoteCommentButton(comment)}
												>
													<MessageSquareQuote class="h-3.5 w-3.5" aria-hidden={true} />
													<span>{$t('uxWork.issues.quoteComment')}</span>
												</button>
												{#if canManageComment(comment)}
													<Button variant="text" size="sm" onclick={() => startEditComment(comment)}
														>{$t('common.edit')}</Button
													>

													<Button
														variant="text"
														size="sm"
														onclick={() => handleDeleteComment(comment.id)}
														loading={commentBusyId === comment.id}
														disabled={commentBusyId !== null && commentBusyId !== comment.id}
													>
														{$t('common.delete')}
													</Button>
												{/if}
											</div>
										</div>

										{#if editingCommentId === comment.id}
											<div class="space-y-2 relative">
												{#if showEditMentionDropdown && filteredEditMentionMembers.length > 0}
													<div
														class="absolute bottom-full left-0 z-50 mb-1 max-h-48 w-64 overflow-y-auto rounded-float border border-line bg-overlay shadow-overlay"
													>
														{#each filteredEditMentionMembers as member (member.user_id)}
															<button
																class="w-full px-3 py-2 text-left text-label hover:bg-surface"
																onclick={() => selectEditMention(member)}
															>
																<span class="font-medium inline-flex items-center gap-1">
																	{#if isBotMember(member)}
																		<BotIcon
																			class="h-3.5 w-3.5 text-fg-muted"
																			title={$t('admin.botBadge')}
																		/>
																	{/if}
																	<span>{nameOrSomeone(member.name, $t)}</span>
																</span>
															</button>
														{/each}
													</div>
												{/if}
												<Textarea
													bind:value={editingCommentContent}
													rows={4}
													maxlength={5000}
													oninput={handleEditCommentInput}
												/>
												<div class="flex gap-2">
													<Button
														variant="primary"
														size="sm"
														onclick={handleUpdateComment}
														loading={commentBusyId === comment.id}
													>
														{$t('common.save')}
													</Button>
													<Button variant="text" size="sm" onclick={cancelEditComment}
														>{$t('common.cancel')}</Button
													>
												</div>
											</div>
										{:else}
											<!-- svelte-ignore a11y_no_static_element_interactions -->
											<div
												class="prose prose-sm max-w-none markdown-body text-support text-fg"
												oncontextmenu={(event) => handleQuoteContextMenu(event, 'comment', comment)}
											>
												<!-- eslint-disable-next-line svelte/no-at-html-tags -- renderMarkdown escapes its input before it builds markup (tests/markdown-sanitize.test.ts) -->
												{@html renderCommentContent(comment)}
											</div>
										{/if}
									</div>
								{/each}
								{#if remainingCount(commentsTotal, comments.length) > 0}
									<Button size="sm" loading={commentsLoadingMore} onclick={loadMoreComments}>
										{$t('issue.loadMoreComments', {
											values: { count: remainingCount(commentsTotal, comments.length) }
										})}
									</Button>
								{/if}
							{/if}
						</div>
					</div>
				</div>

				<div class="space-y-4 lg:col-span-3">
					<div class="space-y-3 rounded-card border border-line bg-raised p-5">
						<Select
							label={$t('common.status')}
							options={statusOptions}
							bind:value={statusValue}
							onchange={handleStatusChange}
							disabled={updatingField !== null || cycleBusy}
						/>
						<Select
							label={$t('common.priority')}
							options={priorityOptions}
							bind:value={priorityValue}
							onchange={handlePriorityChange}
							disabled={updatingField !== null || cycleBusy}
						/>
						<Select
							label={$t('common.assignee')}
							options={assigneeOptions}
							bind:value={assigneeValue}
							onchange={handleAssigneeChange}
							disabled={updatingField !== null || cycleBusy}
						/>
						{#if assigneeValue && memberNameMap[assigneeValue]}
							<div class="flex items-center gap-2 text-meta text-fg-muted">
								<Avatar name={memberNameMap[assigneeValue]} size="sm" />
								<span class="truncate text-fg">{memberNameMap[assigneeValue]}</span>
								{#if memberEntityTypeMap[assigneeValue] === 'bot'}
									<span
										class="inline-flex items-center gap-1 rounded-control bg-agent px-1.5 py-0.5 text-caption font-medium text-on-agent"
									>
										<BotIcon class="h-3 w-3" />
										{$t('admin.botBadge')}
									</span>
								{/if}
							</div>
						{/if}
						{#key issue.id}
							<IssueCycles
								{workspaceId}
								{projectId}
								issueId={issue.id}
								item={{
									label: issue.identifier,
									finished: itemState
										? itemState.is_terminal || ['done', 'completed'].includes(itemState.category)
										: null
								}}
								rows={issue.sprints}
								cycles={sprints}
								isAdmin={viewerIsAdmin}
								bind:busy={cycleBusy}
								disabled={updatingField !== null || savingIssue}
								refreshError={cycleReadError}
								onrefresh={refreshCycles}
								oncreated={(cycle) => (sprints = [...sprints, cycle])}
							/>
						{/key}
						<Select
							label={$t('milestones.field.label')}
							options={milestoneSelectOptions}
							bind:value={milestoneValue}
							onchange={handleMilestoneChange}
							disabled={updatingField !== null || cycleBusy}
						/>
						<DatePicker
							label={$t('issue.dueDate')}
							helper={$t('issue.dueDateHelper')}
							value={dueValue}
							onchange={handleDueChange}
							disabled={updatingField !== null || cycleBusy}
						/>

						<div class="space-y-2">
							<p class="text-support font-medium text-fg">
								{$t('issue.labels')}
							</p>
							<div class="flex flex-wrap gap-2">
								{#if issueLabels.length === 0}
									<span class="text-meta text-fg-muted">{$t('issue.noLabels')}</span>
								{:else}
									{#each issueLabels as label (label.id)}
										<Tag
											label={label.name}
											color={label.color}
											removable
											onremove={() => handleRemoveLabel(label.id)}
										/>
									{/each}
								{/if}
							</div>
							<div class="flex items-center gap-2">
								<div class="flex-1">
									<Select
										options={availableLabelOptions}
										bind:value={selectedLabelId}
										placeholder={$t('issue.selectLabel')}
										disabled={labelSaving || availableLabelOptions.length === 0}
									/>
								</div>
								<Button
									variant="secondary"
									size="md"
									onclick={handleAddLabel}
									loading={labelSaving}
									disabled={!selectedLabelId}
								>
									{$t('uxWork.issues.addLabel')}
								</Button>
							</div>
							<form
								class="flex flex-wrap items-center gap-2"
								onsubmit={(event) => {
									event.preventDefault();
									void handleCreateLabel();
								}}
							>
								<div class="w-full min-w-0 sm:w-auto sm:flex-1">
									<Input
										bind:value={newLabelName}
										placeholder={$t('issue.newLabelName')}
										maxlength={50}
									/>
								</div>
								<label class="color-swatch">
									<span class="ui-sr-only">{$t('issue.labelColor')}</span>
									<input type="color" bind:value={newLabelColor} />
									<span class="color-swatch-face" style:background={shownLabelColor}></span>
								</label>
								<Button
									type="submit"
									size="md"
									variant="secondary"
									loading={creatingLabel}
									disabled={!newLabelName.trim()}
								>
									{$t('issue.createLabel')}
								</Button>
							</form>
						</div>
						<dl
							class="mt-4 grid grid-cols-[minmax(0,auto)_minmax(0,1fr)] gap-x-4 gap-y-2 border-t border-line pt-4 text-support"
						>
							<dt class="text-meta text-fg-muted">{$t('forms.recordPanel.createdBy')}</dt>
							<dd>{creatorName($t)}</dd>
							<dt class="text-meta text-fg-muted">{$t('common.createdAt')}</dt>
							<dd title={absoluteTime(issue.created_at) || undefined}>
								{createdPhrase(issue.created_at)}
							</dd>
							<dt class="text-meta text-fg-muted">{$t('common.updatedAt')}</dt>
							<dd title={absoluteTime(issue.updated_at) || undefined}>
								{createdPhrase(issue.updated_at)}
							</dd>
						</dl>
					</div>

					<AgentTasksPanel {issueId} names={memberNameMap} refreshKey={agentTasksRefresh} />

					<ActivityPanel
						{activities}
						total={activitiesTotal}
						loadingMore={activitiesLoadingMore}
						onloadmore={loadMoreActivities}
						text={formatActivity}
						author={getActivityAuthor}
						date={formatDate}
					/>

					<UniversalLinksPanel
						{workspaceId}
						entityKind="work_item"
						entityId={issue.id}
						spaceId={projectId}
						compact
						collapsible
						defaultOpen={false}
					/>
				</div>
			</div>

			<div
				class="fixed inset-x-0 bottom-0 z-20 border-t border-line bg-canvas/95 p-3 backdrop-blur md:static md:z-auto md:border-0 md:bg-transparent md:p-0"
			>
				<div
					class="relative mx-auto max-w-7xl rounded-card border border-line bg-raised p-3 md:p-4"
				>
					{#if showMentionDropdown && filteredMentionMembers.length > 0}
						<div
							class="absolute bottom-full left-3 z-50 mb-1 max-h-48 w-64 overflow-y-auto rounded-float border border-line bg-overlay shadow-overlay"
						>
							{#each filteredMentionMembers as member (member.user_id)}
								<button
									class="w-full px-3 py-2 text-left text-label hover:bg-surface"
									onclick={() => selectMention(member)}
								>
									<span class="font-medium inline-flex items-center gap-1">
										{#if isBotMember(member)}
											<BotIcon class="h-3.5 w-3.5 text-fg-muted" title={$t('admin.botBadge')} />
										{/if}
										<span>{nameOrSomeone(member.name, $t)}</span>
									</span>
								</button>
							{/each}
						</div>
					{/if}
					<Textarea
						label={$t('issue.addComment')}
						bind:value={newComment}
						bind:element={commentTextareaEl}
						rows={3}
						maxlength={5000}
						placeholder={$t('issue.commentPlaceholder')}
						oninput={handleNewCommentInput}
						onpaste={handleCommentPaste}
					/>
					<div class="mt-2 flex items-start justify-between gap-3">
						<div class="min-w-0 flex-1">
							<FileUpload
								{workspaceId}
								{projectId}
								compact
								bind:value={commentAttachments}
								accept={ISSUE_ATTACHMENT_ACCEPT}
								maxSize={ISSUE_ATTACHMENT_MAX_SIZE_BYTES}
								multiple
								onupload={handleCommentUpload}
							/>
						</div>
						<Button
							variant="primary"
							onclick={handleCreateComment}
							disabled={!newComment.trim() && commentAttachments.length === 0}
							loading={commentSubmitting}
						>
							{$t('issue.submitComment')}
						</Button>
					</div>
				</div>
			</div>
		</div>
	{/if}

	<QuoteCommentPopover
		target={quoteTarget}
		members={workspaceMembers}
		{currentUserId}
		submitting={quoteSubmitting}
		onclose={() => (quoteTarget = null)}
		onsubmit={handleSubmitQuotedComment}
		ontransfer={handleTransferQuotedComment}
		onpasteimage={uploadClipboardFile}
	/>
</div>

<style>
	.color-swatch {
		position: relative;
		flex: none;
		width: var(--rf-field-height);
		height: var(--rf-field-height);
		border-radius: var(--rf-radius-input);
	}
	.color-swatch input {
		position: absolute;
		inset: 0;
		z-index: 1;
		width: 100%;
		height: 100%;
		margin: 0;
		padding: 0;
		border: 0;
		opacity: 0;
		cursor: pointer;
	}
	.color-swatch input:focus {
		outline: 0;
	}
	.color-swatch-face {
		display: block;
		box-sizing: border-box;
		width: 100%;
		height: 100%;
		border: var(--rf-border-width) solid var(--rf-input-border);
		border-radius: inherit;
		pointer-events: none;
	}
	.color-swatch:focus-within {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: -1px;
	}

	:global(.markdown-body h1),
	:global(.markdown-body h2),
	:global(.markdown-body h3) {
		font-weight: 600;
		margin-top: 0.75rem;
		margin-bottom: 0.5rem;
	}

	:global(.markdown-body p) {
		margin: 0.5rem 0;
	}

	:global(.markdown-body blockquote) {
		margin: 0.5rem 0;
		padding: 0.5rem 0.75rem;
		border-left: 3px solid var(--rf-primary);
		border-radius: var(--rf-radius-control);
		background: var(--rf-surface);
		color: var(--rf-secondary);
	}

	:global(.markdown-body blockquote p) {
		margin: 0.25rem 0;
	}

	:global(.markdown-body blockquote p:first-child) {
		margin-top: 0;
	}

	:global(.markdown-body blockquote p:last-child) {
		margin-bottom: 0;
	}

	:global(.markdown-body img) {
		max-width: 100%;
		height: auto;
		border-radius: 0.375rem;
		display: block;
		margin: 0.5rem 0;
	}

	:global(.markdown-body pre) {
		border-radius: 0.375rem;
		padding: 0.75rem;
		background: rgb(15 23 42);
		color: rgb(248 250 252);
		overflow: auto;
	}

	:global(.markdown-body code) {
		font-size: var(--rf-size-meta);
	}

	:global(.markdown-body ul),
	:global(.markdown-body ol) {
		margin: 0.5rem 0;
		padding-left: 1.25rem;
	}

	:global(.markdown-body .comment-mention) {
		color: rgb(37 99 235);
		font-weight: 600;
	}
</style>
