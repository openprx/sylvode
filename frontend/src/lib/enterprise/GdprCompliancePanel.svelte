<svelte:options runes />

<script lang="ts">
	import { locale, t } from 'svelte-i18n';
	import Download from '@lucide/svelte/icons/download';
	import FileJson from '@lucide/svelte/icons/file-json';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import {
		listGdprRequests,
		requestGdprErasure,
		requestGdprExport,
		type GdprRequest
	} from '#lib/api/enterprise.js';
	import { workspacesApi, type WorkspaceMember } from '#lib/api/workspaces.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import DestructiveDialog from '#lib/ui/dialog/DestructiveDialog.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { buildGdprExportFilename, gdprStatusTone, triggerJsonDownload } from './global.js';

	interface Props {
		workspaceId: string;
	}

	let { workspaceId }: Props = $props();

	const ERASURE_PHRASE = 'ERASE';

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let requests = $state<GdprRequest[]>([]);
	let members = $state<WorkspaceMember[]>([]);
	let selectedSubjectId = $state('');

	let exporting = $state(false);
	let latestExport = $state<GdprRequest | null>(null);

	let erasureOpen = $state(false);
	let erasureConfirmText = $state('');
	let erasing = $state(false);

	const activeLocale = $derived($locale || 'en-US');
	const erasureMatched = $derived(erasureConfirmText.trim() === ERASURE_PHRASE);

	async function loadRequests(): Promise<void> {
		loading = true;
		loadError = null;
		const [reqRes, membersRes] = await Promise.all([
			listGdprRequests(workspaceId),
			workspacesApi.getMembers(workspaceId).catch(() => null)
		]);
		loading = false;
		if (reqRes.code !== 0 || !reqRes.data) {
			loadError = describeResult(reqRes);
			return;
		}
		requests = reqRes.data.items ?? [];
		if (membersRes && membersRes.code === 0 && membersRes.data) {
			members = membersRes.data.items ?? [];
		}
	}

	function downloadRequestJson(request: GdprRequest): void {
		if (!request.export_payload) return;
		const filename = buildGdprExportFilename(request);
		triggerJsonDownload(filename, request.export_payload);
	}

	async function handleExport(): Promise<void> {
		if (exporting) return;
		exporting = true;
		const res = await requestGdprExport(
			workspaceId,
			selectedSubjectId ? { subject_user_id: selectedSubjectId } : undefined
		);
		exporting = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		const created = res.data;
		latestExport = created;
		requests = [created, ...requests.filter((item) => item.id !== created.id)];
		toast.success($t('enterprise.gdpr.exportSuccess'));
		if (created.export_payload) {
			downloadRequestJson(created);
		}
	}

	function openErasureDialog(): void {
		erasureConfirmText = '';
		erasureOpen = true;
	}

	function closeErasureDialog(): void {
		if (erasing) return;
		erasureOpen = false;
		erasureConfirmText = '';
	}

	async function handleConfirmErasure(): Promise<void> {
		if (!erasureMatched || erasing) return;
		erasing = true;
		const res = await requestGdprErasure(
			workspaceId,
			selectedSubjectId ? { subject_user_id: selectedSubjectId } : undefined
		);
		erasing = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		const created = res.data;
		requests = [created, ...requests.filter((item) => item.id !== created.id)];
		erasureOpen = false;
		erasureConfirmText = '';
		toast.success($t('enterprise.gdpr.erasureSuccess'));
	}

	function statusLabel(status: string): string {
		switch (status) {
			case 'completed':
				return $t('enterprise.gdpr.statusCompleted');
			case 'processing':
				return $t('enterprise.gdpr.statusProcessing');
			case 'failed':
				return $t('enterprise.gdpr.statusFailed');
			default:
				return $t('enterprise.gdpr.statusPending');
		}
	}

	function formatTimestamp(iso: string): string {
		const date = new Date(iso);
		if (Number.isNaN(date.getTime())) return iso;
		try {
			return new Intl.DateTimeFormat(activeLocale, {
				dateStyle: 'medium',
				timeStyle: 'short'
			}).format(date);
		} catch {
			return iso;
		}
	}

	function memberLabel(member: WorkspaceMember): string {
		if (member.name && member.email) return `${member.name} (${member.email})`;
		return member.name || member.email || member.user_id;
	}

	$effect(() => {
		void workspaceId;
		void loadRequests();
	});
</script>

