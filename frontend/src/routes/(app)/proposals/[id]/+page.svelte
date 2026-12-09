<svelte:options runes />

<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount, tick } from 'svelte';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { Plus } from '@lucide/svelte';
	import { authStore } from '#lib/stores/auth.js';
	import { apiClient } from '#lib/api/client.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { projectsApi } from '#lib/api/projects.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import {
		proposalsApi,
		type Proposal,
		type ProposalComment,
		type ProposalIssueLink,
		type ProposalStatus,
		type ProposalType,
		type VoteChoice,
		type ProposalIssueSearchResult
	} from '#lib/api/proposals.js';
	import {
		impactReviewsApi,
		type ImpactReviewDetail,
		type ReviewRating,
		type ReviewStatus
	} from '#lib/api/impact-reviews.js';
	import {
		governanceExtApi,
		type ProposalChain,
		type TimelineEvent
	} from '#lib/api/governance-ext.js';
	import { toast } from '#lib/stores/toast.js';
	import { isMissingResult } from '#lib/utils/api-helpers.js';
	import ExerciseVetoPanel from '#lib/governance/ExerciseVetoPanel.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Tabs from '#lib/ui/tabs/Tabs.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { renderMarkdown } from '#lib/utils/markdown.js';
	import {
		uploadUrl,
		isAllowedUploadMime,
		MAX_UPLOAD_SIZE_BYTES,
		mediaMarkdown,
		UPLOAD_ACCEPT_ATTR
	} from '#lib/utils/upload.js';
	import {
		directoryName,
		personLabel,
		someoneText,
		usableName,
		type Person
	} from '#lib/people/display.js';
	import {
		highlightMentions,
		insertMentionText,
		mentionTrigger,
		pickedIds,
		withPicked,
		type PickedMention
	} from '#lib/people/mentions.js';

	type MentionCandidate = {
		id: string;
		name: string;
		avatar?: string;
	};

	type DetailTab = 'overview' | 'discussion' | 'review' | 'chain';
	type GoalStatus = 'achieved' | 'partial' | 'in_progress' | 'not_achieved';
	interface GoalRow {
		id: string;
		goal: string;
		status: GoalStatus;
		note: string;
	}

	const proposalId = $derived(page.params.id || '');

	let activeTab = $state<DetailTab>('overview');
	let loading = $state(true);
	/** Why the proposal did not load: gone or hidden (`missing`) or a failed request (`failed`). */
	let loadFailure = $state<'missing' | 'failed' | null>(null);
	let loadFailureMessage = $state('');
	let proposal = $state<Proposal | null>(null);
	let decisionId = $state('');
	let tally = $state({ yes: 0, no: 0, abstain: 0 });
	let myVoteChoice = $state<VoteChoice | null>(null);
	let comments = $state<ProposalComment[]>([]);
	let links = $state<ProposalIssueLink[]>([]);
	let projectIdByKey = $state<Record<string, string>>({});
	let newComment = $state('');
	let newCommentMode = $state<'edit' | 'preview'>('edit');
	let voteReason = $state('');
	let issueSearch = $state('');
	let issueResults = $state<ProposalIssueSearchResult[]>([]);
	let searchingIssues = $state(false);
	let nowTs = $state(Date.now());

	let impactReviewDetail = $state<ImpactReviewDetail | null>(null);
	let loadingImpactReview = $state(false);
	let impactRating = $state<ReviewRating | ''>('');
	let impactStatus = $state<ReviewStatus>('collecting');
	let impactAchievements = $state('');
	let impactLessons = $state('');
	let goalRows = $state<GoalRow[]>([]);
	let impactGoalAchievementsText = $state('[]');
	let impactSaving = $state(false);
	let goalSeq = 0;

	let chainData = $state<ProposalChain | null>(null);
	let chainEvents = $state<TimelineEvent[]>([]);
	let loadingChain = $state(false);

	let commentTextareaEl = $state<HTMLTextAreaElement | null>(null);
	let showMentionDropdown = $state(false);
	let mentionFilter = $state('');
	let mentionAnchorIndex = $state<number | null>(null);
	// People picked from the `@` picker; typed `@Name` needs no pick (the server resolves it).
	let pickedMentions = $state<PickedMention[]>([]);
	let uploadingCommentImage = $state(false);
	let workspaceMembers = $state<WorkspaceMember[]>([]);

	const meId = $derived($authStore.user?.id || '');
	const meName = $derived($authStore.user?.name || '');
	const isAuthor = $derived(Boolean(proposal && meId && proposal.author_id === meId));

	const detailTabs = $derived([
		{ value: 'overview' as const, label: $t('governanceUi.tabs.overview') },
		{
			value: 'discussion' as const,
			label: $t('governanceUi.tabs.discussion', { values: { count: comments.length } })
		},
		{ value: 'review' as const, label: $t('governanceUi.tabs.impactReview') },
		{ value: 'chain' as const, label: $t('governanceUi.tabs.chain') }
	]);

	const proposalPageTitle = $derived.by(() => {
		if (proposal?.title?.trim()) {
			return $t('pageTitle.proposalDetail', { values: { title: proposal.title.trim() } });
		}
		return $t('pageTitle.proposalDetailFallback');
	});

	onMount(() => {
		void loadAll();
		const timer = window.setInterval(() => {
			nowTs = Date.now();
		}, 1000);
		return () => window.clearInterval(timer);
	});

	async function loadWorkspaceContext(workspaceId?: string) {
		if (workspaceId) {
			const [membersRes, projectsRes] = await Promise.all([
				membersApi.list(workspaceId),
				projectsApi.list(workspaceId, { page: 1, per_page: 100 })
			]);
			if (membersRes.code === 0 && membersRes.data?.items) {
				workspaceMembers = membersRes.data.items;
			}
			if (projectsRes.code === 0 && projectsRes.data?.items) {
				const map: Record<string, string> = {};
				for (const proj of projectsRes.data.items) {
					if (proj.key) map[proj.key.toUpperCase()] = proj.id;
				}
				projectIdByKey = map;
			}
			return;
		}

		const options = await projectOptionsStore.ensureLoaded();
		const uniqueWsIds = Array.from(new Set(options.map((p) => p.workspace_id).filter(Boolean)));
		if (uniqueWsIds.length === 0) return;
		const memberResults = await Promise.all(uniqueWsIds.map((wsId) => membersApi.list(wsId)));
		const merged: Record<string, WorkspaceMember> = {};
		for (const res of memberResults) {
			if (res.code !== 0 || !res.data?.items) continue;
			for (const member of res.data.items) {
				if (member.user_id) merged[member.user_id] = member;
			}
		}
		workspaceMembers = Object.values(merged);
	}

	async function loadAll() {
		if (!proposalId) {
			goto(resolve('/(app)/proposals'));
			return;
		}
		loading = true;
		loadFailure = null;
		const [detailRes, commentsRes, linksRes, votesRes] = await Promise.all([
			proposalsApi.get(proposalId),
			proposalsApi.listComments(proposalId),
			proposalsApi.listIssues(proposalId),
			proposalsApi.listVotes(proposalId)
		]);

		if (detailRes.code !== 0 || !detailRes.data) {
			loadFailureMessage = detailRes.message || get(t)('governance.notFound');
			loadFailure = isMissingResult(detailRes) ? 'missing' : 'failed';
			if (loadFailure === 'missing') toast.error(loadFailureMessage);
			proposal = null;
			loading = false;
			return;
		}

		proposal = detailRes.data.proposal;
		decisionId = detailRes.data.decision_id || '';
		tally = detailRes.data.tally;
		comments = commentsRes.data?.items ?? [];
		links = linksRes.data?.items ?? [];

		if (votesRes.code === 0 && votesRes.data && Array.isArray(votesRes.data.items) && meId) {
			const mine = (votesRes.data.items as Array<{ voter_id?: string; choice?: string }>).find(
				(item) => item.voter_id === meId
			);
			if (mine?.choice === 'yes' || mine?.choice === 'no' || mine?.choice === 'abstain') {
				myVoteChoice = mine.choice;
			}
		}

		await Promise.all([
			loadWorkspaceContext(proposal.workspace_id),
			loadImpactReview(),
			loadChain()
		]);
		loading = false;
	}

	async function loadChain() {
		if (!proposalId) return;
		loadingChain = true;
		const [chainRes, timelineRes] = await Promise.all([
			governanceExtApi.getProposalChain(proposalId),
			governanceExtApi.getProposalTimeline(proposalId)
		]);
		loadingChain = false;
		if (chainRes.code !== 0 || !chainRes.data) {
			chainData = null;
			chainEvents = [];
			return;
		}
		chainData = chainRes.data;
		if (meId) {
			const mine = chainRes.data.votes.find((item) => item.voter_id === meId);
			if (mine?.choice === 'yes' || mine?.choice === 'no' || mine?.choice === 'abstain') {
				myVoteChoice = mine.choice;
			}
		}
		chainEvents =
			timelineRes.code === 0 && timelineRes.data
				? timelineRes.data.events
				: [...chainRes.data.timeline].sort(
						(a, b) => +new Date(a.timestamp) - +new Date(b.timestamp)
					);
	}

	function parseGoalRows(raw: unknown): GoalRow[] {
		if (!Array.isArray(raw)) return [];
		return raw.map((entry) => {
			goalSeq += 1;
			if (typeof entry === 'string') {
				return { id: `goal-${goalSeq}`, goal: entry, status: 'in_progress', note: '' };
			}
			const obj = (entry && typeof entry === 'object' ? entry : {}) as Record<string, unknown>;
			const goal = String(obj.goal ?? obj.title ?? obj.name ?? '');
			const rawStatus = String(obj.status ?? '');
			let status: GoalStatus = 'in_progress';
			if (
				rawStatus === 'achieved' ||
				rawStatus === 'partial' ||
				rawStatus === 'in_progress' ||
				rawStatus === 'not_achieved'
			) {
				status = rawStatus;
			} else if (typeof obj.achieved === 'boolean') {
				status = obj.achieved ? 'achieved' : 'not_achieved';
			}
			const note = String(obj.note ?? obj.notes ?? obj.description ?? '');
			return { id: `goal-${goalSeq}`, goal, status, note };
		});
	}

	function serializeGoalRows(rows: GoalRow[]): Array<Record<string, unknown>> {
		return rows
			.filter((row) => row.goal.trim() || row.note.trim())
			.map((row) => ({
				goal: row.goal.trim(),
				status: row.status,
				achieved: row.status === 'achieved',
				note: row.note.trim() || undefined
			}));
	}

	function syncJsonFromGoalRows() {
		impactGoalAchievementsText = JSON.stringify(serializeGoalRows(goalRows), null, 2);
	}

	function addGoalRow() {
		goalSeq += 1;
		goalRows = [...goalRows, { id: `goal-${goalSeq}`, goal: '', status: 'in_progress', note: '' }];
		syncJsonFromGoalRows();
	}

	function removeGoalRow(id: string) {
		goalRows = goalRows.filter((row) => row.id !== id);
		syncJsonFromGoalRows();
	}

	function applyRawGoalsJson() {
		try {
			const parsed = JSON.parse(impactGoalAchievementsText || '[]');
			if (!Array.isArray(parsed)) {
				toast.error(get(t)('impactReview.goalAchievementsInvalid'));
				return;
			}
			goalRows = parseGoalRows(parsed);
			toast.success(get(t)('governanceUi.review.goals.rawJsonApplied'));
		} catch {
			toast.error(get(t)('impactReview.goalAchievementsInvalid'));
		}
	}

	function syncImpactForm() {
		impactRating = impactReviewDetail?.review.rating || '';
		impactStatus = impactReviewDetail?.review.status || 'collecting';
		impactAchievements = impactReviewDetail?.review.achievements || '';
		impactLessons = impactReviewDetail?.review.lessons || '';
		goalRows = parseGoalRows(impactReviewDetail?.review.goal_achievements);
		impactGoalAchievementsText = JSON.stringify(
			impactReviewDetail?.review.goal_achievements || [],
			null,
			2
		);
	}

	async function loadImpactReview() {
		if (!proposalId) {
			impactReviewDetail = null;
			return;
		}
		loadingImpactReview = true;
		const res = await impactReviewsApi.getByProposal(proposalId);
		loadingImpactReview = false;
		if (res.code === 0 && res.data) {
			impactReviewDetail = res.data;
			syncImpactForm();
			return;
		}
		impactReviewDetail = null;
	}

	// Who an author is: the person a comment carries, the signed-in user, a workspace member, else
	// the neutral text. Never an id.
	function authorNameOf(authorId: string): string {
		const translate = get(t);
		if (authorId && authorId === meId && meName) {
			return meName;
		}
		const commentAuthor = comments.find((comment) => comment.author?.id === authorId)?.author;
		if (commentAuthor) {
			return personLabel(commentAuthor, translate);
		}
		const member = workspaceMembers.find((item) => item.user_id === authorId);
		return member ? directoryName(member, translate) : someoneText(translate);
	}

	function resolveActorName(actor?: string): string {
		if (!actor) return get(t)('governanceUi.chain.actorFallback');
		const direct = usableName(actor);
		if (direct) return direct;
		return authorNameOf(actor);
	}

	const proposalAuthorName = $derived.by(() => {
		if (!proposal) {
			return '';
		}
		return authorNameOf(proposal.author_id);
	});

	const mentionCandidates = $derived.by<MentionCandidate[]>(() => {
		return workspaceMembers
			.filter((member) => Boolean(member.user_id) && member.user_id !== meId)
			.map((member) => ({
				id: member.user_id,
				name: directoryName(member, get(t))
			}))
			.slice(0, 20);
	});

	const filteredMentionCandidates = $derived.by(() => {
		const keyword = mentionFilter.trim().toLowerCase();
		return mentionCandidates
			.filter((member) => !keyword || member.name.toLowerCase().includes(keyword))
			.slice(0, 8);
	});

	function handleNewCommentInput(event: Event) {
		const textarea = event.target as HTMLTextAreaElement;
		commentTextareaEl = textarea;
		const mentionState = mentionTrigger(textarea.value, textarea.selectionStart ?? 0);
		mentionAnchorIndex = mentionState.start;
		mentionFilter = mentionState.filter;
		showMentionDropdown = mentionState.start !== null;
	}

	async function selectMention(member: MentionCandidate) {
		if (!commentTextareaEl) {
			return;
		}
		const cursorPos = commentTextareaEl.selectionStart ?? newComment.length;
		const inserted = insertMentionText(newComment, mentionAnchorIndex, cursorPos, member.name);
		newComment = inserted.text;
		pickedMentions = withPicked(pickedMentions, { id: member.id, text: member.name });
		const nextCursorPos = inserted.cursor;
		await tick();
		commentTextareaEl?.focus();
		commentTextareaEl?.setSelectionRange(nextCursorPos, nextCursorPos);
		showMentionDropdown = false;
		mentionFilter = '';
		mentionAnchorIndex = null;
	}

	function appendCommentImage(url: string, mimeType: string): void {
		const markdown = mediaMarkdown(url, mimeType);
		if (!commentTextareaEl) {
			const suffix = newComment.trim().length > 0 ? '\n\n' : '';
			newComment = `${newComment}${suffix}${markdown}`;
			return;
		}

		const current = newComment;
		const start = commentTextareaEl.selectionStart ?? current.length;
		const end = commentTextareaEl.selectionEnd ?? start;
		newComment = `${current.slice(0, start)}${markdown}${current.slice(end)}`;

		void tick().then(() => {
			if (!commentTextareaEl) {
				return;
			}
			const cursor = start + markdown.length;
			commentTextareaEl.selectionStart = cursor;
			commentTextareaEl.selectionEnd = cursor;
			commentTextareaEl.focus();
		});
	}

	async function uploadCommentImage(file: File): Promise<void> {
		if (!proposal?.workspace_id) {
			toast.error(get(t)('toast.uploadFail'));
			return;
		}
		if (!isAllowedUploadMime(file.type)) {
			toast.error(get(t)('toast.uploadTypeFail'));
			return;
		}
		if (file.size > MAX_UPLOAD_SIZE_BYTES) {
			toast.error(get(t)('toast.uploadSizeFail'));
			return;
		}

		uploadingCommentImage = true;
		const formData = new FormData();
		formData.append('file', file);
		const headers = new Headers();
		const token = apiClient.getToken();
		if (token) {
			headers.set('Authorization', `Bearer ${token}`);
		}

		try {
			const response = await fetch(uploadUrl(proposal.workspace_id), {
				method: 'POST',
				headers,
				body: formData
			});
			const result = (await response.json()) as {
				code?: number;
				message?: string;
				data?: { url?: string };
			};

			if (result.code === 0 && result.data?.url) {
				appendCommentImage(result.data.url, file.type);
				toast.success(get(t)('toast.uploadSuccess'));
			} else {
				toast.error(describeResult(result, get(t)('toast.uploadFail')));
			}
		} catch {
			toast.error(get(t)('toast.uploadNetworkFail'));
		} finally {
			uploadingCommentImage = false;
		}
	}

	function handleCommentPaste(event: ClipboardEvent): void {
		const items = event.clipboardData?.items;
		if (!items) {
			return;
		}
		for (const item of items) {
			if (!isAllowedUploadMime(item.type)) {
				continue;
			}
			const file = item.getAsFile();
			if (!file) {
				return;
			}
			event.preventDefault();
			void uploadCommentImage(file);
			return;
		}
	}

	async function handleCommentImageSelect(event: Event): Promise<void> {
		const input = event.target as HTMLInputElement;
		const file = input.files?.[0];
		if (!file) {
			return;
		}
		await uploadCommentImage(file);
		input.value = '';
	}

	function commentAuthorName(comment: ProposalComment): string {
		return comment.author ? personLabel(comment.author, get(t)) : authorNameOf(comment.author_id);
	}

	function commentAvatarText(comment: ProposalComment): string {
		const name = commentAuthorName(comment);
		return name.charAt(0).toUpperCase() || '?';
	}

	function commentTypeLabel(commentType: string): string {
		const key = `governanceUi.detail.commentTypes.${commentType}`;
		const translated = get(t)(key);
		return translated === key ? commentType : translated;
	}

	function issueStateLabel(state: string): string {
		const normalized = state.trim().toLowerCase().replace(/\s+/g, '_');
		const key = `governanceUi.detail.issueStates.${normalized}`;
		const translated = get(t)(key);
		return translated === key ? state : translated;
	}

	function linkedIssueProjectId(link: ProposalIssueLink): string | null {
		if (!proposal?.workspace_id) return null;
		const dashIdx = link.identifier.lastIndexOf('-');
		if (dashIdx <= 0) return null;
		const prefix = link.identifier.slice(0, dashIdx).toUpperCase();
		return projectIdByKey[prefix] || null;
	}

	// Highlights only the people the saved comment mentions; a plain `@word` stays plain.
	function renderCommentContent(comment: ProposalComment): string {
		return highlightMentions(renderMarkdown(comment.content), comment.mentions, get(t));
	}

	// The preview of the comment being written: the people picked so far count as mentioned.
	function renderPendingContent(text: string): string {
		const pending: Person[] = pickedMentions.map((item) => ({
			id: item.id,
			name: item.text,
			is_bot: false,
			state: 'active'
		}));
		return highlightMentions(renderMarkdown(text), pending, get(t));
	}

	async function actSubmit() {
		if (!proposal) return;
		const res = await proposalsApi.submit(proposal.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.submitFailed')));
			return;
		}
		toast.success(get(t)('governance.discussionSubmitted'));
		await loadAll();
	}

	async function actStartVoting() {
		if (!proposal) return;
		const res = await proposalsApi.startVoting(proposal.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.startVotingFailed')));
			return;
		}
		toast.success(get(t)('governance.votingStarted'));
		await loadAll();
	}

	async function actArchive() {
		if (!proposal) return;
		const res = await proposalsApi.archive(proposal.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.archiveFailed')));
			return;
		}
		toast.success(get(t)('governance.archived'));
		await loadAll();
	}

	async function actDeleteDraft() {
		if (!proposal) return;
		const yes = await confirmAction({
			tone: 'destructive',
			title: get(t)('governance.draftDeleteTitle'),
			body: get(t)('governance.draftDeleteBody'),
			confirmLabel: get(t)('governance.draftDeleteAction')
		});
		if (!yes) return;
		const res = await proposalsApi.delete(proposal.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.deleteFailed')));
			return;
		}
		toast.success(get(t)('governance.draftDeleted'));
		goto(resolve('/(app)/proposals'));
	}

	async function vote(choice: VoteChoice) {
		if (!proposal) return;
		const res = await proposalsApi.vote(proposal.id, choice, voteReason || undefined);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.voteFailed')));
			return;
		}
		myVoteChoice = choice;
		toast.success(get(t)('governance.voteSuccess'));
		voteReason = '';
		await loadAll();
	}

	async function withdrawVote() {
		if (!proposal) return;
		const res = await proposalsApi.withdrawVote(proposal.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.withdrawVoteFailed')));
			return;
		}
		myVoteChoice = null;
		toast.success(get(t)('governance.voteWithdrawn'));
		await loadAll();
	}

	async function addComment() {
		if (!proposal || !newComment.trim()) return;
		const mentionIds = pickedIds(newComment, pickedMentions);
		const res = await proposalsApi.comment(
			proposal.id,
			newComment.trim(),
			'general',
			mentionIds.length > 0 ? mentionIds : undefined
		);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.commentAddFailed')));
			return;
		}
		newComment = '';
		pickedMentions = [];
		showMentionDropdown = false;
		mentionFilter = '';
		mentionAnchorIndex = null;
		toast.success(get(t)('governance.commentAdded'));
		await loadAll();
	}

	async function searchIssues() {
		const q = issueSearch.trim();
		if (!q) {
			issueResults = [];
			return;
		}
		searchingIssues = true;
		const res = await proposalsApi.searchIssues(q);
		searchingIssues = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('governance.issueSearchFailed')));
			return;
		}
		issueResults = res.data;
	}

	async function linkIssue(issueId: string) {
		if (!proposal) return;
		const res = await proposalsApi.linkIssue(proposal.id, issueId);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('governance.issueLinkFailed')));
			return;
		}
		toast.success(get(t)('governance.issueLinkSuccess'));
		issueResults = [];
		issueSearch = '';
		await loadAll();
	}

	function statusTone(status: string): string {
		switch (status) {
			case 'voting':
				return 'bg-warning-soft text-warning';
			case 'rejected':
			case 'vetoed':
				return 'bg-danger-soft text-danger';
			default:
				return 'bg-surface text-fg';
		}
	}

	function statusLabel(status: string): string {
		const key = `governance.status.${status}`;
		const translated = get(t)(key);
		return translated === key ? status : translated;
	}

	function typeLabel(type: ProposalType): string {
		return get(t)(`governance.type.${type}`);
	}

	function decisionResultLabel(result: string): string {
		const key = `governanceUi.chain.decisionResult.${result}`;
		const translated = get(t)(key);
		return translated === key ? result : translated;
	}

	function reviewStatusLabel(status: string): string {
		const key = `impactReview.status.${status}`;
		const translated = get(t)(key);
		return translated === key ? status : translated;
	}

	function eventTypeLabel(eventType: string): string {
		const key = `governanceUi.chain.eventType.${eventType}`;
		const translated = get(t)(key);
		return translated === key ? eventType : translated;
	}

	function voteChoiceLabel(choice: string): string {
		const key = `governance.voteChoice.${choice}`;
		const translated = get(t)(key);
		return translated === key ? choice : translated;
	}

	function linkTypeLabel(linkType: string): string {
		const key = `governanceUi.chain.linkType.${linkType}`;
		const translated = get(t)(key);
		return translated === key ? linkType : translated;
	}

	function eventTone(eventType: string): string {
		if (eventType.includes('decision_rejected') || eventType.includes('decision_vetoed'))
			return 'bg-danger-soft text-danger';
		if (eventType.includes('vote')) return 'bg-warning-soft text-warning';
		return 'bg-surface text-fg';
	}

	function discussionHours(cycle: Proposal['cycle_template']): number {
		switch (cycle) {
			case 'rapid':
				return 1;
			case 'standard':
				return 72;
			case 'critical':
				return 168;
			default:
				return 24;
		}
	}

	function getDeadline(value: Proposal): { label: string; at?: string } {
		if (value.status === 'voting') {
			return { label: get(t)('governance.votingDeadlineLabel'), at: value.voting_ended_at };
		}
		if (value.status === 'open' && value.submitted_at) {
			const base = new Date(value.submitted_at).getTime();
			if (Number.isFinite(base)) {
				return {
					label: get(t)('governance.discussionDeadlineLabel'),
					at: new Date(base + discussionHours(value.cycle_template) * 3600 * 1000).toISOString()
				};
			}
		}
		return { label: '', at: undefined };
	}

	function countdownText(target?: string): string {
		if (!target) return '-';
		const end = new Date(target).getTime();
		if (!Number.isFinite(end)) return '-';
		const diff = end - nowTs;
		if (diff <= 0) return get(t)('governance.countdown.ended');
		const totalSeconds = Math.floor(diff / 1000);
		const days = Math.floor(totalSeconds / 86400);
		const hours = Math.floor((totalSeconds % 86400) / 3600);
		const minutes = Math.floor((totalSeconds % 3600) / 60);
		const chunks: string[] = [];
		if (days > 0) chunks.push(get(t)('governanceUi.countdown.days', { values: { value: days } }));
		if (hours > 0 || days > 0)
			chunks.push(get(t)('governanceUi.countdown.hours', { values: { value: hours } }));
		chunks.push(get(t)('governanceUi.countdown.minutes', { values: { value: minutes } }));
		return get(t)('governance.countdown.remaining', { values: { time: chunks.join(' ') } });
	}

	const progressStages = ['draft', 'open', 'voting', 'final'] as const;

	function stageIndex(status: ProposalStatus): number {
		switch (status) {
			case 'draft':
				return 0;
			case 'open':
				return 1;
			case 'voting':
				return 2;
			default:
				return 3;
		}
	}

	function stageLabel(stage: (typeof progressStages)[number], status: ProposalStatus): string {
		if (stage === 'final') {
			switch (status) {
				case 'approved':
					return get(t)('governance.progress.approved');
				case 'rejected':
					return get(t)('governance.progress.rejected');
				case 'vetoed':
					return get(t)('governance.status.vetoed');
				case 'archived':
					return get(t)('governance.status.archived');
				default:
					return get(t)('governanceUi.detail.finalOutcome');
			}
		}
		return get(t)(`governance.progress.${stage}`);
	}

	async function createImpactReview() {
		if (!proposal) return;
		const res = await impactReviewsApi.createForProposal(proposal.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('impactReview.createFailed')));
			return;
		}
		toast.success(get(t)('impactReview.createSuccess'));
		await loadImpactReview();
	}

	async function saveImpactReview() {
		if (!proposal || !impactReviewDetail) return;
		syncJsonFromGoalRows();
		const parsedGoalAchievements = serializeGoalRows(goalRows);

		impactSaving = true;
		const res = await impactReviewsApi.updateByProposal(proposal.id, {
			status: impactStatus,
			rating: impactRating || undefined,
			goal_achievements: parsedGoalAchievements,
			achievements: impactAchievements.trim() || undefined,
			lessons: impactLessons.trim() || undefined
		});
		impactSaving = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('impactReview.updateFailed')));
			return;
		}
		impactReviewDetail = res.data;
		syncImpactForm();
		toast.success(get(t)('impactReview.updateSuccess'));
	}
