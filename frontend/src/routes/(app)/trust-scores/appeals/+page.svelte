<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { vetoApi } from '#lib/api/veto.js';
	import { isAdminUser } from '#lib/utils/auth.js';
	import { trustApi, type Appeal, type AppealStatus } from '#lib/api/trust.js';
	import { directoryName } from '#lib/people/display.js';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import Input from '#lib/components/Input.svelte';
	import Textarea from '#lib/components/Textarea.svelte';

	let myVetoScopeKeys = $state<Set<string>>(new Set());
	let membersById = $state<Record<string, WorkspaceMember>>({});

	const isProjectAdmin = $derived(isAdminUser($authStore.user));
	const meId = $derived($authStore.user?.id || '');
	const meName = $derived($authStore.user?.name || '');

	let loading = $state(false);
	let saving = $state(false);
	let showCreate = $state(false);
	let statusFilter = $state<'all' | AppealStatus>('all');
	let mineOnly = $state(true);
	let items = $state<Appeal[]>([]);
	let reviewingId = $state<number | null>(null);
	let showReviewModal = $state(false);
	let reviewTarget = $state<Appeal | null>(null);

	let createForm = $state({
		log_id: '',
		reason: '',
		evidenceSummary: '',
		evidenceLink: '',
		useAdvancedJson: false,
		evidence: ''
	});

	let reviewForm = $state({
		status: 'accepted' as 'accepted' | 'rejected',
		review_note: ''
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

	function appellantName(appellantId: string): string {
		if (appellantId && appellantId === meId && meName) return meName;
		const member = appellantId ? membersById[appellantId] : undefined;
		if (member) return directoryName(member, get(t));
		return get(t)('governanceUi.appeals.appellantFallback');
	}

	async function load() {
		loading = true;
		await loadMyVetoScopes();
		const res = await trustApi.listAppeals({ status: statusFilter, mine: mineOnly });
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res, get(t)('appeals.loadFailed')));
			items = [];
			loading = false;
			return;
		}
		items = res.data.items;
		loading = false;
	}

	async function loadMyVetoScopes() {
		const currentUserId = $authStore.user?.id;
		if (!currentUserId) {
			myVetoScopeKeys = new Set();
			return;
		}

		const res = await vetoApi.listVetoers();
		if (res.code !== 0 || !res.data) {
			myVetoScopeKeys = new Set();
			return;
		}

		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection, not reactive state
		const next = new Set<string>();
		for (const row of res.data.items || []) {
			if (row.user_id === currentUserId && row.project_id && row.domain) {
				next.add(`${row.project_id}:${row.domain}`);
			}
		}
		myVetoScopeKeys = next;
	}

	function canReviewAppeal(item: Appeal): boolean {
		if (isProjectAdmin) {
			return true;
		}
		if (!item.project_id || !item.domain) {
			return false;
		}
		return myVetoScopeKeys.has(`${item.project_id}:${item.domain}`);
	}

	function statusTone(status: AppealStatus): string {
		switch (status) {
			case 'accepted':
				return 'bg-surface text-fg';
			case 'rejected':
				return 'bg-danger-soft text-danger';
			default:
				return 'bg-warning-soft text-warning';
		}
	}

	const createErrors = new FieldErrors<'log_id' | 'reason' | 'evidence'>();

	function openCreate() {
		createErrors.clear();
		showCreate = true;
	}

	async function createAppeal() {
		createErrors.clear();
		const logId = Number(createForm.log_id);
		if (!Number.isInteger(logId) || logId <= 0) {
			createErrors.set('log_id', get(t)('governanceUi.appeals.invalidLogId'));
		}
		if (!createForm.reason.trim()) {
			createErrors.set('reason', get(t)('governanceUi.appeals.reasonRequired'));
		}
		let evidence: unknown = undefined;
		if (createForm.useAdvancedJson) {
			if (createForm.evidence.trim()) {
				try {
					evidence = JSON.parse(createForm.evidence);
				} catch {
					createErrors.set('evidence', get(t)('appeals.invalidEvidence'));
				}
			}
		} else {
			const summary = createForm.evidenceSummary.trim();
			const link = createForm.evidenceLink.trim();
			if (summary || link) {
				evidence = {
					...(summary ? { summary } : {}),
					...(link ? { reference_url: link } : {})
				};
			}
		}
		if (createErrors.any) {
			void focusFirstInvalid();
			return;
		}

		saving = true;

		const res = await trustApi.createAppeal({
			log_id: logId,
			reason: createForm.reason.trim(),
			evidence
		});
		saving = false;
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('appeals.createFailed')));
			return;
		}
		toast.success(get(t)('appeals.createSuccess'));
		showCreate = false;
		createForm = {
			log_id: '',
			reason: '',
			evidenceSummary: '',
			evidenceLink: '',
			useAdvancedJson: false,
			evidence: ''
		};
		await load();
	}

	function openReviewModal(item: Appeal, status: 'accepted' | 'rejected') {
		reviewTarget = item;
		reviewForm = { status, review_note: '' };
		showReviewModal = true;
	}

	async function submitReview() {
		if (!reviewTarget || reviewingId !== null) return;
		const item = reviewTarget;
		reviewingId = item.id;
		const res = await trustApi.updateAppeal(item.id, {
			status: reviewForm.status,
			review_note: reviewForm.review_note.trim() || undefined
		});
		reviewingId = null;
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('appeals.reviewFailed')));
			return;
		}
		toast.success(get(t)('appeals.reviewSuccess'));
		showReviewModal = false;
		reviewTarget = null;
		reviewForm = { status: 'accepted', review_note: '' };
		await load();
	}

	async function removeAppeal(item: Appeal) {
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('appeals.deleteTitle'),
				body: get(t)('appeals.deleteBody'),
				confirmLabel: get(t)('appeals.deleteAction')
			}))
		) {
			return;
		}
		const res = await trustApi.deleteAppeal(item.id);
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('appeals.deleteFailed')));
			return;
		}
		toast.success(get(t)('appeals.deleteSuccess'));
		await load();
	}

	function appealStatusLabel(status: AppealStatus): string {
		return get(t)(`appeals.status.${status}`) || status;
	}
