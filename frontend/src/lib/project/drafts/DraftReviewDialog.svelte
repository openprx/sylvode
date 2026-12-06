<svelte:options runes />

<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { locale, t } from 'svelte-i18n';
	import { describeResult } from '#lib/i18n/describe.js';
	import { nameOrSomeone } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Dialog from '#lib/ui/dialog/Dialog.svelte';
	import { plural } from '#lib/ui/foundations/plural.js';
	import SecurityWarning from '#lib/ui/security-warning/SecurityWarning.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';
	import { draftsApi } from './api';
	import DraftChanges from './DraftChanges.svelte';
	import {
		baseBlocksApproval,
		baseNotice,
		canApprove,
		changeSummary,
		formatBytes,
		heldBodyEntries,
		heldWriteFacts,
		httpMethodTone,
		issueLine,
		replayStatus,
		riskTone,
		staleDigest,
		statusTone,
		targetLine,
		uploadFacts
	} from './view';
	import type { Draft } from './wire';

	/**
	 * Review of one draft: the validation report, what the artefact could ask for (capabilities),
	 * what it would expose to visitors of published sites, and the spec itself. Approve sends the
	 * digest of what is on screen, so a draft that changed meanwhile is refused and shown again.
	 */
	interface Props {
		draftId: string;
		isAdmin: boolean;
		onclose: (changed: boolean) => void;
	}
	let { draftId, isAdmin, onclose }: Props = $props();

	let draft = $state.raw<Draft | null>(null);
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let busy = $state(false);
	let problem = $state('');
	let stale = $state(false);
	let rejecting = $state(false);
	let comment = $state('');
	let mutated = false;

	async function load(): Promise<void> {
		phase = 'loading';
		const result = await draftsApi.get(draftId);
		if (result.code === 0 && result.data) {
			draft = result.data;
			phase = 'ready';
		} else {
			problem = describeResult(result);
			phase = 'failed';
		}
	}

	onMount(() => {
		void load();
	});

	async function approve(): Promise<void> {
		if (!draft || busy) return;
		busy = true;
		problem = '';
		const result = await draftsApi.approve(draft.id, draft.review_digest);
		busy = false;
		if (result.code === 0) {
			const updated = result.data;
			const replayed = updated ? replayStatus(updated.result) : null;
			if (updated && (updated.status === 'failed' || (replayed !== null && replayed >= 400))) {
				mutated = true;
				draft = updated;
				const message =
					replayed !== null
						? $t('drafts.review.replayFailed', { values: { status: String(replayed) } })
						: $t('drafts.review.approveFailed');
				problem = message;
				toast.error(message);
				return;
			}
			toast.success($t('drafts.review.approved'));
			onclose(true);
			return;
		}
		if (result.error_code === 'draft_stale' || staleDigest(result.details) !== null) {
			stale = true;
			await load();
			return;
		}
		problem = describeResult(result, $t('drafts.review.approveFailed'));
		await load();
	}

	async function reject(): Promise<void> {
		if (!draft || busy || comment.trim() === '') return;
		busy = true;
		problem = '';
		const result = await draftsApi.reject(draft.id, draft.review_digest, comment.trim());
		busy = false;
		if (result.code === 0) {
			toast.success($t('drafts.review.rejected'));
			onclose(true);
			return;
		}
		if (result.error_code === 'draft_stale' || staleDigest(result.details) !== null) {
			// The typed reason stays; the reviewer reads the new state and rejects again.
			stale = true;
			rejecting = false;
			await load();
			return;
		}
		problem = describeResult(result, $t('drafts.review.rejectFailed'));
	}

	/** A translation, or the value as written when the vocabulary has no word for it. */
	function word(key: string, fallback: string): string {
		const text = $t(key);
		return text === key ? fallback : text;
	}

	/** A capability's selector as `key: value` pairs; an empty selector means no narrowing. */
	function selectorText(selector: Record<string, unknown>): string {
		const entries = Object.entries(selector ?? {});
		if (entries.length === 0) return $t('drafts.review.anySelector');
		return entries
			.map(([key, value]) => `${key}: ${typeof value === 'string' ? value : JSON.stringify(value)}`)
			.join(', ');
	}

	const REASON_ID = 'draft-reject-reason';

	async function startReject(): Promise<void> {
		rejecting = true;
		await tick();
		document.getElementById(REASON_ID)?.focus();
	}

	async function backToReview(): Promise<void> {
		rejecting = false;
		problem = '';
		await tick();
		document.querySelector<HTMLElement>('[data-testid="draft-reject"]')?.focus();
	}

	const pending = $derived(draft?.status === 'pending');
	const upload = $derived(draft?.kind === 'package_upload' ? uploadFacts(draft.spec) : null);
	const held = $derived(draft?.kind === 'bot_write' ? heldWriteFacts(draft.spec) : null);
	const heldEntries = $derived(held ? heldBodyEntries(held.body) : null);
	const isHeld = $derived(draft?.kind === 'bot_write');
	const heldOperation = $derived(
		typeof draft?.target.operation === 'string' ? draft.target.operation : ''
	);
	const heldRisk = $derived(typeof draft?.target.risk === 'string' ? draft.target.risk : '');
	const replay = $derived(draft ? replayStatus(draft.result) : null);
	const baseBlocked = $derived(baseBlocksApproval(draft?.changes ?? null));
	const blockedReason = $derived(
		draft?.changes && baseBlocked
			? (() => {
					const notice = baseNotice(draft.changes.base);
					return $t(`drafts.changes.base_${notice.key}`, { values: notice.values });
				})()
			: ''
	);
	const glance = $derived(draft ? changeSummary(draft) : null);
	const specText = $derived(draft ? JSON.stringify(draft.spec, null, 2) : '');