</script>

<svelte:head>
	<title>{proposalPageTitle}</title>
</svelte:head>

{#if loading}
	<div
		class="mx-auto max-w-6xl rounded-card border border-line bg-raised p-8 text-center text-fg-muted"
	>
		{$t('governance.loading')}
	</div>
{:else if loadFailure === 'missing'}
	<div class="mx-auto max-w-6xl">
		<StateBlock
			kind="notFound"
			place={$t('governance.place')}
			action={{ run: () => goto(resolve('/(app)/proposals')) }}
			data-testid="proposal-detail-not-found"
		/>
	</div>
{:else if loadFailure === 'failed'}
	<div class="mx-auto max-w-6xl">
		<StateBlock
			kind="loadFailed"
			message={loadFailureMessage}
			action={{ run: () => void loadAll() }}
			data-testid="proposal-detail-load-failed"
		/>
	</div>
{:else if proposal}
	<div class="mx-auto grid max-w-6xl grid-cols-1 gap-4 lg:grid-cols-3">
		<div class="space-y-4 lg:col-span-2">
			<div class="rounded-card border border-line bg-raised p-5">
				<div class="mb-3 flex items-start justify-between gap-3">
					<h1 class="text-page font-semibold text-fg">{proposal.title}</h1>
					<span
						class={`shrink-0 rounded px-2 py-1 text-meta font-medium ${statusTone(proposal.status)}`}
						>{statusLabel(proposal.status)}</span
					>
				</div>
				<div class="mb-4 text-support text-fg-muted">
					{typeLabel(proposal.proposal_type)} · {proposalAuthorName} · {new Date(
						proposal.created_at
					).toLocaleString()}
				</div>

				<div class="mb-4 space-y-3">
					<div class="grid grid-cols-4 gap-2">
						{#each progressStages as stage, idx (idx)}
							<div class="space-y-1">
								<div
									class={`h-1.5 rounded ${idx <= stageIndex(proposal.status) ? 'bg-primary' : 'bg-surface'}`}
								></div>
								<p
									class={`text-meta ${idx === stageIndex(proposal.status) ? 'font-medium text-fg' : 'text-fg-muted'}`}
								>
									{stageLabel(stage, proposal.status)}
								</p>
							</div>
						{/each}
					</div>
					{#if getDeadline(proposal).at}
						<div class="text-meta text-fg-muted">
							<p>{getDeadline(proposal).label}: {countdownText(getDeadline(proposal).at)}</p>
							<p>
								{$t('governance.deadlineAtLabel')}: {new Date(
									getDeadline(proposal).at ?? ''
								).toLocaleString()}
							</p>
						</div>
					{/if}
				</div>

				<Tabs tabs={detailTabs} bind:value={activeTab} label={$t('governanceUi.tabs.label')}>
					{#snippet children(tab)}
						{@const current = proposal}
						{#if current}
							{#if tab === 'overview'}
								<div class="prose prose-slate max-w-none">
									<!-- eslint-disable-next-line svelte/no-at-html-tags -- renderMarkdown escapes its input before it builds markup (tests/markdown-sanitize.test.ts) -->
									{@html renderMarkdown(current.content)}
								</div>
							{:else if tab === 'discussion'}
								<div class="space-y-3">
									{#if comments.length === 0}
										<p class="text-support text-fg-muted">{$t('governance.noComments')}</p>
									{:else}
										{#each comments as comment (comment.id)}
											<div class="rounded-control border border-line p-3">
												<div class="mb-2 flex items-start gap-3">
													{#if comment.author_avatar}
														<img
															src={comment.author_avatar}
															alt={commentAuthorName(comment)}
															class="h-8 w-8 rounded-full object-cover"
														/>
													{:else}
														<div
															class="flex h-8 w-8 items-center justify-center rounded-full bg-surface text-meta font-semibold text-fg"
														>
															{commentAvatarText(comment)}
														</div>
													{/if}
													<div class="flex flex-wrap items-center gap-2 text-meta text-fg-muted">
														<span class="font-medium text-fg">{commentAuthorName(comment)}</span>
														<span class="rounded bg-surface px-2 py-0.5 text-fg-muted">
															{commentTypeLabel(comment.comment_type)}
														</span>
														<span>{new Date(comment.created_at).toLocaleString()}</span>
													</div>
												</div>
												<div class="prose prose-sm max-w-none markdown-body text-support text-fg">
													<!-- eslint-disable-next-line svelte/no-at-html-tags -- renderMarkdown escapes its input before it builds markup (tests/markdown-sanitize.test.ts) -->
													{@html renderCommentContent(comment)}
												</div>
											</div>
										{/each}
									{/if}
								</div>

								<div class="relative mt-4 space-y-2 border-t border-line pt-4">
									{#if showMentionDropdown && filteredMentionCandidates.length > 0}
										<div
											class="absolute bottom-full left-0 z-20 mb-1 max-h-48 w-64 overflow-y-auto rounded-float border border-line bg-overlay shadow-overlay"
										>
											{#each filteredMentionCandidates as member (member.id)}
												<button
													type="button"
													class="w-full px-3 py-2 text-left text-label hover:bg-surface"
													onclick={() => selectMention(member)}
												>
													{member.name}
												</button>
											{/each}
										</div>
									{/if}

									<div
										class="mb-1 inline-flex rounded-control border border-line bg-surface p-0.5 text-meta"
									>
										<button
											type="button"
											class={`rounded px-2 py-1 ${
												newCommentMode === 'edit'
													? 'bg-raised font-medium text-fg'
													: 'text-fg-muted hover:text-fg'
											}`}
											onclick={() => (newCommentMode = 'edit')}>{$t('issue.editMode')}</button
										>
										<button
											type="button"
											class={`rounded px-2 py-1 ${
												newCommentMode === 'preview'
													? 'bg-raised font-medium text-fg'
													: 'text-fg-muted hover:text-fg'
											}`}
											onclick={() => (newCommentMode = 'preview')}>{$t('issue.previewMode')}</button
										>
									</div>
									{#if newCommentMode === 'edit'}
										<textarea
											bind:value={newComment}
											bind:this={commentTextareaEl}
											rows="4"
											placeholder={$t('governance.commentPlaceholder')}
											class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
											oninput={handleNewCommentInput}
											onpaste={handleCommentPaste}></textarea>
									{:else}
										<div class="min-h-24 rounded-control border border-line bg-surface px-3 py-2">
											{#if newComment.trim()}
												<div class="prose prose-sm max-w-none markdown-body text-support text-fg">
													<!-- eslint-disable-next-line svelte/no-at-html-tags -- renderMarkdown escapes its input before it builds markup (tests/markdown-sanitize.test.ts) -->
													{@html renderPendingContent(newComment)}
												</div>
											{:else}
												<p class="text-support text-fg-muted">{$t('issue.noDescriptionPreview')}</p>
											{/if}
										</div>
									{/if}
									<div class="flex items-center justify-between">
										<label
											class="inline-flex cursor-pointer items-center gap-1 text-support text-fg underline"
										>
											<span
												>{uploadingCommentImage
													? $t('issue.uploading')
													: $t('issue.uploadImage')}</span
											>
											<input
												type="file"
												accept={UPLOAD_ACCEPT_ATTR}
												class="hidden"
												onchange={handleCommentImageSelect}
												disabled={uploadingCommentImage}
											/>
										</label>
										<button
											type="button"
											onclick={addComment}
											class="rounded-control rf-filled bg-primary px-3 py-2 text-label text-on-primary"
											disabled={!newComment.trim()}
										>
											{$t('governance.commentSubmit')}
										</button>
									</div>
								</div>
							{:else if tab === 'review'}
								<div class="mb-3 flex items-center justify-between gap-3">
									<h2 class="text-subhead font-semibold text-fg">
										{$t('impactReview.title')}
									</h2>
									<a
										href={resolve('/(app)/proposals/[id]/review', { id: current.id })}
										class="text-meta text-fg underline"
									>
										{$t('governanceUi.detail.viewFullReview')}
									</a>
								</div>
								{#if loadingImpactReview}
									<p class="text-support text-fg-muted">{$t('common.loading')}</p>
								{:else if !impactReviewDetail}
									<p class="text-support text-fg-muted">{$t('impactReview.notCreated')}</p>
									{#if current.status === 'approved'}
										<button
											type="button"
											onclick={createImpactReview}
											class="mt-3 rounded-control rf-filled bg-primary px-3 py-2 text-label text-on-primary"
										>
											{$t('impactReview.create')}
										</button>
									{/if}
								{:else}
									<div class="mb-4 grid grid-cols-1 gap-2 text-meta text-fg-muted md:grid-cols-3">
										<p>
											{$t('impactReview.scheduledAt')}: {impactReviewDetail.review.scheduled_at
												? new Date(impactReviewDetail.review.scheduled_at).toLocaleString()
												: '-'}
										</p>
										<p>
											{$t('impactReview.conductedAt')}: {impactReviewDetail.review.conducted_at
												? new Date(impactReviewDetail.review.conducted_at).toLocaleString()
												: '-'}
										</p>
										<p>
											{$t('impactReview.trustApplied')}: {impactReviewDetail.review
												.trust_score_applied
												? $t('impactReview.yes')
												: $t('impactReview.no')}
										</p>
									</div>
									<div class="space-y-4">
										<div class="grid grid-cols-1 gap-3 md:grid-cols-2">
											<div>
												<label
													for="proposal-impact-status"
													class="mb-1 block text-support text-fg-muted">{$t('common.status')}</label
												>
												<select
													id="proposal-impact-status"
													bind:value={impactStatus}
													class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
												>
													<option value="pending">{$t('impactReview.status.pending')}</option>
													<option value="collecting">{$t('impactReview.status.collecting')}</option>
													<option value="completed">{$t('impactReview.status.completed')}</option>
													<option value="skipped">{$t('impactReview.status.skipped')}</option>
												</select>
											</div>
											<div>
												<label
													for="proposal-impact-rating"
													class="mb-1 block text-support text-fg-muted"
													>{$t('impactReview.rating')}</label
												>
												<select
													id="proposal-impact-rating"
													bind:value={impactRating}
													class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
												>
													<option value="">{$t('governanceUi.review.ratingUnselected')}</option>
													<option value="S">{$t('governanceUi.review.ratings.S')}</option>
													<option value="A">{$t('governanceUi.review.ratings.A')}</option>
													<option value="B">{$t('governanceUi.review.ratings.B')}</option>
													<option value="C">{$t('governanceUi.review.ratings.C')}</option>
													<option value="F">{$t('governanceUi.review.ratings.F')}</option>
												</select>
											</div>
										</div>

										<div class="space-y-2">
											<div class="flex items-center justify-between gap-2">
												<span class="text-support font-medium text-fg">
													{$t('impactReview.goalAchievements')}
												</span>
												<button
													type="button"
													onclick={addGoalRow}
													class="inline-flex items-center gap-1 rounded-control border border-line bg-surface px-2.5 py-1 text-meta text-fg hover:bg-raised"
												>
													<Plus class="h-3.5 w-3.5" aria-hidden="true" />
													{$t('governanceUi.review.goals.add')}
												</button>
											</div>
											{#if goalRows.length === 0}
												<p
													class="rounded-control border border-line bg-surface p-3 text-meta text-fg-muted"
												>
													{$t('governanceUi.review.goals.empty')}
												</p>
											{:else}
												<div class="space-y-2">
													{#each goalRows as row (row.id)}
														<div
															class="grid grid-cols-1 gap-2 rounded-control border border-line bg-surface p-2.5 md:grid-cols-12"
														>
															<input
																type="text"
																bind:value={row.goal}
																oninput={syncJsonFromGoalRows}
																placeholder={$t('governanceUi.review.goals.namePlaceholder')}
																class="rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg md:col-span-4"
															/>
															<select
																bind:value={row.status}
																onchange={syncJsonFromGoalRows}
																class="rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg md:col-span-3"
															>
																<option value="achieved"
																	>{$t('governanceUi.review.goals.status.achieved')}</option
																>
																<option value="partial"
																	>{$t('governanceUi.review.goals.status.partial')}</option
																>
																<option value="in_progress"
																	>{$t('governanceUi.review.goals.status.in_progress')}</option
																>
																<option value="not_achieved"
																	>{$t('governanceUi.review.goals.status.not_achieved')}</option
																>
															</select>
															<input
																type="text"
																bind:value={row.note}
																oninput={syncJsonFromGoalRows}
																placeholder={$t('governanceUi.review.goals.notePlaceholder')}
																class="rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg md:col-span-4"
															/>
															<button
																type="button"
																onclick={() => removeGoalRow(row.id)}
																aria-label={$t('governanceUi.review.goals.remove')}
																class="rounded-control border border-line bg-raised px-2 py-1.5 text-meta text-danger hover:bg-danger-soft md:col-span-1"
															>
																✕
															</button>
														</div>
													{/each}
												</div>
											{/if}
											<details class="rounded-control border border-line bg-surface p-2.5">
												<summary class="cursor-pointer text-meta text-fg-muted">
													{$t('governanceUi.review.goals.rawJsonSummary')}
												</summary>
												<p class="mt-2 text-meta text-fg-muted">
													{$t('governanceUi.review.goals.rawJsonHint')}
												</p>
												<textarea
													bind:value={impactGoalAchievementsText}
													rows="4"
													class="mt-2 w-full rounded-control border border-input bg-field px-3 py-2 font-mono text-meta"
												></textarea>
												<div class="mt-2 flex justify-end">
													<button
														type="button"
														onclick={applyRawGoalsJson}
														class="rounded-control border border-line bg-raised px-2.5 py-1 text-meta text-fg hover:bg-surface"
													>
														{$t('governanceUi.review.goals.applyRawJson')}
													</button>
												</div>
											</details>
										</div>

										<div>
											<label
												for="proposal-impact-achievements"
												class="mb-1 block text-support text-fg-muted"
												>{$t('impactReview.achievements')}</label
											>
											<textarea
												id="proposal-impact-achievements"
												bind:value={impactAchievements}
												rows="3"
												class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
											></textarea>
										</div>
										<div>
											<label
												for="proposal-impact-lessons"
												class="mb-1 block text-support text-fg-muted"
												>{$t('impactReview.lessons')}</label
											>
											<textarea
												id="proposal-impact-lessons"
												bind:value={impactLessons}
												rows="3"
												class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
											></textarea>
										</div>
										<div class="flex justify-end">
											<button
												type="button"
												onclick={saveImpactReview}
												class="rounded-control rf-filled bg-primary px-3 py-2 text-label text-on-primary"
												disabled={impactSaving}
											>
												{impactSaving ? $t('common.saving') : $t('common.save')}
											</button>
										</div>
									</div>
								{/if}
							{:else if tab === 'chain'}
								<div class="mb-3 flex items-center justify-between gap-3">
									<h2 class="text-subhead font-semibold text-fg">
										{$t('governanceExt.chainTitle')}
									</h2>
									<a
										href={resolve('/(app)/proposals/[id]/chain', { id: current.id })}
										class="text-meta text-fg underline"
									>
										{$t('governanceUi.detail.viewFullChain')}
									</a>
								</div>
								{#if loadingChain}
									<p class="text-support text-fg-muted">{$t('common.loading')}</p>
								{:else if !chainData}
									<p class="text-support text-fg-muted">{$t('common.noData')}</p>
								{:else}
									<div class="space-y-4">
										{#if chainData.issues.length === 0}
											<p
												class="rounded-control border border-line bg-surface p-3 text-meta text-fg-muted"
											>
												{$t('governanceUi.chain.noLinkedIssuesNotice')}
											</p>
										{/if}
										<div class="flex flex-wrap items-center gap-2 text-meta">
											<div class="rounded border border-line bg-surface px-3 py-1.5 text-fg">
												{statusLabel(chainData.proposal.status)}
											</div>
											<span class="text-fg-muted">→</span>
											<div class="rounded border border-line bg-surface px-3 py-1.5 text-fg">
												{$t('governanceExt.graphIssueCount', {
													values: { count: chainData.issues.length }
												})}
											</div>
											<span class="text-fg-muted">→</span>
											<div
												class="rounded border border-line bg-warning-soft px-3 py-1.5 text-warning"
											>
												{chainData.decision
													? $t('governanceExt.graphDecision', {
															values: { result: decisionResultLabel(chainData.decision.result) }
														})
													: $t('governanceExt.graphNoDecision')}
											</div>
											<span class="text-fg-muted">→</span>
											<div class="rounded border border-line bg-surface px-3 py-1.5 text-fg">
												{chainData.impact_review
													? $t('governanceExt.graphReview', {
															values: { status: reviewStatusLabel(chainData.impact_review.status) }
														})
													: $t('governanceExt.graphNoReview')}
											</div>
										</div>

										<div>
											<h3 class="mb-2 text-support font-semibold text-fg">
												{$t('governanceExt.timeline')}
											</h3>
											{#if chainEvents.length === 0}
												<p class="text-meta text-fg-muted">{$t('common.noData')}</p>
											{:else}
												<div class="space-y-2">
													{#each chainEvents as event, index (index)}
														<div
															class="flex items-start gap-2 rounded-control border border-line p-2.5"
														>
															<span
																class={`shrink-0 rounded px-2 py-0.5 text-meta ${eventTone(event.event_type)}`}
																>{eventTypeLabel(event.event_type)}</span
															>
															<div class="min-w-0 flex-1 text-meta">
																<p class="text-fg">{event.description}</p>
																<p class="mt-0.5 text-fg-muted">
																	{new Date(event.timestamp).toLocaleString()} · {resolveActorName(
																		event.actor
																	)}
																</p>
															</div>
														</div>
													{/each}
												</div>
											{/if}
										</div>

										{#if chainData.votes.length > 0}
											<div>
												<h3 class="mb-2 text-support font-semibold text-fg">
													{$t('governanceExt.votes')} ({chainData.votes.length})
												</h3>
												<div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
													{#each chainData.votes as item, index (index)}
														<div
															class="rounded-control border border-line bg-surface px-3 py-2 text-meta"
														>
															<div class="flex items-center justify-between gap-2">
																<span class="font-medium text-fg"
																	>{authorNameOf(item.voter_id)}</span
																>
																<span class="rounded bg-raised px-2 py-0.5 text-fg"
																	>{voteChoiceLabel(item.choice)}</span
																>
															</div>
															<p class="mt-1 text-fg-muted">
																{new Date(item.voted_at).toLocaleString()}
															</p>
														</div>
													{/each}
												</div>
											</div>
										{/if}

										{#if chainData.feedback_proposals.length > 0}
											<div>
												<h3 class="mb-2 text-support font-semibold text-fg">
													{$t('governanceExt.feedbackProposals')}
												</h3>
												<div class="space-y-2">
													{#each chainData.feedback_proposals as feedback (feedback.proposal_id)}
														<a
															href={resolve('/(app)/proposals/[id]', { id: feedback.proposal_id })}
															class="block rounded-control border border-line px-3 py-2 text-meta hover:bg-surface"
														>
															<p class="font-medium text-fg">{feedback.title}</p>
															<p class="text-fg-muted">{linkTypeLabel(feedback.link_type)}</p>
														</a>
													{/each}
												</div>
											</div>
										{/if}
									</div>
								{/if}
							{/if}
						{/if}
					{/snippet}
				</Tabs>
			</div>
		</div>

		<div class="space-y-4">
			<div class="rounded-card border border-line bg-raised p-4">
				<h3 class="mb-3 text-support font-semibold text-fg">
					{$t('governance.actions')}
				</h3>
				<div class="space-y-2">
					{#if proposal.status === 'draft' && isAuthor}
						<a
							href={resolve('/(app)/proposals/[id]/edit', { id: proposal.id })}
							class="block w-full rounded-control border border-fg bg-raised px-3 py-2 text-center text-label hover:bg-surface"
							>{$t('governance.editDraft')}</a
						>
						<button
							type="button"
							onclick={actDeleteDraft}
							class="w-full rounded-control bg-danger-soft px-3 py-2 text-label text-danger"
							>{$t('governance.deleteDraft')}</button
						>
						<button
							type="button"
							onclick={actSubmit}
							class="w-full rounded-control rf-filled bg-primary px-3 py-2 text-label text-on-primary"
							>{$t('governance.submitDiscussion')}</button
						>
					{/if}
					{#if proposal.status === 'open' && isAuthor}
						<button
							type="button"
							onclick={actStartVoting}
							class="w-full rounded-control rf-filled bg-primary px-3 py-2 text-label text-on-primary"
							>{$t('governance.startVoting')}</button
						>
					{/if}
					{#if proposal.status === 'voting'}
						<p class="text-meta text-fg-muted">{$t('governance.votingInProgress')}</p>
					{/if}
					{#if (proposal.status === 'approved' || proposal.status === 'rejected' || proposal.status === 'vetoed') && isAuthor}
						<button
							type="button"
							onclick={actArchive}
							class="w-full rounded-control rf-filled bg-primary px-3 py-2 text-label text-on-primary"
							>{$t('governance.archiveAction')}</button
						>
					{/if}
					{#if proposal.status === 'archived'}
						<p class="text-meta text-fg-muted">{$t('governance.archivedStatus')}</p>
					{/if}
					<ExerciseVetoPanel
						proposalId={proposal.id}
						status={proposal.status}
						domains={proposal.domains ?? []}
						userId={meId}
					/>
				</div>
			</div>

			<div class="rounded-card border border-line bg-raised p-4">
				<div class="mb-2 flex items-center justify-between gap-2">
					<h3 class="text-support font-semibold text-fg">
						{$t('governance.voting')}
					</h3>
					{#if myVoteChoice}
						<span class="rounded bg-surface px-2 py-0.5 text-meta font-medium text-fg">
							{$t('governanceUi.detail.myVote', {
								values: { choice: voteChoiceLabel(myVoteChoice) }
							})}
						</span>
					{/if}
				</div>
				<div class="mb-2 grid grid-cols-3 gap-2 text-meta">
					<div class="rounded bg-surface px-2 py-1 text-fg">
						{$t('governance.voteChoice.yes')}: {tally.yes}
					</div>
					<div class="rounded bg-danger-soft px-2 py-1 text-danger">
						{$t('governance.voteChoice.no')}: {tally.no}
					</div>
					<div class="rounded bg-surface px-2 py-1 text-fg">
						{$t('governance.voteChoice.abstain')}: {tally.abstain}
					</div>
				</div>
				{#if proposal.status === 'voting'}
					<textarea
						bind:value={voteReason}
						rows="2"
						placeholder={$t('governance.voteReasonPlaceholder')}
						class="mb-2 w-full rounded-control border border-input bg-field px-2 py-1 text-label"
					></textarea>
					<div class="grid grid-cols-3 gap-2">
						<button
							type="button"
							onclick={() => vote('yes')}
							class={`rounded px-2 py-2 text-meta ${
								myVoteChoice === 'yes'
									? 'bg-success-soft font-semibold text-success ring-1 ring-fg'
									: 'bg-success-soft text-success hover:bg-selected'
							}`}>{$t('governance.voteButton.yes')}</button
						>
						<button
							type="button"
							onclick={() => vote('no')}
							class={`rounded px-2 py-2 text-meta ${
								myVoteChoice === 'no'
									? 'bg-danger-soft font-semibold text-danger ring-1 ring-fg'
									: 'bg-danger-soft text-danger'
							}`}>{$t('governance.voteButton.no')}</button
						>
						<button
							type="button"
							onclick={() => vote('abstain')}
							class={`rounded px-2 py-2 text-meta ${
								myVoteChoice === 'abstain'
									? 'bg-surface font-semibold text-fg ring-1 ring-fg'
									: 'bg-surface text-fg'
							}`}>{$t('governance.voteButton.abstain')}</button
						>
					</div>
					{#if myVoteChoice !== null}
						<button
							type="button"
							onclick={withdrawVote}
							class="mt-2 w-full rounded border border-fg bg-raised px-2 py-2 text-meta text-fg hover:bg-surface"
							>{$t('governance.withdrawVote')}</button
						>
					{/if}
				{:else}
					<p class="text-meta text-fg-muted">{$t('governance.votingOnlyHint')}</p>
				{/if}
			</div>

			<div class="rounded-card border border-line bg-raised p-4">
				<h3 class="mb-2 text-support font-semibold text-fg">
					{$t('governance.issueLinks')}
				</h3>
				<div class="space-y-2">
					{#if links.length === 0}
						<p class="text-meta text-fg-muted">{$t('governance.noIssueLinks')}</p>
					{:else}
						{#each links as link (link.issue_id)}
							{@const issueProjectId = linkedIssueProjectId(link)}
							{#if issueProjectId && proposal.workspace_id}
								<a
									href={resolve(
										'/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]',
										{
											workspaceId: proposal.workspace_id,
											projectId: issueProjectId,
											issueId: link.issue_id
										}
									)}
									class="flex items-center justify-between gap-2 rounded-control border border-line px-2.5 py-1.5 text-meta hover:bg-surface"
								>
									<span class="min-w-0 truncate text-fg">
										{link.identifier} · {link.issue_title}
									</span>
									<span class="shrink-0 rounded bg-surface px-1.5 py-0.5 text-meta text-fg-muted">
										{issueStateLabel(link.issue_state)}
									</span>
								</a>
							{:else}
								<div
									class="flex items-center justify-between gap-2 rounded-control border border-line px-2.5 py-1.5 text-meta"
								>
									<span class="min-w-0 truncate text-fg">
										{link.identifier} · {link.issue_title}
									</span>
									<span class="shrink-0 rounded bg-surface px-1.5 py-0.5 text-meta text-fg-muted">
										{issueStateLabel(link.issue_state)}
									</span>
								</div>
							{/if}
						{/each}
					{/if}
				</div>
				{#if proposal.status === 'approved' && isAuthor}
					<div class="mt-2 space-y-2">
						<div class="flex gap-2">
							<input
								bind:value={issueSearch}
								onkeydown={(e) => e.key === 'Enter' && searchIssues()}
								placeholder={$t('governance.searchIssuePlaceholder')}
								class="w-full rounded-control border border-input bg-field px-2 py-1 text-meta"
							/>
							<button
								type="button"
								onclick={searchIssues}
								class="shrink-0 rounded-control border border-input bg-surface px-3 py-1 text-meta font-medium text-fg hover:bg-selected"
								>{$t('common.search')}</button
							>
						</div>
						{#if searchingIssues}
							<p class="text-meta text-fg-muted">{$t('governance.searchingIssues')}</p>
						{:else if issueResults.length > 0}
							<div class="space-y-1">
								{#each issueResults as issue (issue.id)}
									<div
										class="flex items-center justify-between rounded border border-line px-2 py-1 text-meta"
									>
										<span class="truncate pr-2">{issue.title} · {issueStateLabel(issue.state)}</span
										>
										<button
											type="button"
											onclick={() => linkIssue(issue.id)}
											class="shrink-0 rounded border border-input bg-surface px-2 py-1 font-medium text-fg hover:bg-selected"
											>{$t('governance.select')}</button
										>
									</div>
								{/each}
							</div>
						{/if}
					</div>
				{/if}
			</div>

			<div class="rounded-card border border-line bg-raised p-4">
				<h3 class="mb-2 text-support font-semibold text-fg">
					{$t('governance.decisions.title')}
				</h3>
				{#if decisionId}
					<p class="text-meta font-medium text-fg">
						{$t('governanceUi.detail.decisionRecorded')}
					</p>
				{:else}
					<p class="text-meta text-fg-muted">{$t('governance.decisions.none')}</p>
				{/if}
				<div class="mt-3 flex flex-wrap gap-2">
					<button
						type="button"
						onclick={() => (activeTab = 'review')}
						class="inline-flex rounded-control border border-line bg-surface px-3 py-1.5 text-meta text-fg hover:bg-raised"
					>
						{$t('impactReview.title')}
					</button>
					<button
						type="button"
						onclick={() => (activeTab = 'chain')}
						class="inline-flex rounded-control border border-line bg-surface px-3 py-1.5 text-meta text-fg hover:bg-raised"
					>
						{$t('governanceExt.viewChain')}
					</button>
					<a
						href={resolve('/(app)/proposals/[id]/veto', { id: proposal.id })}
						class="inline-flex rounded-control border border-line bg-surface px-3 py-1.5 text-meta text-fg hover:bg-raised"
					>
						{$t('vetoDetail.title')}
					</a>
				</div>
			</div>
		</div>
	</div>
{/if}

<style>
	:global(.markdown-body img) {
		max-width: 100%;
		height: auto;
		border-radius: 0.5rem;
	}

	:global(.markdown-body .comment-mention) {
		color: var(--rf-text);
		text-decoration: underline;
		font-weight: 600;
	}
</style>
