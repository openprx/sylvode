<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { locale, t } from 'svelte-i18n';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import RotateCcw from '@lucide/svelte/icons/rotate-ccw';
	import {
		canReplayJob,
		jobStatusTone,
		listInstallationJobs,
		replayInstallationJob,
		type PluginJobRun,
		type PluginJobStatus
	} from '#lib/api/extensions-external.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import { shortDate } from './index-logic';

	interface Props {
		workspaceId: string;
		installationId: string;
	}

	type JobFilter = 'all' | PluginJobStatus;
	const STATUS_FILTERS: readonly JobFilter[] = [
		'all',
		'pending',
		'running',
		'completed',
		'failed',
		'dead_letter'
	];

	let { workspaceId, installationId }: Props = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let statusFilter = $state<JobFilter>('all');
	let jobs = $state.raw<PluginJobRun[]>([]);
	let replayingId = $state<string | null>(null);
	let loadToken = 0;

	const lang = $derived($locale ?? 'zh');

	const KNOWN_EVENT_TYPES = new Set([
		'record.created',
		'record.updated',
		'record.deleted',
		'form.submitted',
		'webhook.received',
		'schedule.tick',
		'manual',
		'action.invoked'
	]);

	function eventTypeLabel(eventType: string): string {
		if (KNOWN_EVENT_TYPES.has(eventType)) {
			const key = `market.external.jobs.eventTypes.${eventType}`;
			const translated = $t(key);
			if (translated !== key) return translated;
		}
		return eventType.replace(/[._-]+/g, ' ');
	}

	async function loadJobs(ws = workspaceId, instId = installationId, filter = statusFilter) {
		const token = ++loadToken;
		loading = true;
		loadError = null;
		const res = await listInstallationJobs(ws, instId, {
			status: filter === 'all' ? undefined : filter,
			limit: 50
		});
		if (token !== loadToken) return;
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res);
			return;
		}
		jobs = res.data.jobs ?? [];
	}

	async function handleReplay(job: PluginJobRun) {
		if (replayingId) return;
		replayingId = job.id;
		const res = await replayInstallationJob(workspaceId, installationId, job.id);
		replayingId = null;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		const updated = res.data;
		jobs = jobs.map((item) => (item.id === updated.id ? updated : item));
		toast.success($t('market.external.jobs.replayedToast', { values: { key: updated.job_key } }));
	}

	$effect(() => {
		const ws = workspaceId;
		const instId = installationId;
		const filter = statusFilter;
		untrack(() => {
			void loadJobs(ws, instId, filter);
		});
		return () => {
			loadToken += 1;
		};
	});
</script>

<div class="space-y-4 pt-2" data-testid="installation-jobs-tab">
	<div class="flex flex-wrap items-center justify-between gap-2">
		<div
			class="flex flex-wrap items-center gap-1.5"
			role="group"
			aria-label={$t('market.external.jobs.filterAria')}
		>
			{#each STATUS_FILTERS as filter (filter)}
				<button
					type="button"
					aria-pressed={statusFilter === filter}
					onclick={() => (statusFilter = filter)}
					class="rounded-full border px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {statusFilter ===
					filter
						? 'border-primary bg-primary text-on-primary'
						: 'border-line bg-raised text-fg-muted hover:border-line-strong hover:text-fg'}"
				>
					{$t(`market.external.jobs.status.${filter}`)}
				</button>
			{/each}
		</div>

		<Button variant="secondary" size="sm" onclick={() => void loadJobs()} disabled={loading}>
			<RefreshCw size={13} aria-hidden="true" />
			{$t('market.external.jobs.refresh')}
		</Button>
	</div>

	{#if loading}
		<p class="text-support text-fg-muted">{$t('market.loading')}</p>
	{:else if loadError}
		<StateBlock kind="loadFailed" message={loadError} action={{ run: () => void loadJobs() }} />
	{:else if jobs.length === 0}
		<p
			class="rounded-card border border-dashed border-line bg-surface p-4 text-support text-fg-muted"
		>
			{$t('market.external.jobs.empty')}
		</p>
	{:else}
		<ul class="space-y-2.5">
			{#each jobs as job (job.id)}
				<li
					class="space-y-2 rounded-card border border-line bg-surface p-3.5"
					data-job-id={job.id}
					data-job-status={job.status}
				>
					<div class="flex flex-wrap items-start justify-between gap-2">
						<div class="min-w-0 space-y-1">
							<div class="flex flex-wrap items-center gap-2">
								<StatusChip tone={jobStatusTone(job.status)}>
									{$t(`market.external.jobs.status.${job.status}`)}
								</StatusChip>
								<code class="mono text-support font-semibold text-fg">{job.job_key}</code>
								<span class="text-meta text-fg-muted">{eventTypeLabel(job.event_type)}</span>
							</div>
							<div class="flex flex-wrap items-center gap-3 text-meta text-fg-muted">
								<span>
									{$t('market.external.jobs.attempts', {
										values: { attempts: job.attempts, max: job.max_attempts }
									})}
								</span>
								<span>
									{$t('market.external.jobs.updatedAt', {
										values: { when: shortDate(job.updated_at, lang) }
									})}
								</span>
								<span class="mono">
									{$t('market.external.jobs.idempotencyKey', {
										values: { key: job.idempotency_key }
									})}
								</span>
							</div>
						</div>

						{#if canReplayJob(job.status)}
							<Button
								variant="secondary"
								size="sm"
								loading={replayingId === job.id}
								onclick={() => void handleReplay(job)}
								data-testid={`job-replay-btn-${job.id}`}
							>
								<RotateCcw size={13} aria-hidden="true" />
								{$t('market.external.jobs.replayAction')}
							</Button>
						{/if}
					</div>

					{#if job.last_error}
						<div
							class="rounded-control border border-line bg-danger-soft px-3 py-2 text-meta text-danger"
						>
							<span class="font-medium">{$t('market.external.jobs.lastErrorLabel')}: </span>
							<span class="mono break-all">{job.last_error}</span>
						</div>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</div>

<style>
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