</script>

<Dialog
	open={true}
	title={$t('drafts.review.title')}
	size="wide"
	onclose={() => onclose(mutated)}
	testId="draft-review-dialog"
>
	{#if phase === 'loading' && !draft}
		<StateBlock kind="loading" thing={$t('drafts.thing')} />
	{:else if phase === 'failed' || !draft}
		<StateBlock
			kind="loadFailed"
			thing={$t('drafts.thing')}
			message={problem || undefined}
			action={{ run: () => void load() }}
		/>
	{:else}
		<div class="review">
			<p class="meta">
				<StatusChip tone={statusTone(draft.status)}
					>{$t(`drafts.status.${draft.status}`)}</StatusChip
				>
				<span
					>{$t(`drafts.kind.${draft.kind}`)}: {targetLine(draft, (key, values) =>
						$t(key, { values })
					)}</span
				>
				<span data-testid="draft-author"
					>{draft.source
						? $t('drafts.review.byPlugin', {
								values: {
									plugin: draft.source.package_key,
									name: nameOrSomeone(draft.author.name, $t)
								}
							})
						: $t('drafts.review.by', {
								values: { name: nameOrSomeone(draft.author.name, $t) }
							})}</span
				>
			</p>

			{#if draft.note}
				<p class="note" data-testid="draft-note">{draft.note}</p>
			{/if}

			{#if stale}
				<SecurityWarning title={$t('drafts.review.staleTitle')}>
					{$t('drafts.review.staleBody')}
				</SecurityWarning>
			{/if}
			{#if problem}
				<SecurityWarning tone="danger" title={$t('drafts.review.problem')}
					>{problem}</SecurityWarning
				>
			{/if}

			{#if upload}
				<section aria-labelledby="draft-package">
					<h2 id="draft-package">{$t('drafts.review.package')}</h2>
					<dl class="facts" data-testid="draft-package">
						<dt>{$t('drafts.review.packageKey')}</dt>
						<dd>
							<code>{upload.packageKey}</code>
							{upload.version}{#if upload.kind}
								({word(`market.kindOne.${upload.kind}`, upload.kind)}){/if}
						</dd>
						<dt>{$t('drafts.review.size')}</dt>
						<dd>
							{formatBytes(upload.sizeBytes)}, {$t('drafts.review.files', {
								values: { count: String(upload.fileCount) }
							})}
						</dd>
						<dt>{$t('drafts.review.signer')}</dt>
						<dd>{upload.publisher} <code>{upload.signerKeyId}</code></dd>
					</dl>
					{#if upload.customCode}
						<SecurityWarning tone="danger" title={$t('drafts.review.customCode')}>
							{$t('drafts.review.customCodeBody')}
						</SecurityWarning>
					{/if}
					<p class="sub">{$t('drafts.review.uploadNote')}</p>
				</section>
			{/if}

			{#if isHeld}
				<section aria-labelledby="draft-held" data-testid="draft-held">
					<h2 id="draft-held">{$t('drafts.review.heldTitle')}</h2>
					<p class="sub">{$t('drafts.review.heldLead')}</p>
					<div class="held-card">
						<div class="held-head">
							{#if heldOperation}
								<StatusChip tone="neutral">{heldOperation}</StatusChip>
							{/if}
							{#if heldRisk}
								<StatusChip tone={riskTone(heldRisk)}
									>{word(`market.risk.${heldRisk}`, heldRisk)}</StatusChip
								>
							{/if}
						</div>
						{#if held}
							<div class="held-request" data-testid="draft-held-request">
								<StatusChip tone={httpMethodTone(held.method)}>{held.method}</StatusChip>
								<code class="held-path">{held.path}</code>
							</div>
						{/if}
						{#if held?.query || held?.idempotencyKey || draft.expires_at}
							<dl class="facts">
								{#if held?.query}
									<dt>{$t('drafts.review.query')}</dt>
									<dd><code>{held.query}</code></dd>
								{/if}
								{#if held?.idempotencyKey}
									<dt>{$t('drafts.review.idempotencyKey')}</dt>
									<dd><code>{held.idempotencyKey}</code></dd>
								{/if}
								{#if draft.expires_at}
									<dt>{$t('drafts.review.expires')}</dt>
									<dd>{new Date(draft.expires_at).toLocaleString($locale ?? undefined)}</dd>
								{/if}
							</dl>
						{/if}
					</div>
					{#if held}
						{#if held.body}
							{#if heldEntries}
								<h2 class="spaced">{$t('drafts.review.payloadSummary')}</h2>
								<div class="scroll">
									<table class="diff" data-testid="draft-held-summary">
										<thead>
											<tr>
												<th>{$t('drafts.review.field')}</th>
												<th>{$t('drafts.review.value')}</th>
											</tr>
										</thead>
										<tbody>
											{#each heldEntries as entry (entry.key)}
												<tr>
													<td class="held-field-key">{entry.label}</td>
													<td class="held-field-val">
														{#if entry.redacted}
															<StatusChip tone="warning">{$t('drafts.review.redacted')}</StatusChip>
														{:else}
															{entry.value}
														{/if}
													</td>
												</tr>
											{/each}
										</tbody>
									</table>
								</div>
								<details class="disclosure spaced">
									<summary>{$t('drafts.review.rawPayload')}</summary>
									<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
									<pre
										class="spec"
										role="region"
										tabindex="0"
										aria-label={$t('drafts.review.body')}
										data-testid="draft-held-body">{held.body}</pre>
								</details>
							{:else}
								<h2 class="spaced">{$t('drafts.review.body')}</h2>
								<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
								<pre
									class="spec"
									role="region"
									tabindex="0"
									aria-label={$t('drafts.review.body')}
									data-testid="draft-held-body">{held.body}</pre>
							{/if}
						{:else}
							<p class="sub">{$t('drafts.review.noBody')}</p>
						{/if}
					{/if}
					{#if draft.status === 'expired'}
						<SecurityWarning title={$t('drafts.status.expired')}>
							{$t('drafts.review.expired')}
						</SecurityWarning>
					{/if}
					{#if draft.status === 'approved' && draft.result === null}
						<SecurityWarning tone="danger" title={$t('drafts.review.heldTitle')}>
							{$t('drafts.review.outcomeUnknown')}
						</SecurityWarning>
					{/if}
					{#if replay !== null}
						<p class="note" data-testid="draft-held-result">
							{$t('drafts.review.replayResult')}: {$t('drafts.review.replayStatus', {
								values: { status: String(replay) }
							})}
						</p>
					{/if}
				</section>
			{/if}

			{#if draft.changes}
				<DraftChanges changes={draft.changes} />
			{/if}

			{#if glance && !isHeld}
				<section aria-labelledby="draft-glance">
					<h2 id="draft-glance">{$t('drafts.review.glance')}</h2>
					<ul class="issues" data-testid="draft-glance">
						{#if glance.content}
							<li>
								{plural(
									$t,
									`drafts.review.glance_${glance.content.kind}`,
									glance.content.count,
									$locale
								)}
							</li>
						{/if}
						<li>
							{glance.capabilities.total === 0
								? $t('drafts.review.noCapabilities')
								: plural(
										$t,
										'drafts.review.glance_capabilities',
										glance.capabilities.total,
										$locale,
										{
											added: glance.capabilities.added
										}
									)}
						</li>
						<li>
							{glance.publicCount === 0
								? $t('drafts.review.glance_publicNone')
								: plural($t, 'drafts.review.glance_public', glance.publicCount, $locale)}
						</li>
						<li>
							{$t('drafts.review.glance_issues', {
								values: {
									errors: plural($t, 'drafts.review.glance_errors', glance.errors, $locale),
									warnings: plural($t, 'drafts.review.glance_warnings', glance.warnings, $locale)
								}
							})}
						</li>
					</ul>
					<p class="sub">{$t('drafts.review.glanceNote')}</p>
				</section>
			{/if}

			<section aria-labelledby="draft-validation" hidden={isHeld}>
				<h2 id="draft-validation">{$t('drafts.review.validation')}</h2>
				{#if draft.validation.valid}
					<p data-testid="draft-valid">{$t('drafts.review.valid')}</p>
				{:else}
					<SecurityWarning tone="danger" title={$t('drafts.review.invalid')}>
						{$t('drafts.review.invalidBody')}
					</SecurityWarning>
				{/if}
				{#if draft.validation.errors.length > 0}
					<ul class="issues" data-testid="draft-errors">
						{#each draft.validation.errors as issue (issueLine(issue))}
							<li><code>{issueLine(issue)}</code></li>
						{/each}
					</ul>
				{/if}
				{#if (draft.validation.warnings ?? []).length > 0}
					<p class="sub">{$t('drafts.review.warnings')}</p>
					<ul class="issues">
						{#each draft.validation.warnings ?? [] as issue (issueLine(issue))}
							<li><code>{issueLine(issue)}</code></li>
						{/each}
					</ul>
				{/if}
			</section>

			<section aria-labelledby="draft-capabilities" hidden={isHeld}>
				<h2 id="draft-capabilities">{$t('drafts.review.capabilities')}</h2>
				{#if draft.capability_diff.length === 0}
					<p>{$t('drafts.review.noCapabilities')}</p>
				{:else}
					<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
					<div class="scroll" role="region" tabindex="0" aria-labelledby="draft-capabilities">
						<table class="diff" data-testid="draft-capabilities">
							<thead>
								<tr>
									<th scope="col">{$t('drafts.review.capability')}</th>
									<th scope="col">{$t('drafts.review.selector')}</th>
									<th scope="col">{$t('drafts.review.risk')}</th>
								</tr>
							</thead>
							<tbody>
								{#each draft.capability_diff as item (item.capability + JSON.stringify(item.selector))}
									<tr>
										<td><code>{item.capability}</code></td>
										<td>{selectorText(item.selector)}</td>
										<td>
											<StatusChip tone={riskTone(item.risk)}
												>{word(`market.risk.${item.risk}`, item.risk)}</StatusChip
											>
											{#if item.new}<StatusChip tone="warning">{$t('drafts.review.new')}</StatusChip
												>{/if}
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
				{/if}
			</section>

			<section aria-labelledby="draft-public" hidden={isHeld}>
				<h2 id="draft-public">{$t('drafts.review.public')}</h2>
				{#if draft.public.length === 0}
					<p data-testid="draft-public-none">{$t('drafts.review.noPublic')}</p>
				{:else}
					<SecurityWarning tone="danger" title={$t('drafts.review.publicWarning')}>
						<ul class="issues">
							{#each draft.public as item (JSON.stringify(item))}
								<li><code>{JSON.stringify(item)}</code></li>
							{/each}
						</ul>
					</SecurityWarning>
				{/if}
			</section>

			<details class="disclosure" data-testid="draft-spec-details">
				<summary id="draft-spec">{$t('drafts.review.spec')}</summary>
				<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
				<pre
					class="spec"
					role="region"
					tabindex="0"
					aria-labelledby="draft-spec"
					data-testid="draft-spec">{specText}</pre>
			</details>

			{#if draft.review?.comment}
				<p class="note">{$t('drafts.review.comment')}: {draft.review.comment}</p>
			{/if}
			{#if draft.result && !(isHeld && replay !== null)}
				<p class="note"><code>{JSON.stringify(draft.result)}</code></p>
			{/if}

			{#if rejecting}
				<Textarea
					id={REASON_ID}
					label={$t('drafts.review.rejectReason')}
					bind:value={comment}
					maxlength={2000}
					rows={3}
				/>
				{#if comment.trim() === ''}
					<p class="sub">{$t('drafts.review.reasonNeeded')}</p>
				{/if}
			{:else if pending && isAdmin && (!canApprove(draft, true) || baseBlocked)}
				<p class="sub">{baseBlocked ? blockedReason : $t('drafts.review.cannotApprove')}</p>
			{/if}
		</div>
	{/if}

	{#snippet actions()}
		{#if rejecting}
			<Button variant="secondary" disabled={busy} onclick={() => void backToReview()}>
				{$t('drafts.review.back')}
			</Button>
		{:else}
			<Button variant="text" onclick={() => onclose(mutated)}>{$t('drafts.review.close')}</Button>
		{/if}
		{#if draft && pending && isAdmin}
			{#if rejecting}
				<Button
					variant="danger"
					loading={busy}
					loadingLabel={$t('drafts.review.working')}
					disabled={comment.trim() === ''}
					onclick={() => void reject()}>{$t('drafts.review.confirmReject')}</Button
				>
			{:else}
				<Button variant="secondary" onclick={() => void startReject()} data-testid="draft-reject">
					{$t('drafts.review.reject')}
				</Button>
				<Button
					variant="primary"
					loading={busy}
					loadingLabel={$t('drafts.review.working')}
					disabled={!canApprove(draft, true) || baseBlocked}
					onclick={() => void approve()}>{$t('drafts.review.approve')}</Button
				>
			{/if}
		{/if}
	{/snippet}
</Dialog>

<style>
	.review {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		max-height: 70vh;
		overflow: auto;
	}
	.meta {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-4);
		align-items: center;
		margin: 0;
		font-size: var(--rf-size-secondary);
	}
	.note {
		margin: 0;
		font-size: var(--rf-size-secondary);
	}
	h2 {
		margin: 0 0 var(--rf-space-3);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
	}
	.facts {
		display: grid;
		grid-template-columns: max-content 1fr;
		gap: var(--rf-space-2) var(--rf-space-5);
		margin: 0;
		font-size: var(--rf-size-secondary);
	}
	.facts dt {
		color: var(--rf-secondary);
	}
	.facts dd {
		margin: 0;
	}
	.spaced {
		margin-top: var(--rf-space-4);
	}
	.sub {
		margin: var(--rf-space-3) 0 0;
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
	}
	.issues {
		margin: var(--rf-space-3) 0 0;
		padding-inline-start: var(--rf-space-6);
		font-size: var(--rf-size-secondary);
	}
	.diff {
		width: 100%;
		border-collapse: collapse;
		font-size: var(--rf-size-secondary);
	}
	.diff th,
	.diff td {
		padding: var(--rf-space-3) var(--rf-space-4);
		text-align: start;
		border-bottom: 1px solid var(--rf-line);
		vertical-align: top;
	}
	.scroll {
		overflow-x: auto;
	}
	.scroll:focus-visible,
	.spec:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: 2px;
	}
	.disclosure summary {
		cursor: pointer;
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
	}
	.disclosure summary:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: 2px;
	}
	.spec {
		margin: var(--rf-space-3) 0 0;
		padding: var(--rf-space-4);
		max-height: 240px;
		overflow: auto;
		background: var(--rf-surface);
		border-radius: var(--rf-radius-card);
		font-size: var(--rf-size-meta);
	}
	.held-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		margin-top: var(--rf-space-3);
		padding: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface);
	}
	.held-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.held-request {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.held-path {
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-meta);
		color: var(--rf-text);
		word-break: break-all;
	}
	.held-field-key {
		width: 34%;
		font-weight: var(--rf-weight-medium);
		color: var(--rf-secondary);
		white-space: nowrap;
	}
	.held-field-val {
		color: var(--rf-text);
		word-break: break-word;
	}
</style>
