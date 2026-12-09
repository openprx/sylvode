<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import Lightbulb from '@lucide/svelte/icons/lightbulb';
	import { governanceExtApi, type AuditReport } from '#lib/api/governance-ext.js';
	import { toast } from '#lib/stores/toast.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';

	const projectId = $derived(page.params.projectId || '');
	const workspaceId = $derived(page.params.workspaceId || '');
	const reportId = $derived(page.params.id || '');

	let loading = $state(true);
	let loadError = $state('');
	let report = $state<AuditReport | null>(null);

	const reportTitle = $derived.by(() => {
		if (report?.id) {
			return $t('pageTitle.auditReportDetailWithId', { values: { id: report.id } });
		}
		return $t('pageTitle.auditReportDetail');
	});

	onMount(() => {
		void load();
	});

	async function load() {
		loading = true;
		loadError = '';
		const res = await governanceExtApi.getProjectAuditReport(projectId, reportId);
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res, get(t)('governanceExt.auditLoadFailed'));
			toast.error(loadError);
			loading = false;
			return;
		}
		report = res.data;
		loading = false;
	}

	function formatDateShort(iso?: string): string {
		if (!iso) return '-';
		const parsed = new Date(iso);
		if (Number.isNaN(parsed.getTime())) return iso;
		return parsed.toLocaleDateString($locale === 'en' ? 'en-US' : 'zh-CN');
	}

	function jsonText(value: unknown): string {
		if (value === null || value === undefined) return '-';
		try {
			return JSON.stringify(value, null, 2);
		} catch {
			return '-';
		}
	}

	interface RatingRow {
		grade: string;
		count: number;
		pct: number;
	}

	const ratingRows = $derived.by((): RatingRow[] => {
		if (!report) return [];
		const dist = report.rating_distribution ?? {};
		const grades = ['S', 'A', 'B', 'C', 'F'];
		const total = grades.reduce((sum, g) => sum + Number(dist[g] ?? 0), 0);
		return grades.map((grade) => {
			const count = Number(dist[grade] ?? 0);
			const pct = total > 0 ? Math.round((count / total) * 100) : 0;
			return { grade, count, pct };
		});
	});

	interface MetricCard {
		key: string;
		label: string;
		display: string;
		pct: number | null;
	}

	function humanizeMetricKey(raw: string): string {
		const map: Record<string, string> = {
			ai_votes: 'uxP4.auditReport.aiMetrics.totalAiVotes',
			total_ai_votes: 'uxP4.auditReport.aiMetrics.totalAiVotes',
			ai_proposals: 'uxP4.auditReport.aiMetrics.aiProposalCount',
			ai_proposal_count: 'uxP4.auditReport.aiMetrics.aiProposalCount',
			human_votes: 'uxP4.auditReport.aiMetrics.humanVotes',
			ai_participation_rate: 'uxP4.auditReport.aiMetrics.aiParticipationRate',
			participation_rate: 'uxP4.auditReport.aiMetrics.aiParticipationRate'
		};
		if (map[raw]) return $t(map[raw]);
		return raw.replace(/_/g, ' ');
	}

	const aiMetrics = $derived.by((): MetricCard[] => {
		const raw = report?.ai_participation_stats;
		if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return [];
		const entries = Object.entries(raw as Record<string, unknown>);
		const out: MetricCard[] = [];
		for (const [key, val] of entries) {
			if (typeof val === 'number' && Number.isFinite(val)) {
				const isRate = key.includes('rate') || key.includes('ratio') || key.includes('percent');
				const pct = isRate
					? Math.min(100, Math.max(0, val <= 1 ? Math.round(val * 100) : Math.round(val)))
					: null;
				out.push({
					key,
					label: humanizeMetricKey(key),
					display: pct !== null ? `${pct}%` : String(val),
					pct
				});
			} else if (typeof val === 'string' && val.trim()) {
				out.push({ key, label: humanizeMetricKey(key), display: val, pct: null });
			}
		}
		return out;
	});

	interface DomainRow {
		name: string;
		total: number;
		approved: number | null;
		pct: number;
	}

	function localizeDomain(raw: string): string {
		const normalized = raw
			.trim()
			.toLowerCase()
			.replace(/[\s-]+/g, '_');
		const key = `uxP4.auditReport.domains.${normalized}`;
		const translated = $t(key);
		return translated === key ? raw : translated;
	}

	const domainRows = $derived.by((): DomainRow[] => {
		const raw = report?.domain_stats;
		if (!raw) return [];
		const rows: Array<{ name: string; total: number; approved: number | null }> = [];
		if (Array.isArray(raw)) {
			for (const item of raw) {
				if (!item || typeof item !== 'object') continue;
				const rec = item as Record<string, unknown>;
				const name = String(rec.domain ?? rec.name ?? rec.key ?? '-');
				const total = Number(
					rec.total ?? rec.total_proposals ?? rec.total_decisions ?? rec.count ?? 0
				);
				const approved =
					rec.approved !== undefined || rec.approved_count !== undefined
						? Number(rec.approved ?? rec.approved_count ?? 0)
						: null;
				rows.push({ name, total, approved });
			}
		} else if (typeof raw === 'object') {
			for (const [name, val] of Object.entries(raw as Record<string, unknown>)) {
				if (typeof val === 'number') {
					rows.push({ name, total: val, approved: null });
				} else if (val && typeof val === 'object') {
					const rec = val as Record<string, unknown>;
					const total = Number(
						rec.total ?? rec.total_proposals ?? rec.total_decisions ?? rec.count ?? 0
					);
					const approved =
						rec.approved !== undefined || rec.approved_count !== undefined
							? Number(rec.approved ?? rec.approved_count ?? 0)
							: null;
					rows.push({ name, total, approved });
				}
			}
		}
		const maxTotal = Math.max(1, ...rows.map((r) => r.total));
		return rows.map((r) => ({
			...r,
			pct:
				r.approved !== null && r.total > 0
					? Math.round((r.approved / r.total) * 100)
					: Math.round((r.total / maxTotal) * 100)
		}));
	});

	const insightItems = $derived.by((): string[] => {
		const raw = report?.key_insights;
		if (!raw) return [];
		if (Array.isArray(raw)) {
			return raw
				.map((item) => {
					if (typeof item === 'string') return item.trim();
					if (item && typeof item === 'object') {
						const rec = item as Record<string, unknown>;
						const text = rec.message ?? rec.summary ?? rec.description ?? rec.title ?? rec.text;
						if (typeof text === 'string' && text.trim()) return text.trim();
					}
					return '';
				})
				.filter(Boolean);
		}
		if (typeof raw === 'object') {
			return Object.entries(raw as Record<string, unknown>)
				.map(([k, v]) => (typeof v === 'string' && v.trim() ? `${k}: ${v.trim()}` : ''))
				.filter(Boolean);
		}
		return [];
	});
