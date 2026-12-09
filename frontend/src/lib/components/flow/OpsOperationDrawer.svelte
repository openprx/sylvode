<script lang="ts">
	// Shared drawer for verify / compact / rebuild-projection. Every rule (dry-run first, execute
	// gate, keys, error classes) lives in `MaintenanceOperation`; this component only mirrors its
	// snapshot and forwards user input. The confirmation field always starts empty: the
	// confirmation value is produced by the user typing the target id, never prefilled.
	import { t } from 'svelte-i18n';
	import Modal from '#lib/components/Modal.svelte';
	import type { FlowOperationReceipt } from '#lib/api/flow.js';
	import {
		MAINTENANCE_TITLE_KEYS,
		OPERATION_NAME_KEYS,
		RECEIPT_MODE_KEYS,
		RECEIPT_SCOPE_KEYS,
		RECEIPT_STATUS_KEYS,
		receiptChanges,
		receiptMode,
		receiptRows,
		receiptWarningKeys,
		type MaintenanceOperation,
		type MaintenanceSnapshot
	} from '#lib/flow/operations-service.js';

	interface Props {
		open?: boolean;
		operation: MaintenanceOperation | null;
		onclose?: () => void;
		onexecuted?: () => void;
	}

	let { open = $bindable(false), operation, onclose, onexecuted }: Props = $props();

	let snap = $state.raw<MaintenanceSnapshot | null>(null);
	let announcement = $state('');

	$effect(() => {
		snap = operation ? operation.snapshot() : null;
		announcement = '';
	});

	function sync() {
		if (operation) snap = operation.snapshot();
	}

	function setHead(event: Event) {
		operation?.setExpectedHead((event.currentTarget as HTMLInputElement).value);
		sync();
	}

	function setConfirm(event: Event) {
		operation?.setConfirmText((event.currentTarget as HTMLInputElement).value);
		sync();
	}

	function setDeep(event: Event) {
		operation?.setDeep((event.currentTarget as HTMLInputElement).checked);
		sync();
	}

	async function dryRun() {
		if (!operation) return;
		const pending = operation.dryRun();
		sync();
		const outcome = await pending;
		sync();
		announcement =
			outcome.status === 'ok'
				? $t('flow.operations.drawer.previewNote')
				: outcome.status === 'failed'
					? $t(outcome.failure.messageKey)
					: '';
	}

	async function execute() {
		if (!operation) return;
		const pending = operation.execute();
		sync();
		const outcome = await pending;
		sync();
		if (outcome.status === 'ok') {
			announcement = $t('flow.operations.drawer.executedNote');
			onexecuted?.();
		} else if (outcome.status === 'failed') {
			announcement = $t(outcome.failure.messageKey);
		}
	}

	function close() {
		open = false;
		onclose?.();
	}

	const headLabelHint = $derived(
		snap?.kind === 'verify'
			? $t('flow.operations.drawer.expectedHeadOptional')
			: $t('flow.operations.drawer.expectedHeadRequired')
	);
	const headInvalid = $derived(
		snap !== null && snap.expectedHeadText.trim() !== '' && snap.expectedHead === null
	);

	function formatTime(value: string): string {
		const date = new Date(value);
		return Number.isNaN(date.getTime()) ? value : date.toLocaleString();
	}
</script>