</script>

<svelte:head>
	<title>{$t('pageTitle.trustAppeals')}</title>
</svelte:head>

<div class="mx-auto max-w-6xl space-y-4">
	<div class="rounded-card border border-line bg-raised p-4">
		<div class="mb-4 flex flex-wrap items-center justify-between gap-3">
			<div>
				<h1 class="text-page font-semibold text-fg">
					{$t('appeals.title')}
				</h1>
				<p class="text-support text-fg-muted">{$t('appeals.subtitle')}</p>
			</div>
			<Button variant="primary" onclick={openCreate}>{$t('appeals.create')}</Button>
		</div>

		<div class="mb-4 flex flex-wrap gap-2">
			<select
				bind:value={statusFilter}
				onchange={load}
				class="rounded-control border border-input bg-field px-3 py-2 text-label"
			>
				<option value="all">{$t('appeals.status.all')}</option>
				<option value="pending">{$t('appeals.status.pending')}</option>
				<option value="accepted">{$t('appeals.status.accepted')}</option>
				<option value="rejected">{$t('appeals.status.rejected')}</option>
			</select>
			<label
				class="inline-flex items-center gap-2 rounded-control border border-input bg-field px-3 py-2 text-support"
			>
				<input type="checkbox" bind:checked={mineOnly} onchange={load} />
				{$t('appeals.mineOnly')}
			</label>
		</div>

		{#if loading}
			<div class="py-8 text-center text-fg-muted">{$t('common.loading')}</div>
		{:else if items.length === 0}
			<div class="py-8 text-center text-fg-muted">{$t('appeals.empty')}</div>
		{:else}
			<div class="space-y-2">
				{#each items as item (item.id)}
					<div class="rounded-card border border-line p-3">
						<div class="flex flex-wrap items-start justify-between gap-3">
							<div class="min-w-0 flex-1">
								<div class="flex items-center gap-2">
									<span class="font-medium text-fg"
										>{$t('appeals.logId', { values: { id: item.log_id } })}</span
									>
									<span class={`rounded px-2 py-0.5 text-meta ${statusTone(item.status)}`}
										>{appealStatusLabel(item.status)}</span
									>
								</div>
								<p class="mt-1 text-support text-fg">{item.reason}</p>
								<p class="mt-1 text-meta text-fg-muted">
									{$t('appeals.meta', {
										values: {
											appellant: appellantName(item.appellant_id),
											created: new Date(item.created_at).toLocaleString()
										}
									})}
								</p>
								{#if item.review_note}
									<p class="mt-1 text-meta text-fg-muted">
										{$t('appeals.reviewNote')}: {item.review_note}
									</p>
								{/if}
							</div>

							<div class="flex flex-wrap gap-2">
								{#if item.status === 'pending' && canReviewAppeal(item)}
									<Button
										variant="secondary"
										size="sm"
										onclick={() => openReviewModal(item, 'accepted')}
										loading={reviewingId === item.id}>{$t('appeals.accept')}</Button
									>
									<Button
										size="sm"
										variant="danger-quiet"
										onclick={() => openReviewModal(item, 'rejected')}
										loading={reviewingId === item.id}>{$t('appeals.reject')}</Button
									>
								{/if}
								{#if item.status === 'pending' && item.appellant_id === $authStore.user?.id}
									<Button size="sm" variant="secondary" onclick={() => removeAppeal(item)}
										>{$t('common.delete')}</Button
									>
								{/if}
							</div>
						</div>
					</div>
				{/each}
			</div>
		{/if}
	</div>
</div>

<Modal bind:open={showCreate} title={$t('appeals.createTitle')}>
	<form
		novalidate
		onsubmit={(event) => {
			event.preventDefault();
			void createAppeal();
		}}
		class="space-y-3"
	>
		<Input
			type="number"
			label={$t('appeals.logIdInput')}
			placeholder={$t('governanceUi.appeals.logIdPlaceholder')}
			bind:value={createForm.log_id}
			error={createErrors.get('log_id')}
			oninput={() => createErrors.clear('log_id')}
			required
		/>
		<Textarea
			label={$t('appeals.reasonInput')}
			placeholder={$t('governanceUi.appeals.reasonPlaceholder')}
			bind:value={createForm.reason}
			error={createErrors.get('reason')}
			oninput={() => createErrors.clear('reason')}
			rows={4}
			required
		/>
		{#if !createForm.useAdvancedJson}
			<Textarea
				label={$t('governanceUi.appeals.evidenceSummaryLabel')}
				placeholder={$t('governanceUi.appeals.evidenceSummaryPlaceholder')}
				bind:value={createForm.evidenceSummary}
				rows={3}
			/>
			<Input
				type="url"
				label={$t('governanceUi.appeals.evidenceLinkLabel')}
				placeholder={$t('governanceUi.appeals.evidenceLinkPlaceholder')}
				bind:value={createForm.evidenceLink}
			/>
		{:else}
			<Textarea
				label={$t('appeals.evidenceInput')}
				bind:value={createForm.evidence}
				error={createErrors.get('evidence')}
				oninput={() => createErrors.clear('evidence')}
				rows={3}
				hint={$t('appeals.evidenceHint')}
			/>
		{/if}
		<label class="inline-flex items-center gap-2 text-meta text-fg-muted">
			<input type="checkbox" bind:checked={createForm.useAdvancedJson} />
			{$t('governanceUi.appeals.advancedJsonToggle')}
		</label>
		<div class="flex justify-end gap-2">
			<Button variant="secondary" onclick={() => (showCreate = false)}>{$t('common.cancel')}</Button
			>
			<Button variant="primary" type="submit" loading={saving}>{$t('common.submit')}</Button>
		</div>
	</form>
</Modal>

<Modal
	bind:open={showReviewModal}
	title={reviewForm.status === 'accepted'
		? $t('uxGuardrails.appeals.reviewAcceptTitle')
		: $t('uxGuardrails.appeals.reviewRejectTitle')}
	onclose={() => {
		reviewTarget = null;
	}}
>
	{#if reviewTarget}
		<form
			novalidate
			onsubmit={(event) => {
				event.preventDefault();
				void submitReview();
			}}
			class="space-y-4"
		>
			<div class="space-y-1 rounded-control border border-line bg-surface p-3">
				<p class="text-support font-medium text-fg">
					{$t('appeals.logId', { values: { id: reviewTarget.log_id } })}
				</p>
				<p class="text-support text-fg-muted">{reviewTarget.reason}</p>
			</div>
			<Textarea
				label={$t('appeals.reviewNote')}
				placeholder={$t('uxGuardrails.appeals.reviewNotePlaceholder')}
				bind:value={reviewForm.review_note}
				rows={3}
			/>
			<div class="flex justify-end gap-2">
				<Button
					variant="secondary"
					onclick={() => {
						showReviewModal = false;
						reviewTarget = null;
					}}
				>
					{$t('common.cancel')}
				</Button>
				<Button
					variant={reviewForm.status === 'accepted' ? 'primary' : 'danger'}
					type="submit"
					loading={reviewingId === reviewTarget.id}
				>
					{reviewForm.status === 'accepted'
						? $t('uxGuardrails.appeals.confirmAccept')
						: $t('uxGuardrails.appeals.confirmReject')}
				</Button>
			</div>
		</form>
	{/if}
</Modal>