<section class="enterprise-card" data-testid="gdpr-compliance-panel">
	<header class="card-head">
		<div class="head-title">
			<ShieldCheck size={18} aria-hidden="true" />
			<h2>{$t('enterprise.gdpr.title')}</h2>
		</div>
		<p class="card-desc">{$t('enterprise.gdpr.subtitle')}</p>
	</header>

	<TipBar tone="neutral">{$t('enterprise.gdpr.secretsStrippedNote')}</TipBar>

	{#if loading}
		<StateBlock kind="loading" thing={$t('enterprise.gdpr.thing')} />
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('enterprise.gdpr.thing')}
			message={loadError}
			action={{ run: () => void loadRequests() }}
		/>
	{:else}
		<div class="controls-row">
			<div class="field-block">
				<label class="field-label" for="gdpr-subject-select">
					{$t('enterprise.gdpr.subjectLabel')}
				</label>
				<select id="gdpr-subject-select" class="select-control" bind:value={selectedSubjectId}>
					<option value="">{$t('enterprise.gdpr.subjectSelf')}</option>
					{#each members as member (member.user_id)}
						<option value={member.user_id}>{memberLabel(member)}</option>
					{/each}
				</select>
			</div>

			<div class="action-buttons">
				<Button
					variant="primary"
					size="sm"
					loading={exporting}
					onclick={() => void handleExport()}
					data-testid="gdpr-export-btn"
				>
					<FileJson size={14} aria-hidden="true" />
					{$t('enterprise.gdpr.exportAction')}
				</Button>
				{#if latestExport?.export_payload}
					<Button
						variant="secondary"
						size="sm"
						onclick={() => {
							if (latestExport) downloadRequestJson(latestExport);
						}}
						data-testid="gdpr-download-latest-btn"
					>
						<Download size={14} aria-hidden="true" />
						{$t('enterprise.gdpr.downloadLatest')}
					</Button>
				{/if}
				<Button
					variant="danger-quiet"
					size="sm"
					onclick={openErasureDialog}
					data-testid="gdpr-erasure-btn"
				>
					<Trash2 size={14} aria-hidden="true" />
					{$t('enterprise.gdpr.erasureAction')}
				</Button>
			</div>
		</div>

		<div class="history-block">
			<h3>{$t('enterprise.gdpr.historyTitle')}</h3>
			{#if requests.length === 0}
				<div class="empty-box">{$t('enterprise.gdpr.historyEmpty')}</div>
			{:else}
				<div class="table-wrap">
					<table class="gdpr-table">
						<thead>
							<tr>
								<th>{$t('enterprise.gdpr.colKind')}</th>
								<th>{$t('enterprise.gdpr.colSubject')}</th>
								<th>{$t('enterprise.gdpr.colStatus')}</th>
								<th>{$t('enterprise.gdpr.colCreated')}</th>
								<th class="col-end">{$t('enterprise.gdpr.colActions')}</th>
							</tr>
						</thead>
						<tbody>
							{#each requests as req (req.id)}
								<tr>
									<td>
										{req.request_kind === 'export'
											? $t('enterprise.gdpr.kindExport')
											: $t('enterprise.gdpr.kindErasure')}
									</td>
									<td class="mono muted">{req.subject_user_id}</td>
									<td>
										<StatusChip tone={gdprStatusTone(req.status)}>
											{statusLabel(req.status)}
										</StatusChip>
									</td>
									<td class="muted">{formatTimestamp(req.created_at)}</td>
									<td class="col-end">
										{#if req.request_kind === 'export' && req.export_payload}
											<Button
												variant="secondary"
												size="sm"
												onclick={() => downloadRequestJson(req)}
											>
												<Download size={14} aria-hidden="true" />
												{$t('enterprise.gdpr.downloadRow')}
											</Button>
										{:else}
											<span class="muted">–</span>
										{/if}
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{/if}
		</div>
	{/if}
</section>

<DestructiveDialog
	open={erasureOpen}
	title={$t('enterprise.gdpr.erasureTitle')}
	confirmLabel={$t('enterprise.gdpr.erasureConfirm')}
	busy={erasing}
	confirmDisabled={!erasureMatched}
	confirmDisabledReason={!erasureMatched ? $t('enterprise.gdpr.erasureMismatch') : undefined}
	onconfirm={handleConfirmErasure}
	onclose={closeErasureDialog}
	testId="gdpr-erasure-dialog"
>
	<div class="dialog-stack">
		<p class="dialog-copy">{$t('enterprise.gdpr.erasureBody')}</p>
		<p class="dialog-prompt">
			{$t('enterprise.gdpr.erasurePrompt', { values: { phrase: ERASURE_PHRASE } })}
		</p>
		<TextField
			label={$t('enterprise.gdpr.erasureInputLabel')}
			placeholder={$t('enterprise.gdpr.erasureInputPlaceholder')}
			bind:value={erasureConfirmText}
			autocomplete="off"
		/>
	</div>
</DestructiveDialog>

<style>
	.enterprise-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.card-head {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-1);
	}
	.head-title {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		color: var(--rf-text);
	}
	h2 {
		margin: 0;
		font-size: var(--rf-size-subhead);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	h3 {
		margin: 0;
		font-size: var(--rf-size-body);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.card-desc {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.controls-row {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-end;
		justify-content: space-between;
		gap: var(--rf-space-4);
	}
	.field-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 16rem;
		flex: 1 1 16rem;
	}
	.field-label {
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.select-control {
		width: 100%;
		height: var(--rf-field-height);
		padding-inline: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-input-border);
		border-radius: var(--rf-radius-input);
		background: var(--rf-input);
		color: var(--rf-text);
		font: inherit;
		font-size: var(--rf-size-body);
	}
	.action-buttons {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.history-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.empty-box {
		padding: var(--rf-space-5);
		border: var(--rf-border-width) dashed var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		text-align: center;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.table-wrap {
		overflow-x: auto;
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
	}
	.gdpr-table {
		width: 100%;
		border-collapse: collapse;
		font-size: var(--rf-size-secondary);
	}
	.gdpr-table th,
	.gdpr-table td {
		padding: var(--rf-space-3) var(--rf-space-4);
		border-bottom: var(--rf-border-width) solid var(--rf-line);
		text-align: start;
		vertical-align: middle;
	}
	.gdpr-table tbody tr:last-child td {
		border-bottom: 0;
	}
	.gdpr-table th {
		background: var(--rf-bg);
		color: var(--rf-secondary);
		font-weight: var(--rf-weight-medium);
		font-size: var(--rf-size-meta);
	}
	.col-end {
		text-align: end;
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
	.muted {
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
	}
	.dialog-stack {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.dialog-copy {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.dialog-prompt {
		margin: 0;
		color: var(--rf-text);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
	}
</style>
