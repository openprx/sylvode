<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import {
		governanceExtApi,
		type ProposalChain,
		type TimelineEvent
	} from '#lib/api/governance-ext.js';
	import { directoryName, usableName } from '#lib/people/display.js';
	import { isMissingResult } from '#lib/utils/api-helpers.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import { toast } from '#lib/stores/toast.js';

	const proposalId = $derived(page.params.id || '');
	const meId = $derived($authStore.user?.id || '');
	const meName = $derived($authStore.user?.name || '');

	let loading = $state(true);
	let loadFailure = $state<'missing' | 'failed' | null>(null);
	let loadFailureMessage = $state('');
	let data = $state<ProposalChain | null>(null);
	let events = $state<TimelineEvent[]>([]);
	let membersById = $state<Record<string, WorkspaceMember>>({});

	const pageTitle = $derived.by(() => {
		if (data?.proposal.title) {
			return $t('pageTitle.proposalChainWithTitle', { values: { title: data.proposal.title } });
		}
		return $t('pageTitle.proposalChain');
	});

	onMount(() => {
		void init();
	});

	async function init() {
		const projects = await projectOptionsStore.ensureLoaded();
		void loadMembers(projects.map((p) => p.workspace_id));
		await load();
	}

	async function loadMembers(workspaceIds: string[]) {
		const uniqueIds = Array.from(new Set(workspaceIds.filter(Boolean)));
		if (uniqueIds.length === 0) return;
		const results = await Promise.all(uniqueIds.map((wsId) => membersApi.list(wsId)));
		const next: Record<string, WorkspaceMember> = {};
		for (const res of results) {
			if (res.code !== 0 || !res.data) continue;
			for (const member of res.data.items ?? []) {
				if (member.user_id) next[member.user_id] = member;
			}
		}
		membersById = next;
	}

	async function load() {
		loading = true;
		loadFailure = null;
		const [chainRes, timelineRes] = await Promise.all([
			governanceExtApi.getProposalChain(proposalId),
			governanceExtApi.getProposalTimeline(proposalId)
		]);
		if (chainRes.code !== 0 || !chainRes.data) {
			loadFailureMessage = describeResult(chainRes, get(t)('governanceExt.loadFailed'));
			loadFailure = isMissingResult(chainRes) ? 'missing' : 'failed';
			if (loadFailure === 'missing') toast.error(loadFailureMessage);
			data = null;
			events = [];
			loading = false;
			return;
		}

		data = chainRes.data;
		events =
			timelineRes.code === 0 && timelineRes.data
				? timelineRes.data.events
				: [...chainRes.data.timeline].sort(
						(a, b) => +new Date(a.timestamp) - +new Date(b.timestamp)
					);
		loading = false;
	}

	function resolveVoterName(voterId: string): string {
		if (voterId && voterId === meId && meName) return meName;
		const member = voterId ? membersById[voterId] : undefined;
		if (member) return directoryName(member, get(t));
		return get(t)('governanceUi.chain.voterFallback');
	}

	function resolveActorName(actor?: string): string {
		if (!actor) return get(t)('governanceUi.chain.actorFallback');
		const direct = usableName(actor);
		if (direct) return direct;
		if (actor === meId && meName) return meName;
		const member = membersById[actor];
		if (member) return directoryName(member, get(t));
		return get(t)('governanceUi.chain.actorFallback');
	}

	function statusLabel(status: string): string {
		const key = `governance.status.${status}`;
		const translated = get(t)(key);
		return translated === key ? status : translated;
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
</script>

<svelte:head>
	<title>{pageTitle}</title>
</svelte:head>

<div class="mx-auto max-w-6xl space-y-4">
	<div class="rounded-card border border-line bg-raised p-5">
		<h1 class="text-page font-semibold text-fg">
			{$t('governanceExt.chainTitle')}
		</h1>
		<p class="mt-1 text-support text-fg-muted">{$t('governanceExt.chainSubtitle')}</p>
	</div>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-support text-fg-muted">
			{$t('common.loading')}
		</div>
	{:else if loadFailure === 'missing'}
		<StateBlock
			kind="notFound"
			place={$t('governance.place')}
			action={{ run: () => goto(resolve('/(app)/proposals')) }}
		/>
	{:else if loadFailure === 'failed'}
		<StateBlock
			kind="loadFailed"
			message={loadFailureMessage}
			action={{ run: () => void load() }}
		/>
	{:else if data}
		<div class="rounded-card border border-line bg-raised p-5">
			<div class="mb-4 flex items-center justify-between gap-3">
				<div>
					<h2 class="text-subhead font-semibold text-fg">
						{data.proposal.title}
					</h2>
					<p class="mt-1 text-meta text-fg-muted">
						{statusLabel(data.proposal.status)} · {new Date(
							data.proposal.created_at
						).toLocaleString()}
					</p>
				</div>
				<a
					href={resolve('/(app)/proposals/[id]', { id: data.proposal.id })}
					class="rounded-control border border-fg bg-raised px-3 py-2 text-meta hover:bg-surface"
				>
					{$t('governanceExt.backToProposal')}
				</a>
			</div>

			{#if data.issues.length === 0}
				<p class="mb-3 rounded-control border border-line bg-surface p-3 text-meta text-fg-muted">
					{$t('governanceUi.chain.noLinkedIssuesNotice')}
				</p>
			{/if}

			<div class="flex flex-wrap items-center gap-2 text-meta">
				<div class="rounded border border-line bg-surface px-3 py-2 text-fg">
					{statusLabel(data.proposal.status)}
				</div>
				<span class="text-fg-muted">→</span>
				<div class="rounded border border-line bg-surface px-3 py-2 text-fg">
					{$t('governanceExt.graphIssueCount', { values: { count: data.issues.length } })}
				</div>
				<span class="text-fg-muted">→</span>
				<div class="rounded border border-line bg-warning-soft px-3 py-2 text-warning">
					{data.decision
						? $t('governanceExt.graphDecision', {
								values: { result: decisionResultLabel(data.decision.result) }
							})
						: $t('governanceExt.graphNoDecision')}
				</div>
				<span class="text-fg-muted">→</span>
				<div class="rounded border border-line bg-surface px-3 py-2 text-fg">
					{data.impact_review
						? $t('governanceExt.graphReview', {
								values: { status: reviewStatusLabel(data.impact_review.status) }
							})
						: $t('governanceExt.graphNoReview')}
				</div>
			</div>
		</div>

		<div class="grid grid-cols-1 gap-4 lg:grid-cols-3">
			<div class="space-y-4 lg:col-span-2">
				<div class="rounded-card border border-line bg-raised p-5">
					<h3 class="mb-3 text-support font-semibold text-fg">
						{$t('governanceExt.timeline')}
					</h3>
					<div class="space-y-2">
						{#if events.length === 0}
							<p class="text-support text-fg-muted">{$t('common.noData')}</p>
						{:else}
							{#each events as event, index (index)}
								<div class="flex items-start gap-2 rounded-control border border-line p-3">
									<span
										class={`shrink-0 rounded px-2 py-0.5 text-meta ${eventTone(event.event_type)}`}
										>{eventTypeLabel(event.event_type)}</span
									>
									<div class="min-w-0 flex-1 text-meta">
										<p class="text-fg">{event.description}</p>
										<p class="mt-1 text-fg-muted">
											{new Date(event.timestamp).toLocaleString()} · {resolveActorName(event.actor)}
										</p>
									</div>
								</div>
							{/each}
						{/if}
					</div>
				</div>
			</div>

			<div class="space-y-4">
				<div class="rounded-card border border-line bg-raised p-4">
					<h3 class="mb-2 text-support font-semibold text-fg">
						{$t('governanceExt.votes')}
					</h3>
					<p class="text-meta text-fg-muted">
						{$t('governanceExt.voteCount', { values: { count: data.votes.length } })}
					</p>
					<div class="mt-2 max-h-72 space-y-2 overflow-auto">
						{#each data.votes as vote, index (index)}
							<div class="rounded border border-line px-2 py-1.5 text-meta">
								<div class="flex items-center justify-between gap-2">
									<span class="font-medium text-fg">{resolveVoterName(vote.voter_id)}</span>
									<span class="rounded bg-surface px-1.5 py-0.5 text-fg"
										>{voteChoiceLabel(vote.choice)}</span
									>
								</div>
								<p class="mt-0.5 text-fg-muted">{new Date(vote.voted_at).toLocaleString()}</p>
							</div>
						{/each}
					</div>
				</div>

				<div class="rounded-card border border-line bg-raised p-4">
					<h3 class="mb-2 text-support font-semibold text-fg">
						{$t('governanceExt.feedbackProposals')}
					</h3>
					{#if data.feedback_proposals.length === 0}
						<p class="text-meta text-fg-muted">{$t('common.noData')}</p>
					{:else}
						<div class="space-y-2">
							{#each data.feedback_proposals as feedback (feedback.proposal_id)}
								<a
									href={resolve('/(app)/proposals/[id]', { id: feedback.proposal_id })}
									class="block rounded border border-line px-2 py-1.5 text-meta hover:bg-surface"
								>
									<p class="font-medium text-fg">{feedback.title}</p>
									<p class="text-fg-muted">{linkTypeLabel(feedback.link_type)}</p>
								</a>
							{/each}
						</div>
					{/if}
				</div>
			</div>
		</div>
	{/if}
</div>