{#snippet receiptView(receipt: FlowOperationReceipt, testid: string)}
	<dl
		class="mt-2 grid grid-cols-1 gap-x-4 gap-y-1 text-support sm:grid-cols-[max-content_1fr]"
		data-testid={testid}
	>
		<dt class="text-fg-muted">{$t('flow.operations.receipt.operation')}</dt>
		<dd>
			{OPERATION_NAME_KEYS[receipt.operation]
				? $t(OPERATION_NAME_KEYS[receipt.operation])
				: receipt.operation}
		</dd>
		<dt class="text-fg-muted">{$t('flow.operations.receipt.mode')}</dt>
		<dd data-testid={`${testid}-mode`} data-mode={receiptMode(receipt)}>
			{$t(RECEIPT_MODE_KEYS[receiptMode(receipt)])}
		</dd>
		{#if receipt.scope}
			<dt class="text-fg-muted">
				{$t('flow.operations.receipt.scope.label')}
			</dt>
			<dd data-testid={`${testid}-scope`} data-kind={receipt.scope.kind}>
				{RECEIPT_SCOPE_KEYS[receipt.scope.kind]
					? $t(RECEIPT_SCOPE_KEYS[receipt.scope.kind])
					: receipt.scope.kind}
				<span class="block break-all font-mono text-meta"
					>{receipt.scope.kind === 'object'
						? receipt.scope.object_id
						: receipt.scope.document_id}</span
				>
			</dd>
		{/if}
		<dt class="text-fg-muted">{$t('flow.operations.receipt.status')}</dt>
		<dd data-status={receipt.status}>
			{RECEIPT_STATUS_KEYS[receipt.status]
				? $t(RECEIPT_STATUS_KEYS[receipt.status])
				: receipt.status}
		</dd>
		<dt class="text-fg-muted">{$t('flow.operations.receipt.expectedHead')}</dt>
		<dd class="font-mono">{receipt.expected_head_seq}</dd>
		{#if typeof receipt.observed_head_seq === 'number'}
			<dt class="text-fg-muted">
				{$t('flow.operations.receipt.observedHead')}
			</dt>
			<dd class="font-mono">{receipt.observed_head_seq}</dd>
		{/if}
		<dt class="text-fg-muted">{$t('flow.operations.receipt.operationId')}</dt>
		<dd class="break-all font-mono text-meta" data-testid={`${testid}-operation-id`}>
			{receipt.operation_id}
		</dd>
		{#if receipt.started_at}
			<dt class="text-fg-muted">{$t('flow.operations.receipt.startedAt')}</dt>
			<dd class="text-meta">{formatTime(receipt.started_at)}</dd>
			<dt class="text-fg-muted">{$t('flow.operations.receipt.finishedAt')}</dt>
			<dd class="text-meta">
				{receipt.finished_at
					? formatTime(receipt.finished_at)
					: $t('flow.operations.receipt.notFinished')}
			</dd>
		{/if}
		{#if receipt.audit_event_id}
			<dt class="text-fg-muted">
				{$t('flow.operations.receipt.auditEventId')}
			</dt>
			<dd class="break-all font-mono text-meta" data-testid={`${testid}-audit-event`}>
				{receipt.audit_event_id}
			</dd>
		{/if}
		{#each receiptRows(receipt) as row (row.field)}
			<dt class={row.labelKey ? 'text-fg-muted' : 'font-mono text-meta text-fg-muted'}>
				{row.labelKey ? $t(row.labelKey) : row.field}
			</dt>
			<dd class="break-all font-mono text-meta" data-field={row.field}>{row.value}</dd>
		{/each}
	</dl>
	{@const changes = receiptChanges(receipt)}
	{@const warningKeys = receiptWarningKeys(receipt)}
	<section class="mt-3" data-testid={`${testid}-changes`}>
		<h4 class="text-support font-medium text-fg">
			{$t('flow.operations.receipt.changesHeading')}
		</h4>
		{#if changes.length === 0}
			<p class="mt-1 text-support text-fg-muted">
				{$t('flow.operations.receipt.changesNone')}
			</p>
		{/if}
		{#each changes as change, index (index)}
			<div
				class="mt-2 rounded-card border border-line p-2"
				data-testid={`${testid}-change`}
				data-kind={change.kind}
				data-changed={String(change.changed)}
			>
				<p class="break-all text-support">
					{$t(change.labelKey, { values: { id: change.subjectId } })}
				</p>
				<p class="text-meta text-fg-muted">
					{change.changed
						? $t('flow.operations.receipt.change.changed')
						: $t('flow.operations.receipt.change.unchanged')}
				</p>
				<table class="mt-1 w-full table-fixed text-left text-meta">
					<thead class="text-fg-muted">
						<tr>
							<th scope="col" class="py-1 pr-2">{$t('flow.operations.receipt.change.field')}</th>
							<th scope="col" class="py-1 pr-2">{$t('flow.operations.receipt.change.before')}</th>
							<th scope="col" class="py-1">{$t('flow.operations.receipt.change.after')}</th>
						</tr>
					</thead>
					<tbody>
						{#each change.rows as row (row.field)}
							<tr data-field={row.field}>
								<th scope="row" class="py-1 pr-2 font-normal">
									{row.labelKey ? $t(row.labelKey) : row.field}
								</th>
								<td class="break-all py-1 pr-2 font-mono" data-testid="flow-ops-change-before"
									>{row.before}</td
								>
								<td class="break-all py-1 font-mono" data-testid="flow-ops-change-after"
									>{row.after}</td
								>
							</tr>
						{/each}
					</tbody>
				</table>
				{#if change.deletedUpdates !== null}
					<p class="mt-1 text-meta">
						{$t('flow.operations.receipt.change.deletedUpdates', {
							values: { n: change.deletedUpdates }
						})}
					</p>
				{/if}
			</div>
		{/each}
	</section>
	{#if warningKeys.length > 0}
		<section class="mt-3" data-testid={`${testid}-warnings`}>
			<h4 class="text-support font-medium text-warning">
				{$t('flow.operations.receipt.warningsHeading')}
			</h4>
			<ul class="mt-1 list-disc space-y-1 pl-5 text-support text-warning">
				{#each warningKeys as key, index (index)}
					<li>{$t(key)}</li>
				{/each}
			</ul>
		</section>
	{/if}
{/snippet}

<Modal
	bind:open
	title={snap ? $t(MAINTENANCE_TITLE_KEYS[snap.kind]) : ''}
	maxWidthClass="max-w-2xl"
	onclose={close}
>
	{#if snap}
		<div class="space-y-4" data-testid="flow-ops-drawer" data-kind={snap.kind}>
			<p class="sr-only" role="status" aria-live="polite">{announcement}</p>
			<div class="text-support">
				<p class="text-fg-muted">
					{snap.kind === 'rebuild'
						? $t('flow.operations.drawer.targetObject')
						: $t('flow.operations.drawer.targetDocument')}
				</p>
				<p class="break-all font-mono text-fg" data-testid="flow-ops-drawer-target">
					{snap.targetId}
				</p>
			</div>

			{#if snap.kind === 'verify'}
				<label class="flex min-h-11 cursor-pointer items-center gap-3 text-support text-fg">
					<input
						type="checkbox"
						class="h-5 w-5"
						checked={snap.deep}
						disabled={snap.busy || snap.closed}
						onchange={setDeep}
					/>
					<span>{$t('flow.operations.drawer.deep')}</span>
				</label>
			{/if}

			<div>
				<label for="flow-ops-expected-head" class="block text-support font-medium text-fg">
					{$t('flow.operations.drawer.expectedHead')}
				</label>
				<input
					id="flow-ops-expected-head"
					inputmode="numeric"
					class="mt-1 block min-h-11 w-full rounded-control border border-input px-3 font-mono text-label bg-field"
					value={snap.expectedHeadText}
					disabled={snap.busy || snap.closed || snap.executed !== null}
					aria-describedby="flow-ops-expected-head-hint"
					aria-invalid={headInvalid}
					oninput={setHead}
				/>
				<p id="flow-ops-expected-head-hint" class="mt-1 text-meta text-fg-muted">
					{headLabelHint}
				</p>
				{#if headInvalid}
					<p class="mt-1 text-meta text-danger">
						{$t('flow.operations.drawer.invalidHead')}
					</p>
				{/if}
			</div>

			{#if snap.executed === null}
				<button
					type="button"
					class="min-h-11 rounded-control bg-primary rf-filled px-4 text-label font-medium text-on-primary disabled:bg-surface disabled:text-fg-muted"
					disabled={!snap.canDryRun}
					onclick={dryRun}
					data-testid="flow-ops-drawer-dry-run"
				>
					{snap.busy
						? $t('flow.operations.drawer.running')
						: snap.kind === 'verify'
							? $t('flow.operations.drawer.runVerify')
							: $t('flow.operations.drawer.dryRun')}
				</button>
			{/if}

			{#if snap.failure}
				<div
					class="flex flex-col gap-3 rounded-card border border-line bg-danger-soft p-3 text-support text-danger sm:flex-row sm:items-center sm:justify-between"
					role="alert"
					data-testid="flow-ops-drawer-error"
				>
					<span>
						{$t(snap.failure.messageKey)}
						{#if snap.closed}
							{$t('flow.operations.drawer.permanent')}
						{/if}
					</span>
					{#if snap.retry === 'dry_run'}
						<button
							type="button"
							class="min-h-11 rounded-control border border-danger px-4 text-label font-medium"
							onclick={dryRun}
						>
							{$t('flow.operations.retry')}
						</button>
					{:else if snap.retry === 'execute'}
						<button
							type="button"
							class="min-h-11 rounded-control border border-danger px-4 text-label font-medium"
							onclick={execute}
						>
							{$t('flow.operations.retry')}
						</button>
					{/if}
				</div>
			{/if}

			{#if snap.preview && snap.executed === null}
				<div class="rounded-card border border-line bg-surface p-3">
					<h3 class="text-support font-semibold text-fg">
						{$t('flow.operations.drawer.previewHeading')}
					</h3>
					<p class="mt-1 text-meta font-medium text-warning">
						{$t('flow.operations.drawer.previewNote')}
					</p>
					{@render receiptView(snap.preview, 'flow-ops-preview')}
				</div>

				{#if snap.kind !== 'verify'}
					<div>
						<label for="flow-ops-confirm" class="block text-support font-medium text-fg">
							{snap.kind === 'rebuild'
								? $t('flow.operations.drawer.confirmLabelObject')
								: $t('flow.operations.drawer.confirmLabelDocument')}
						</label>
						<input
							id="flow-ops-confirm"
							class="mt-1 block min-h-11 w-full rounded-control border border-input px-3 font-mono text-label bg-field"
							autocomplete="off"
							spellcheck="false"
							value={snap.confirmText}
							disabled={snap.busy || snap.closed}
							oninput={setConfirm}
						/>
						{#if snap.confirmText !== '' && !snap.confirmMatches}
							<p class="mt-1 text-meta text-danger">
								{$t('flow.operations.drawer.confirmMismatch')}
							</p>
						{/if}
					</div>
					<button
						type="button"
						class="min-h-11 rounded-control bg-danger-soft px-4 text-label font-medium text-danger disabled:bg-surface disabled:text-fg-muted"
						disabled={!snap.canExecute}
						onclick={execute}
						data-testid="flow-ops-drawer-execute"
					>
						{snap.busy
							? $t('flow.operations.drawer.running')
							: snap.kind === 'rebuild'
								? $t('flow.operations.drawer.execute.rebuild')
								: $t('flow.operations.drawer.execute.compact')}
					</button>
				{/if}
			{/if}

			{#if snap.executed}
				<div class="rounded-card border border-line bg-success-soft p-3">
					<h3 class="text-support font-semibold text-fg">
						{$t('flow.operations.drawer.executedHeading')}
					</h3>
					<p class="mt-1 text-meta text-success">
						{$t('flow.operations.drawer.executedNote')}
					</p>
					{@render receiptView(snap.executed, 'flow-ops-executed')}
				</div>
			{/if}
		</div>
	{/if}
</Modal>
