<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { proposalsApi, type Proposal } from '#lib/api/proposals.js';
	import { vetoApi, type VetoEvent } from '#lib/api/veto.js';
	import { issuesApi } from '#lib/api/issues.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { directoryName, someoneText } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Button from '#lib/ui/button/Button.svelte';

	const proposalId = $derived(page.params.id || '');

	let loading = $state(false);
	let actionLoading = $state(false);
	let proposal = $state<Proposal | null>(null);
	let vetoEvent = $state<VetoEvent | null>(null);
	let vetoMissing = $state(false);
	let totalVetoers = $state(0);
	let projectId = $state('');
	let membersById = $state<Record<string, WorkspaceMember>>({});

	const meId = $derived($authStore.user?.id || '');
	const meName = $derived($authStore.user?.name || '');
	const isAuthor = $derived(Boolean(proposal && meId && proposal.author_id === meId));
	const canEditProposal = $derived(Boolean(isAuthor && proposal?.status === 'draft'));
	const canWithdrawVeto = $derived(
		Boolean(vetoEvent && meId === vetoEvent.vetoer_id && vetoEvent.status === 'active')
	);
	const hasEscalation = $derived(Boolean(vetoEvent?.escalation_started_at));
	const canEscalate = $derived(
		Boolean(isAuthor && vetoEvent?.status === 'active' && !hasEscalation)
	);
	const hasMyBallot = $derived(Boolean(vetoEvent?.escalation_votes.ballots[meId] !== undefined));
	const canVoteEscalation = $derived(
		Boolean(vetoEvent?.status === 'active' && hasEscalation && !hasMyBallot)
	);

	const escalationDeadlineText = $derived.by(() => {
		if (!vetoEvent?.escalation_started_at) {
			return '-';
		}
		const deadline = new Date(vetoEvent.escalation_started_at).getTime() + 48 * 3600 * 1000;
		return new Date(deadline).toLocaleString();
	});

	const requiredVotes = $derived(Math.ceil((totalVetoers * 2) / 3));

	onMount(() => {
		void loadAll();
	});

	function isNotFound(code: number): boolean {
		return code === 404;
	}

	async function loadAll() {
		loading = true;
		vetoMissing = false;
		const proposalRes = await proposalsApi.get(proposalId);
		if (proposalRes.code !== 0 || !proposalRes.data) {
			toast.error(describeResult(proposalRes, get(t)('vetoDetail.loadProposalFailed')));
			loading = false;
			return;
		}
		proposal = proposalRes.data.proposal;

		const vetoRes = await vetoApi.get(proposalId);
		if (isNotFound(vetoRes.code)) {
			vetoEvent = null;
			vetoMissing = true;
			loading = false;
			return;
		}
		if (vetoRes.code !== 0 || !vetoRes.data) {
			toast.error(describeResult(vetoRes, get(t)('vetoDetail.loadFailed')));
			loading = false;
			return;
		}
		vetoEvent = vetoRes.data;

		await Promise.all([resolveProjectId(), loadMembers(proposal.workspace_id)]);
		await loadVetoerCount();
		loading = false;
	}

	async function loadMembers(workspaceId?: string) {
		const workspaceIds = workspaceId
			? [workspaceId]
			: Array.from(
					new Set(
						(await projectOptionsStore.ensureLoaded()).map((p) => p.workspace_id).filter(Boolean)
					)
				);
		if (workspaceIds.length === 0) return;
		const results = await Promise.all(workspaceIds.map((wsId) => membersApi.list(wsId)));
		const next: Record<string, WorkspaceMember> = {};
		for (const res of results) {
			if (res.code !== 0 || !res.data) continue;
			for (const member of res.data.items ?? []) {
				if (member.user_id) next[member.user_id] = member;
			}
		}
		membersById = next;
	}

	function vetoerName(userId: string): string {
		if (userId && userId === meId && meName) return meName;
		const member = userId ? membersById[userId] : undefined;
		if (member) return directoryName(member, get(t));
		return someoneText(get(t));
	}

	async function resolveProjectId() {
		const queryProject = page.url.searchParams.get('project_id');
		if (queryProject) {
			projectId = queryProject;
			return;
		}
		const linksRes = await proposalsApi.listIssues(proposalId);
		const issueId = linksRes.data?.items?.[0]?.issue_id;
		if (!issueId) {
			return;
		}
		const issueRes = await issuesApi.get(issueId);
		if (issueRes.code === 0 && issueRes.data?.project_id) {
			projectId = issueRes.data.project_id;
		}
	}

	async function loadVetoerCount() {
		if (!vetoEvent?.domain) {
			totalVetoers = 0;
			return;
		}
		const res = await vetoApi.listVetoers({
			project_id: projectId || undefined,
			domain: vetoEvent.domain
		});
		if (isNotFound(res.code)) {
			totalVetoers = 0;
			return;
		}
		totalVetoers = res.code === 0 && res.data ? res.data.items.length : 0;
	}

	function statusTone(status: string): string {
		switch (status) {
			case 'active':
				return 'bg-warning-soft text-warning';
			case 'overturned':
				return 'bg-surface text-fg';
			case 'upheld':
				return 'bg-danger-soft text-danger';
			case 'withdrawn':
				return 'bg-surface text-fg';
			default:
				return 'bg-surface text-fg';
		}
	}

	function statusLabel(status: string): string {
		return get(t)(`trustCommon.vetoStatus.${status}`) || status;
	}

	async function startEscalation() {
		actionLoading = true;
		const res = await vetoApi.startEscalation(proposalId);
		actionLoading = false;
		if (isNotFound(res.code)) {
			vetoEvent = null;
			vetoMissing = true;
			return;
		}
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('vetoDetail.startEscalationFailed')));
			return;
		}
		vetoEvent = res.data;
		vetoMissing = false;
		toast.success(get(t)('vetoDetail.startEscalationSuccess'));
	}

	async function voteEscalation(overturn: boolean) {
		actionLoading = true;
		const res = await vetoApi.voteEscalation(proposalId, overturn);
		actionLoading = false;
		if (isNotFound(res.code)) {
			vetoEvent = null;
			vetoMissing = true;
			return;
		}
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('vetoDetail.voteEscalationFailed')));
			return;
		}
		vetoEvent = res.data;
		vetoMissing = false;
		toast.success(get(t)('vetoDetail.voteEscalationSuccess'));
	}

	async function withdrawVeto() {
		actionLoading = true;
		const res = await vetoApi.withdraw(proposalId);
		actionLoading = false;
		if (isNotFound(res.code)) {
			vetoEvent = null;
			vetoMissing = true;
			return;
		}
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('vetoDetail.withdrawFailed')));
			return;
		}
		vetoEvent = res.data;
		vetoMissing = false;
		toast.success(get(t)('vetoDetail.withdrawSuccess'));
	}
