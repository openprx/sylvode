<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { Plus } from '@lucide/svelte';
	import { proposalsApi, type Proposal } from '#lib/api/proposals.js';
	import {
		impactReviewsApi,
		type ImpactReviewDetail,
		type ReviewRating,
		type ReviewStatus
	} from '#lib/api/impact-reviews.js';
	import { toast } from '#lib/stores/toast.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import { isMissingResult } from '#lib/utils/api-helpers.js';

	type GoalStatus = 'achieved' | 'partial' | 'in_progress' | 'not_achieved';
	interface GoalRow {
		id: string;
		goal: string;
		status: GoalStatus;
		note: string;
	}

	const proposalId = $derived(page.params.id || '');

	let loading = $state(true);
	let loadFailure = $state<'missing' | 'failed' | null>(null);
	let loadFailureMessage = $state('');
	let proposal = $state<Proposal | null>(null);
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

	const pageTitle = $derived.by(() => {
		if (proposal?.title?.trim()) {
			return $t('pageTitle.proposalImpactReviewWithTitle', {
				values: { title: proposal.title.trim() }
			});
		}
		return $t('pageTitle.proposalImpactReview');
	});

	onMount(() => {
		void init();
	});

	async function init() {
		loading = true;
		loadFailure = null;
		if (!proposalId) {
			loading = false;
			return;
		}

		const proposalRes = await proposalsApi.get(proposalId);
		if (proposalRes.code !== 0 || !proposalRes.data) {
			loadFailureMessage = proposalRes.message || get(t)('governance.notFound');
			loadFailure = isMissingResult(proposalRes) ? 'missing' : 'failed';
			if (loadFailure === 'missing') toast.error(loadFailureMessage);
			loading = false;
			return;
		}

		proposal = proposalRes.data.proposal;
		await loadImpactReview();
		loading = false;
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

	async function createImpactReview() {
		if (!proposalId) return;
		const res = await impactReviewsApi.createForProposal(proposalId);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('impactReview.createFailed')));
			return;
		}
		toast.success(get(t)('impactReview.createSuccess'));
		await loadImpactReview();
	}

	async function saveImpactReview() {
		if (!proposalId || !impactReviewDetail) return;
		syncJsonFromGoalRows();
		const parsedGoalAchievements = serializeGoalRows(goalRows);

		impactSaving = true;
		const res = await impactReviewsApi.updateByProposal(proposalId, {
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
	<title>{pageTitle}</title>
</svelte:head>

<div class="mx-auto max-w-4xl space-y-4">
	<div class="rounded-card border border-line bg-raised p-5">
		<div class="mb-2 flex items-center justify-between gap-3">
			<h1 class="text-page font-semibold text-fg">
				{$t('impactReview.title')}
			</h1>
			<a
				href={resolve('/(app)/proposals/[id]', { id: proposalId })}
				class="text-support text-fg underline">{$t('impactReview.backToProposal')}</a
			>
		</div>
		<p class="text-support text-fg-muted">{$t('impactReview.detailSubtitle')}</p>
	</div>

	<div class="rounded-card border border-line bg-raised p-5">
		{#if loading}
			<p class="text-support text-fg-muted">{$t('common.loading')}</p>
		{:else if loadFailure === 'failed'}
			<StateBlock
				kind="loadFailed"
				message={loadFailureMessage}
				action={{ run: () => void init() }}
				data-testid="proposal-review-load-failed"
			/>
		{:else if !proposal}
			<StateBlock
				kind="notFound"
				place={$t('governance.place')}
				action={{ run: () => goto(resolve('/(app)/proposals')) }}
				data-testid="proposal-review-not-found"
			/>
		{:else}
			<div class="mb-4 border-b border-line pb-3">
				<h2 class="text-subhead font-semibold text-fg">{proposal.title}</h2>
				<p class="mt-1 text-meta text-fg-muted">
					{$t(`governance.status.${proposal.status}`)} · {$t('governance.createdAtLabel')}: {new Date(
						proposal.created_at
					).toLocaleString()}
				</p>
			</div>

			{#if loadingImpactReview}
				<p class="text-support text-fg-muted">{$t('common.loading')}</p>
			{:else if !impactReviewDetail}
				<p class="text-support text-fg-muted">{$t('impactReview.notCreated')}</p>
				{#if proposal.status === 'approved'}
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
						{$t('impactReview.trustApplied')}: {impactReviewDetail.review.trust_score_applied
							? $t('impactReview.yes')
							: $t('impactReview.no')}
					</p>
				</div>
				<div class="space-y-4">
					<div class="grid grid-cols-1 gap-3 md:grid-cols-2">
						<div>
							<label for="proposal-review-status" class="mb-1 block text-support text-fg-muted"
								>{$t('common.status')}</label
							>
							<select
								id="proposal-review-status"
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
							<label for="proposal-review-rating" class="mb-1 block text-support text-fg-muted"
								>{$t('impactReview.rating')}</label
							>
							<select
								id="proposal-review-rating"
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
							<p class="rounded-control border border-line bg-surface p-3 text-meta text-fg-muted">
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
								id="proposal-review-goals"
								bind:value={impactGoalAchievementsText}
								rows="5"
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
						<label for="proposal-review-achievements" class="mb-1 block text-support text-fg-muted"
							>{$t('impactReview.achievements')}</label
						>
						<textarea
							id="proposal-review-achievements"
							bind:value={impactAchievements}
							rows="4"
							class="w-full rounded-control border border-input bg-field px-3 py-2 text-label"
						></textarea>
					</div>
					<div>
						<label for="proposal-review-lessons" class="mb-1 block text-support text-fg-muted"
							>{$t('impactReview.lessons')}</label
						>
						<textarea
							id="proposal-review-lessons"
							bind:value={impactLessons}
							rows="4"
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
		{/if}
	</div>
</div>