</script>

<svelte:head>
	<title>{reportTitle}</title>
</svelte:head>

<div class="mx-auto max-w-6xl space-y-5">
	<div class="rounded-card border border-line bg-raised p-5">
		<div class="flex flex-wrap items-center justify-between gap-3">
			<div>
				<h1 class="text-page font-semibold text-fg">
					{$t('governanceExt.auditDetailTitle')}
				</h1>
				{#if report}
					<p class="mt-1 text-support text-fg-muted">
						{$t('uxP4.auditReport.periodLabel')}{$locale === 'en' ? ': ' : '：'}{formatDateShort(
							report.period_start
						)} –
						{formatDateShort(report.period_end)}
					</p>
				{/if}
			</div>
			<a
				href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/audit-reports', {
					workspaceId,
					projectId
				})}
				class="rounded-control border border-line bg-surface px-3 py-2 text-meta font-medium text-fg hover:bg-raised"
			>
				{$t('governanceExt.backToList')}
			</a>
		</div>
	</div>

	{#if loading}
		<StateBlock kind="loading" thing={$t('governanceExt.auditDetailTitle')} />
	{:else if loadError || !report}
		<StateBlock
			kind="loadFailed"
			thing={$t('governanceExt.auditDetailTitle')}
			message={loadError || undefined}
			action={{ run: () => void load() }}
		/>
	{:else}
		<!-- KPI Summary Row -->
		<div class="grid grid-cols-2 gap-4 md:grid-cols-3 lg:grid-cols-6">
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governanceExt.totalDecisions')}</p>
				<p class="mt-1 text-page font-semibold tabular-nums text-fg">{report.total_proposals}</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governance.status.approved')}</p>
				<p class="mt-1 text-page font-semibold tabular-nums text-success">
					{report.approved_proposals}
				</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governance.status.rejected')}</p>
				<p class="mt-1 text-page font-semibold tabular-nums text-danger">
					{report.rejected_proposals}
				</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('governance.status.vetoed')}</p>
				<p class="mt-1 text-page font-semibold tabular-nums text-danger">
					{report.vetoed_proposals}
				</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('uxP4.auditReport.reviewedProposals')}</p>
				<p class="mt-1 text-page font-semibold tabular-nums text-fg">
					{report.reviewed_proposals}
				</p>
			</div>
			<div class="rounded-card border border-line bg-raised p-4">
				<p class="text-meta text-fg-muted">{$t('uxP4.auditReport.avgRating')}</p>
				<p class="mt-1 text-page font-semibold tabular-nums text-fg">
					{typeof report.avg_review_rating === 'number' && Number.isFinite(report.avg_review_rating)
						? report.avg_review_rating.toFixed(1)
						: '-'}
				</p>
			</div>
		</div>

		<!-- Visual Analysis Cards -->
		<div class="grid grid-cols-1 gap-4 lg:grid-cols-2">
			<!-- Rating Distribution -->
			<section class="rounded-card border border-line bg-raised p-5">
				<h2 class="mb-4 text-subhead font-semibold text-fg">
					{$t('governanceExt.ratingDistribution')}
				</h2>
				<div class="space-y-3">
					{#each ratingRows as row (row.grade)}
						<div class="space-y-1">
							<div class="flex items-center justify-between text-support">
								<span class="font-semibold text-fg">{row.grade}</span>
								<span class="text-meta tabular-nums text-fg-muted">
									{$t('uxP4.auditReport.ratingShare', {
										values: { count: row.count, pct: row.pct }
									})}
								</span>
							</div>
							<div class="bar-track">
								<div class="bar-fill" style:width={`${row.pct}%`}></div>
							</div>
						</div>
					{/each}
				</div>
			</section>

			<!-- AI Participation -->
			<section class="rounded-card border border-line bg-raised p-5">
				<h2 class="mb-4 text-subhead font-semibold text-fg">
					{$t('governanceExt.aiParticipation')}
				</h2>
				{#if aiMetrics.length === 0}
					<p class="text-support text-fg-muted">{$t('uxP4.auditReport.noData')}</p>
				{:else}
					<div class="grid grid-cols-2 gap-3">
						{#each aiMetrics as metric (metric.key)}
							<div class="rounded-control border border-line bg-surface p-3">
								<p class="text-meta text-fg-muted">{metric.label}</p>
								<p class="mt-1 text-subhead font-semibold tabular-nums text-fg">{metric.display}</p>
								{#if metric.pct !== null}
									<div class="bar-track mt-2">
										<div class="bar-fill" style:width={`${metric.pct}%`}></div>
									</div>
								{/if}
							</div>
						{/each}
					</div>
				{/if}
			</section>

			<!-- Domain Stats -->
			<section class="rounded-card border border-line bg-raised p-5">
				<h2 class="mb-4 text-subhead font-semibold text-fg">
					{$t('governanceExt.domainStats')}
				</h2>
				{#if domainRows.length === 0}
					<p class="text-support text-fg-muted">{$t('uxP4.auditReport.noData')}</p>
				{:else}
					<div class="space-y-3">
						{#each domainRows as row (row.name)}
							<div class="space-y-1">
								<div class="flex items-center justify-between gap-2 text-support">
									<span class="font-medium text-fg">{localizeDomain(row.name)}</span>
									<span class="text-meta tabular-nums text-fg-muted">
										{#if row.approved !== null}
											{$t('uxP4.auditReport.domainPassed', {
												values: { approved: row.approved, total: row.total }
											})}
											·
											{$t('uxP4.auditReport.domainPassRate', { values: { rate: row.pct } })}
										{:else}
											{row.total}
										{/if}
									</span>
								</div>
								<div class="bar-track">
									<div class="bar-fill" style:width={`${row.pct}%`}></div>
								</div>
							</div>
						{/each}
					</div>
				{/if}
			</section>

			<!-- Key Insights -->
			<section class="rounded-card border border-line bg-raised p-5">
				<h2 class="mb-4 text-subhead font-semibold text-fg">
					{$t('governanceExt.keyInsights')}
				</h2>
				{#if insightItems.length === 0}
					<p class="text-support text-fg-muted">{$t('uxP4.auditReport.insightsEmpty')}</p>
				{:else}
					<ul class="space-y-2.5">
						{#each insightItems as insight, index (index)}
							<li
								class="flex items-start gap-2.5 rounded-control border border-line bg-surface p-3 text-support text-fg"
							>
								<Lightbulb size={16} class="mt-0.5 shrink-0 text-fg-muted" aria-hidden="true" />
								<span>{insight}</span>
							</li>
						{/each}
					</ul>
				{/if}
			</section>
		</div>

		<!-- Collapsible Technical Details -->
		<details class="rounded-card border border-line bg-raised p-4" data-testid="audit-raw-json">
			<summary class="cursor-pointer text-support font-medium text-fg-muted hover:text-fg">
				{$t('uxP4.auditReport.technicalDetails')}
			</summary>
			<div class="mt-4 grid grid-cols-1 gap-4 lg:grid-cols-2">
				<div>
					<h3 class="mb-1 text-meta font-semibold text-fg-muted">
						{$t('governanceExt.ratingDistribution')}
					</h3>
					<pre
						class="overflow-auto rounded-control bg-surface p-3 font-mono text-meta text-fg">{jsonText(
							report.rating_distribution
						)}</pre>
				</div>
				<div>
					<h3 class="mb-1 text-meta font-semibold text-fg-muted">
						{$t('governanceExt.aiParticipation')}
					</h3>
					<pre
						class="overflow-auto rounded-control bg-surface p-3 font-mono text-meta text-fg">{jsonText(
							report.ai_participation_stats
						)}</pre>
				</div>
				<div>
					<h3 class="mb-1 text-meta font-semibold text-fg-muted">
						{$t('governanceExt.domainStats')}
					</h3>
					<pre
						class="overflow-auto rounded-control bg-surface p-3 font-mono text-meta text-fg">{jsonText(
							report.domain_stats
						)}</pre>
				</div>
				<div>
					<h3 class="mb-1 text-meta font-semibold text-fg-muted">
						{$t('governanceExt.keyInsights')}
					</h3>
					<pre
						class="overflow-auto rounded-control bg-surface p-3 font-mono text-meta text-fg">{jsonText(
							report.key_insights
						)}</pre>
				</div>
			</div>
		</details>
	{/if}
</div>

<style>
	.bar-track {
		height: 8px;
		width: 100%;
		overflow: hidden;
		border-radius: var(--rf-radius-full);
		background: var(--rf-bg);
	}
	.bar-fill {
		height: 100%;
		border-radius: var(--rf-radius-full);
		background: var(--rf-primary);
		transition: width var(--rf-duration-fast) var(--rf-ease-standard);
	}
</style>
