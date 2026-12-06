<script lang="ts">
	import { t } from 'svelte-i18n';
	import { getContext, untrack, onDestroy } from 'svelte';
	import { TaskWorkbench, WORKBENCH_CONTEXT } from '#lib/workbench/tabs.js';
	const workbench = getContext<TaskWorkbench | undefined>(WORKBENCH_CONTEXT);
	import { apiClient } from '#lib/api/client.js';
	import { authStore } from '#lib/stores/auth.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { get } from 'svelte/store';
	import {
		commentActions,
		commentCreationAnchor,
		FlowMutationIntents
	} from '#lib/flow/social-actions.js';
	import { flowApi, type FlowComment, type FlowMentionCandidate } from '#lib/api/flow.js';
	import { flowErrorFromResult } from '#lib/flow/command-service.js';
	import { flowErrorDetailKey } from '#lib/flow/errors.js';
	import { nameOrSomeone, personLabel } from '#lib/people/display.js';
	import {
		insertMentionText,
		mentionSegments,
		mentionTrigger,
		pickedIds,
		withPicked,
		type PickedMention
	} from '#lib/people/mentions.js';

	interface Props {
		objectId: string;
		canComment?: boolean;
		canEdit?: boolean;
		canManage?: boolean;
		blockId?: string | null;
		nonce?: number;
		revision?: string;
		active?: boolean;
	}

	let {
		objectId,
		canComment = true,
		canEdit = false,
		canManage = false,
		blockId = null,
		nonce = 0,
		revision = '',
		active = true
	}: Props = $props();

	const REVISION_DEBOUNCE_MS = 600;
	let items = $state<FlowComment[]>([]);
	let truncated = $state(false);
	let loading = $state(true);
	let requestGeneration = 0;
	let destroyed = false;
	let loadedObjectId: string | null = null;
	let lastRevision = '';
	let needsRefresh = false;
	let revisionTimer: ReturnType<typeof setTimeout> | null = null;

	function clearRevisionTimer(): void {
		if (revisionTimer !== null) {
			clearTimeout(revisionTimer);
			revisionTimer = null;
		}
	}

	onDestroy(() => {
		destroyed = true;
		requestGeneration++;
		clearRevisionTimer();
	});
	let body = $state('');
	let replyTo = $state<string | null>(null);
	let anchor = $state<string | null>(null);
	let people = $state<FlowMentionCandidate[]>([]);
	let mentionOpen = $state(false);
	let picked = $state<PickedMention[]>([]);
	let editingId = $state<string | null>(null);
	let editBody = $state('');
	let failureKey = $state<string | null>(null);
	let busy = $state(false);

	const intents = new FlowMutationIntents();
	function actions(comment: FlowComment) {
		return commentActions(comment, get(authStore).user?.id ?? null, {
			comment: canComment,
			edit: canEdit,
			manage: canManage
		});
	}
	function operation(kind: string, id = '') {
		return `${get(authStore).user?.id ?? ''}:${objectId}:${kind}:${id}`;
	}

	const roots = $derived(items.filter((item) => !item.parent_id));
	const visibleRoots = $derived(
		anchor
			? roots.filter((item) => item.anchor_status !== 'orphaned' && item.block_id === anchor)
			: roots
	);
	const anchoredBlocks = $derived([
		...new Set(
			roots
				.filter((item) => item.anchor_status !== 'orphaned')
				.map((item) => item.block_id)
				.filter((id): id is string => !!id)
		)
	]);

	function repliesOf(id: string): FlowComment[] {
		return items.filter((item) => item.parent_id === id);
	}

	function formatCommentTime(value: string): string {
		try {
			return new Date(value).toLocaleString();
		} catch {
			return value;
		}
	}

	function mentionQuery(value: string): string | null {
		const trigger = mentionTrigger(value, value.length);
		return trigger.start === null ? null : trigger.filter;
	}

	async function refreshPeople(query: string): Promise<void> {
		const result = await flowApi.listMentionCandidates(objectId, query);
		if (result.code === 0 && result.data) people = result.data.items;
	}

	function onBodyInput(): void {
		const query = mentionQuery(body);
		mentionOpen = query !== null;
		if (query !== null) void refreshPeople(query);
	}

	function pickPerson(person: FlowMentionCandidate): void {
		const text = nameOrSomeone(person.name, get(t));
		picked = withPicked(picked, { id: person.user_id, text });
		body = insertMentionText(body, mentionTrigger(body, body.length).start, body.length, text).text;
		mentionOpen = false;
	}

	function fail(result: { code: number; error_code?: string | null; details?: unknown }): void {
		failureKey = flowErrorDetailKey(flowErrorFromResult(result));
	}

	async function load(): Promise<void> {
		return loadFor(objectId);
	}

	$effect(() => {
		const id = objectId;
		items = [];
		const saved = untrack(() =>
			workbench?.snapshot<{
				body: string;
				replyTo: string | null;
				editingId: string | null;
				editBody: string;
				anchor: string | null;
				picked: PickedMention[];
			}>(`flow:${id}::comment-draft`)
		);
		body = saved?.body ?? '';
		replyTo = saved?.replyTo ?? null;
		editingId = saved?.editingId ?? null;
		editBody = saved?.editBody ?? '';
		picked = saved?.picked ?? [];
		anchor = saved?.anchor ?? null;
	});

	$effect(() => {
		if (nonce > 0) anchor = blockId ?? null;
	});

	$effect(() => {
		const draft = { body, replyTo, editingId, editBody, anchor, picked };
		const key = `flow:${objectId}::comment-draft`;
		untrack(() => workbench?.saveSnapshot(key, draft));
	});

	$effect(() => {
		const id = objectId;
		const rev = revision;
		const isOpen = active;
		untrack(() => {
			if (loadedObjectId !== id) {
				clearRevisionTimer();
				loadedObjectId = id;
				lastRevision = rev;
				if (isOpen) {
					needsRefresh = false;
					void loadFor(id);
				} else {
					needsRefresh = true;
				}
				return;
			}
			if (rev !== lastRevision) {
				lastRevision = rev;
				if (!isOpen) {
					needsRefresh = true;
					clearRevisionTimer();
					return;
				}
				clearRevisionTimer();
				revisionTimer = setTimeout(() => {
					revisionTimer = null;
					if (!destroyed && objectId === id && active) {
						needsRefresh = false;
						void loadFor(id);
					}
				}, REVISION_DEBOUNCE_MS);
				return;
			}
			if (isOpen && needsRefresh) {
				clearRevisionTimer();
				needsRefresh = false;
				void loadFor(id);
			}
		});
	});
	async function loadFor(id: string): Promise<void> {
		const version = ++requestGeneration,
			epoch = apiClient.getAuthSessionEpoch();
		if (items.length === 0) loading = true;
		const result = await flowApi.listComments(id);
		if (
			destroyed ||
			version !== requestGeneration ||
			id !== objectId ||
			!apiClient.isAuthSessionEpoch(epoch)
		)
			return;
		if (result.code === 0 && result.data) {
			items = result.data.items;
			truncated = result.data.truncated;
			failureKey = null;
		} else {
			if (items.length === 0) items = [];
			fail(result);
		}
		loading = false;
	}

	async function submit(): Promise<void> {
		if (busy || !canComment) return;
		busy = true;
		failureKey = null;
		const payload = {
			body,
			parent_id: replyTo,
			block_id: commentCreationAnchor(anchor, replyTo, items),
			mentions: pickedIds(body, picked)
		};
		const op = operation('create');
		const result = await flowApi.createComment(objectId, payload, intents.key(op, payload));
		busy = false;
		if (result.code !== 0 || !result.data) {
			fail(result);
			return;
		}
		intents.complete(op);
		body = '';
		picked = [];
		replyTo = null;
		await load();
	}

	async function saveEdit(commentId: string): Promise<void> {
		const comment = items.find((item) => item.id === commentId);
		if (busy || !comment || !actions(comment).edit) return;
		busy = true;
		const payload = { body: editBody };
		const op = operation('edit', commentId);
		const result = await flowApi.updateComment(
			objectId,
			commentId,
			payload,
			intents.key(op, payload)
		);
		busy = false;
		if (result.code !== 0) {
			fail(result);
			return;
		}
		intents.complete(op);
		editingId = null;
		await load();
	}

	async function remove(commentId: string): Promise<void> {
		const comment = items.find((item) => item.id === commentId);
		if (busy || !comment || !actions(comment).delete) return;
		const confirmed = await confirmAction({
			tone: 'destructive',
			title: get(t)('uxGuardrails.flowComments.deleteTitle'),
			body: get(t)('uxGuardrails.flowComments.deleteBody'),
			confirmLabel: get(t)('uxGuardrails.flowComments.deleteConfirm')
		});
		if (!confirmed) return;
		busy = true;
		const op = operation('delete', commentId);
		const result = await flowApi.deleteComment(objectId, commentId, intents.key(op, {}));
		busy = false;
		if (result.code !== 0) {
			fail(result);
			return;
		}
		intents.complete(op);
		await load();
	}

	async function resolve(commentId: string, resolved: boolean): Promise<void> {
		const comment = items.find((item) => item.id === commentId);
		if (busy || !comment || !actions(comment).resolve) return;
		busy = true;
		const op = operation('resolve', commentId);
		const result = await flowApi.resolveComment(
			objectId,
			commentId,
			resolved,
			intents.key(op, { resolved })
		);
		busy = false;
		if (result.code !== 0) {
			fail(result);
			return;
		}
		intents.complete(op);
		await load();
	}