</script>

<svelte:head>
	<title>{$t('pageTitle.vetoDetail')}</title>
</svelte:head>

<div class="mx-auto max-w-5xl space-y-4">
	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
			{$t('common.loading')}
		</div>
	{:else if proposal && vetoMissing}
		<div class="rounded-card border border-line bg-raised px-6 py-14">
			<div class="mx-auto flex max-w-md flex-col items-center text-center">
				<div
					class="flex h-14 w-14 items-center justify-center rounded-full bg-surface text-fg-muted"
				>
					<svg
						class="h-7 w-7"
						viewBox="0 0 24 24"
						fill="none"
						stroke="currentColor"
						stroke-width="1.8"
						stroke-linecap="round"
						stroke-linejoin="round"
						aria-hidden="true"
					>
						<path d="M9 12h6"></path>
						<path d="M12 9v6"></path>

						<path
							d="M4 6.5A2.5 2.5 0 0 1 6.5 4h11A2.5 2.5 0 0 1 20 6.5v11a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 17.5v-11Z"
						></path>
					</svg>
				</div>
				<p class="mt-4 text-body font-medium text-fg">
					{$t('vetoDetail.empty')}
				</p>
				<p class="mt-1 text-support text-fg-muted">{$t('vetoDetail.emptyHint')}</p>
				<div class="mt-5">
					<Button
						variant="secondary"
						onclick={() => goto(resolve('/(app)/proposals/[id]', { id: proposalId }))}
						>{$t('vetoDetail.backToProposal')}</Button
					>
				</div>
			</div>
		</div>
	{:else if !proposal || !vetoEvent}
		<StateBlock
			kind="notFound"
			place={$t('governance.place')}
			action={{ run: () => goto(resolve('/(app)/proposals')) }}
			data-testid="veto-proposal-not-found"
		/>
	{:else}
		<div class="rounded-card border border-line bg-raised p-4">
			<div class="mb-3 flex flex-wrap items-center justify-between gap-2">
				<div>
					<h1 class="text-page font-semibold text-fg">
						{$t('vetoDetail.title')}
					</h1>
					<p class="text-support text-fg-muted">{proposal.title}</p>
				</div>
				<div class="flex flex-wrap items-center gap-2">
					<span class={`rounded px-2 py-1 text-meta font-medium ${statusTone(vetoEvent.status)}`}
						>{statusLabel(vetoEvent.status)}</span
					>
					<a
						href={resolve('/(app)/proposals/[id]', { id: proposalId })}
						class="inline-flex items-center rounded-control border border-line bg-surface px-3 py-1 text-meta font-medium text-fg hover:bg-selected"
					>
						{$t('vetoDetail.backToProposal')}
					</a>
				</div>
			</div>

			<div class="grid grid-cols-1 gap-3 text-support text-fg md:grid-cols-2">
				<div>
					<p>
						<span class="text-fg-muted">{$t('vetoDetail.vetoer')}:</span>
						{vetoerName(vetoEvent.vetoer_id)}
					</p>
					<p><span class="text-fg-muted">{$t('vetoDetail.domain')}:</span> {vetoEvent.domain}</p>
					<p>
						<span class="text-fg-muted">{$t('vetoDetail.createdAt')}:</span>
						{new Date(vetoEvent.created_at).toLocaleString()}
					</p>
				</div>
				<div>
					<p>
						<span class="text-fg-muted">{$t('vetoDetail.totalVetoers')}:</span>
						{totalVetoers || '-'}
					</p>
					<p>
						<span class="text-fg-muted">{$t('vetoDetail.requiredVotes')}:</span>
						{requiredVotes || '-'}
					</p>
					<p>
						<span class="text-fg-muted">{$t('vetoDetail.escalationDeadline')}:</span>
						{hasEscalation ? escalationDeadlineText : '-'}
					</p>
				</div>
			</div>

			<div class="mt-3 rounded border border-line bg-surface p-3 text-support text-fg">
				<div class="font-medium text-fg">{$t('vetoDetail.reason')}</div>
				<p class="mt-1 whitespace-pre-wrap">{vetoEvent.reason}</p>
			</div>
		</div>

		<div class="rounded-card border border-line bg-raised p-4">
			<h2 class="text-support font-semibold text-fg">
				{$t('vetoDetail.escalationTitle')}
			</h2>
			{#if hasEscalation}
				<div class="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-3">
					<div class="rounded border bg-success-soft p-3 text-support text-success">
						<div class="text-meta">{$t('vetoDetail.overturnVotes')}</div>
						<div class="mt-1 text-title font-semibold">{vetoEvent.escalation_votes.overturned}</div>
					</div>
					<div class="rounded border bg-danger-soft p-3 text-support text-danger">
						<div class="text-meta">{$t('vetoDetail.upholdVotes')}</div>
						<div class="mt-1 text-title font-semibold">{vetoEvent.escalation_votes.upheld}</div>
					</div>
					<div class="rounded border border-line bg-surface p-3 text-support text-fg">
						<div class="text-meta">{$t('vetoDetail.voteProgress')}</div>
						<div class="mt-1 text-title font-semibold">
							{Object.keys(vetoEvent.escalation_votes.ballots).length}/{totalVetoers || '-'}
						</div>
					</div>
				</div>

				{#if canVoteEscalation}
					<div class="mt-4 flex flex-wrap gap-2">
						<Button
							variant="danger-quiet"
							onclick={() => voteEscalation(false)}
							loading={actionLoading}>{$t('vetoDetail.voteUphold')}</Button
						>
						<Button variant="primary" onclick={() => voteEscalation(true)} loading={actionLoading}
							>{$t('vetoDetail.voteOverturn')}</Button
						>
					</div>
				{/if}
			{:else if canEscalate}
				<div class="mt-3 rounded border bg-warning-soft p-3 text-support text-warning">
					<p>{$t('vetoDetail.canEscalateHint')}</p>
					<div class="mt-2">
						<Button variant="primary" onclick={startEscalation} loading={actionLoading}
							>{$t('vetoDetail.startEscalation')}</Button
						>
					</div>
				</div>
			{:else}
				<div class="mt-3 text-support text-fg-muted">{$t('vetoDetail.noEscalationAction')}</div>
			{/if}
		</div>

		{#if canEditProposal || canWithdrawVeto}
			<div class="rounded-card border border-line bg-raised p-4">
				<h2 class="text-support font-semibold text-fg">
					{$t('vetoDetail.authorActions')}
				</h2>
				<div class="mt-3 flex flex-wrap gap-2">
					{#if canEditProposal}
						<Button
							variant="secondary"
							onclick={() => goto(resolve('/(app)/proposals/[id]/edit', { id: proposalId }))}
							>{$t('vetoDetail.editProposal')}</Button
						>
					{/if}
					{#if canWithdrawVeto}
						<Button variant="danger-quiet" onclick={withdrawVeto} loading={actionLoading}
							>{$t('vetoDetail.withdrawVeto')}</Button
						>
					{/if}
				</div>
			</div>
		{/if}
	{/if}
</div>
