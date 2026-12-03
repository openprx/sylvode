<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import type { Sprint } from '#lib/api/sprints.js';
	import ProgressBar from '#lib/ui/progress-bar/ProgressBar.svelte';
	import type { Stats } from './page-api';

	let { cycle, stats }: { cycle: Sprint; stats: Stats } = $props();
	const tiles = [
		'committed_at_start',
		'added_after_start',
		'removed',
		'carried_in',
		'completed',
		'remaining'
	] as const;
	const points = $derived(stats.burndown);
	const max = $derived(Math.max(1, stats.committed_at_start, ...points.map((p) => p.scope)));
	const first = $derived(points[0]?.day ?? '');
	const last = $derived(cycle.end_date ?? points.at(-1)?.day ?? first);
	const days = $derived(Math.max(1, (Date.parse(last) - Date.parse(first)) / 86400000));
	const x = (day: string) => 34 + ((Date.parse(day) - Date.parse(first)) / 86400000 / days) * 404;
	const y = (v: number) => 106 - (92 * v) / max;
	const line = (field: 'scope' | 'remaining') =>
		points.map((p) => x(p.day) + ',' + y(p[field])).join(' ');
</script>

<section class="grid gap-5">
	<div class="grid gap-3">
		<ProgressBar
			label={$t('cyclePage.progress')}
			value={stats.completion_pct}
			valueText={$t('cycles.completedLabel', {
				values: { done: stats.completed, total: stats.completed + stats.remaining }
			})}
		/>
		<p class="flex flex-wrap items-center gap-2">
			<span
				class="rounded-control px-2 py-1 font-medium"
				class:bg-success-soft={stats.health === 'on_track'}
				class:bg-warning-soft={stats.health === 'at_risk'}
				class:bg-danger-soft={stats.health === 'off_track'}>{$t('cyclePage.' + stats.health)}</span
			>
			<span class="text-fg-muted"
				>{$t('cyclePage.healthReason', {
					values: { remaining: stats.remaining, days: stats.days_left }
				})}</span
			>
		</p>
	</div>
	<dl
		class="grid grid-cols-2 gap-px overflow-hidden rounded-card border border-line bg-line sm:grid-cols-3 xl:grid-cols-6"
	>
		{#each tiles as tile (tile)}<div class="bg-raised p-3">
				<dt class="text-support text-fg-muted">{$t('cyclePage.' + tile)}</dt>
				<dd class="mt-1 text-title font-semibold tabular-nums">{stats[tile]}</dd>
			</div>{/each}
	</dl>
	<figure class="grid gap-2 rounded-card border border-line p-4">
		<figcaption class="font-semibold">{$t('cyclePage.chart')}</figcaption>
		{#if points.length}
			<div class="flex flex-wrap gap-4 text-support">
				{#each ['scope', 'remaining', 'ideal'] as kind (kind)}<span class="key"
						><i class={kind}></i>{$t('cyclePage.' + kind)}</span
					>{/each}
			</div>
			<svg viewBox="0 0 452 130" class="w-full" role="img" aria-label={$t('cyclePage.chart')}>
				{#each [max, 0] as tick (tick)}<line
						x1="34"
						x2="438"
						y1={y(tick)}
						y2={y(tick)}
						class="gridline"
					/><text x="28" y={y(tick) + 3} text-anchor="end">{tick}</text>{/each}
				<line x1="34" x2="438" y1={y(stats.committed_at_start)} y2={y(0)} class="ideal" />
				{#each ['scope', 'remaining'] as field (field)}
					<polyline points={line(field === 'scope' ? 'scope' : 'remaining')} class={field} />
					{#if points.length === 1}<circle
							cx={x(first)}
							cy={y(field === 'scope' ? points[0].scope : points[0].remaining)}
							r="2"
							class={field}
						/>{/if}
				{/each}
				<text x="34" y="124">{first}</text><text x="438" y="124" text-anchor="end">{last}</text>
			</svg>
			<details>
				<summary>{$t('cyclePage.daily')}</summary>
				<table class="w-full text-start tabular-nums">
					<thead
						><tr
							>{#each ['day', 'scope', 'remaining'] as col (col)}<th>{$t('cyclePage.' + col)}</th
								>{/each}</tr
						></thead
					>
					<tbody
						>{#each points as point (point.day)}<tr
								><td>{point.day}</td><td>{point.scope}</td><td>{point.remaining}</td></tr
							>{/each}</tbody
					>
				</table>
			</details>
		{:else}<p class="text-fg-muted">{$t('cyclePage.noDays')}</p>{/if}
	</figure>
</section>

<style>
	.key {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.key i {
		width: 1.25rem;
		border-top: 2px solid currentColor;
	}
	.scope {
		color: var(--rf-chart-1);
		stroke: currentColor;
	}
	.remaining {
		color: var(--rf-chart-2);
		stroke: currentColor;
	}
	.ideal {
		color: var(--rf-secondary);
		stroke: currentColor;
		stroke-dasharray: 4 4;
	}
	.key .ideal {
		border-top-style: dashed;
	}
	polyline,
	line {
		fill: none;
		stroke-width: 2;
		vector-effect: non-scaling-stroke;
	}
	.gridline {
		stroke: var(--rf-line);
		stroke-width: 1;
	}
	text {
		fill: var(--rf-secondary);
		font-size: var(--rf-size-caption);
	}
	th,
	td {
		text-align: start;
	}
</style>