</script>

{#snippet commentText(comment: FlowComment)}
	{#each mentionSegments(comment.body, comment.mentions ?? []) as segment, index (index)}
		{#if segment.mention}<span
				class="rounded bg-surface px-0.5 font-semibold"
				title={personLabel(segment.mention, $t)}>{segment.text}</span
			>{:else}{segment.text}{/if}
	{/each}
{/snippet}

{#if !canComment}<p class="mb-3 text-meta text-fg-muted" role="status">
		{$t('flow.personal.commentsReadOnly')}
	</p>{/if}

<div class="space-y-3 text-support" data-testid="flow-comments">
	{#if loading && items.length === 0}
		<p class="text-fg-muted">{$t('flow.comments.loading')}</p>
	{:else if visibleRoots.length === 0}
		<p class="text-fg-muted">{$t('flow.comments.empty')}</p>
	{:else}
		<ul class="space-y-3">
			{#each visibleRoots as comment (comment.id)}
				<li class="rounded-card border border-line p-2">
					{#if comment.anchor_status === 'orphaned'}<p
							class="mb-1 text-meta text-fg-muted"
							data-comment-anchor-status="orphaned"
						>
							{$t('flow.comments.anchorUnavailable')}
						</p>{/if}
					{#if editingId === comment.id}
						<textarea
							class="min-h-16 w-full rounded-control border border-input bg-field p-2 text-fg"
							bind:value={editBody}
							readonly={!actions(comment).edit}></textarea>
						<button
							type="button"
							class="mr-2 text-fg underline"
							disabled={busy || !actions(comment).edit}
							onclick={() => saveEdit(comment.id)}>{$t('flow.comments.save')}</button
						>
						<button type="button" onclick={() => (editingId = null)}>{$t('common.cancel')}</button>
					{:else}
						<div class="mb-1 flex items-center justify-between gap-2 text-meta text-fg-muted">
							<span class="font-medium text-fg">{personLabel(comment.author, $t)}</span>
							{#if comment.created_at}
								<time datetime={comment.created_at}>{formatCommentTime(comment.created_at)}</time>
							{/if}
						</div>
						<p class="whitespace-pre-wrap text-fg">{@render commentText(comment)}</p>
						{#if comment.resolved_at}
							<p class="text-meta text-fg-muted">
								{$t('flow.comments.resolved')}{#if comment.resolved_by}
									· {$t('flow.comments.resolvedBy', {
										values: { name: personLabel(comment.resolved_by, $t) }
									})}{/if}
							</p>
						{/if}
						{#if canComment}
							<div class="mt-1 flex flex-wrap gap-2 text-meta">
								<button type="button" onclick={() => (replyTo = comment.id)}
									>{$t('flow.comments.reply')}</button
								>
								{#if actions(comment).edit}<button
										type="button"
										onclick={() => {
											editingId = comment.id;
											editBody = comment.body;
										}}>{$t('flow.comments.edit')}</button
									>{/if}
								{#if actions(comment).delete}<button
										type="button"
										onclick={() => remove(comment.id)}>{$t('flow.comments.delete')}</button
									>{/if}
								{#if actions(comment).resolve}<button
										type="button"
										onclick={() => resolve(comment.id, !comment.resolved_at)}
									>
										{comment.resolved_at ? $t('flow.comments.reopen') : $t('flow.comments.resolve')}
									</button>{/if}
							</div>
						{/if}
					{/if}
					{#if repliesOf(comment.id).length > 0}
						<ul class="mt-2 space-y-2 border-l border-line pl-3">
							{#each repliesOf(comment.id) as reply (reply.id)}
								<li>
									<div
										class="mb-0.5 flex items-center justify-between gap-2 text-meta text-fg-muted"
									>
										<span class="font-medium text-fg">{personLabel(reply.author, $t)}</span>
										{#if reply.created_at}
											<time datetime={reply.created_at}>{formatCommentTime(reply.created_at)}</time>
										{/if}
									</div>
									<p class="whitespace-pre-wrap text-fg">{@render commentText(reply)}</p>
									{#if reply.anchor_status === 'orphaned'}<p
											class="text-meta text-fg-muted"
											data-comment-anchor-status="orphaned"
										>
											{$t('flow.comments.anchorUnavailable')}
										</p>{/if}
									{#if actions(reply).delete}<button
											type="button"
											class="text-meta"
											disabled={busy}
											onclick={() => remove(reply.id)}>{$t('flow.comments.delete')}</button
										>{/if}
								</li>
							{/each}
						</ul>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
	{#if truncated}
		<p class="text-meta text-fg-muted">{$t('flow.comments.truncated')}</p>
	{/if}
	{#if replyTo}<p role="status" class="text-meta text-fg-muted">
			{$t(
				'flow.comments.replyingInThread'
			)}{#if items.find((item) => item.id === replyTo)?.anchor_status === 'orphaned'}
				<span> · {$t('flow.comments.anchorUnavailable')}</span>{/if}<button
				type="button"
				class="ms-2 underline"
				onclick={() => (replyTo = null)}>{$t('common.cancel')}</button
			>
		</p>{/if}

	{#if anchor}
		<p class="text-meta text-fg-muted">
			{$t('flow.comments.anchored')}
			<button type="button" class="ml-2 underline" onclick={() => (anchor = null)}
				>{$t('flow.comments.clearAnchor')}</button
			>
		</p>
	{/if}
	{#if anchoredBlocks.length > 0}
		<div class="flex flex-wrap gap-1.5 text-meta">
			<button
				type="button"
				class="rounded-control border px-2 py-0.5 transition-colors {anchor === null
					? 'border-fg bg-selected font-medium text-fg'
					: 'border-line bg-surface text-fg-muted hover:text-fg'}"
				onclick={() => (anchor = null)}>{$t('flow.comments.page')}</button
			>
			{#each anchoredBlocks as id, index (id)}
				<button
					type="button"
					class="rounded-control border px-2 py-0.5 transition-colors {anchor === id
						? 'border-fg bg-selected font-medium text-fg'
						: 'border-line bg-surface text-fg-muted hover:text-fg'}"
					onclick={() => (anchor = id)}
				>
					{$t('flow.comments.onBlock')}{anchoredBlocks.length > 1 ? ` #${index + 1}` : ''}
				</button>
			{/each}
		</div>
	{/if}
	<label class="relative block">
		<span class="mb-1 block text-meta text-fg-muted">{$t('flow.comments.body')}</span>
		<textarea
			class="min-h-16 w-full rounded-control border border-input bg-field p-2 text-fg"
			bind:value={body}
			readonly={!canComment}
			oninput={onBodyInput}></textarea>
		{#if mentionOpen && canComment}
			<ul
				class="absolute z-10 mt-1 max-h-40 w-full overflow-y-auto rounded-float border border-overlay-line bg-overlay shadow-overlay"
				role="listbox"
				aria-label={$t('flow.comments.mention')}
			>
				{#if people.length === 0}
					<li class="px-2 py-1 text-meta text-fg-muted">{$t('flow.comments.noPeople')}</li>
				{/if}
				{#each people as person (person.user_id)}
					<li>
						<button
							type="button"
							class="block w-full px-2 py-1 text-left hover:bg-surface"
							onclick={() => pickPerson(person)}
						>
							{nameOrSomeone(person.name, $t)}
							<span class="text-meta text-fg-muted"
								>{person.kind === 'guest'
									? $t('flow.comments.guest')
									: $t('flow.comments.member')}</span
							>
						</button>
					</li>
				{/each}
			</ul>
		{/if}
	</label>
	{#if picked.length > 0}
		<ul class="flex flex-wrap gap-1 text-meta">
			{#each picked as person (person.id)}
				<li class="rounded bg-surface px-2 py-1">@{person.text}</li>
			{/each}
		</ul>
	{/if}
	<Button
		variant="primary"
		size="md"
		loading={busy}
		disabled={!canComment || body.trim() === ''}
		onclick={submit}
	>
		{$t('flow.comments.submit')}
	</Button>
	{#if failureKey}
		<p class="text-danger" role="alert">{$t(failureKey)}</p>
	{/if}
</div>
