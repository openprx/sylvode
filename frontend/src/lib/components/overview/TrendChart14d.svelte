<script lang="ts">
	import { t } from 'svelte-i18n';
	import type { TrendDayPoint } from '#lib/api/overview.js';

	interface Props {
		points: readonly TrendDayPoint[];
	}

	let { points }: Props = $props();

	let hoveredIndex = $state<number | null>(null);

	const totalCreated = $derived(points.reduce((sum, p) => sum + p.created, 0));
	const totalCompleted = $derived(points.reduce((sum, p) => sum + p.completed, 0));
	const maxValue = $derived(Math.max(1, ...points.map((p) => Math.max(p.created, p.completed))));

	const W = 420;
	const H = 124;
	const PAD_X = 8;
	const PAD_TOP = 10;
	const PAD_BOTTOM = 22;
	const chartH = H - PAD_TOP - PAD_BOTTOM;

	function barGroupX(index: number): number {
		if (points.length === 0) return PAD_X;
		const step = (W - PAD_X * 2) / points.length;
		return PAD_X + index * step;
	}

	function barStep(): number {
		return points.length > 0 ? (W - PAD_X * 2) / points.length : 28;
	}

	function barHeight(value: number): number {
		if (value <= 0) return 2;
		return Math.max(4, Math.round((value / maxValue) * chartH));
	}

	function shortDate(iso: string): string {
		const parts = iso.split('-');
		return parts.length === 3 ? `${Number(parts[1])}/${Number(parts[2])}` : iso;
	}
</script>

<div class="space-y-3">
	<div class="flex flex-wrap items-center justify-between gap-2 text-meta">
		<div class="flex items-center gap-4">
			<span class="inline-flex items-center gap-1.5 text-fg-muted">
				<span class="h-2.5 w-2.5 rounded-full bg-primary/70"></span>
				{$t('overview.trendCreated')}: <strong class="text-fg">{totalCreated}</strong>
			</span>
			<span class="inline-flex items-center gap-1.5 text-fg-muted">
				<span class="h-2.5 w-2.5 rounded-full bg-success"></span>
				{$t('overview.trendCompleted')}: <strong class="text-fg">{totalCompleted}</strong>
			</span>
		</div>
		{#if hoveredIndex !== null && points[hoveredIndex]}
			{@const pt = points[hoveredIndex]}
			<span class="rounded bg-surface px-2 py-0.5 text-caption text-fg">
				{pt.date} · + {pt.created} / ✓ {pt.completed}
			</span>
		{/if}
	</div>

	<div class="w-full overflow-hidden">
		<svg
			viewBox={`0 0 ${W} ${H}`}
			class="h-32 w-full"
			role="img"
			aria-label={$t('overview.trend14dTitle')}
		>
			<!-- Baseline -->
			<line
				x1={PAD_X}
				y1={PAD_TOP + chartH}
				x2={W - PAD_X}
				y2={PAD_TOP + chartH}
				stroke="var(--rf-line)"
				stroke-width="1"
			/>
			<line
				x1={PAD_X}
				y1={PAD_TOP + chartH / 2}
				x2={W - PAD_X}
				y2={PAD_TOP + chartH / 2}
				stroke="var(--rf-line)"
				stroke-dasharray="3 3"
				stroke-width="1"
				opacity="0.5"
			/>

			{#each points as pt, i (pt.date)}
				{@const step = barStep()}
				{@const x = barGroupX(i)}
				{@const bw = Math.max(4, Math.min(9, step * 0.32))}
				{@const ch = barHeight(pt.created)}
				{@const dh = barHeight(pt.completed)}
				<g
					role="presentation"
					onmouseenter={() => (hoveredIndex = i)}
					onmouseleave={() => (hoveredIndex = null)}
				>
					{#if hoveredIndex === i}
						<rect
							x={x + 1}
							y={PAD_TOP}
							width={Math.max(2, step - 2)}
							height={chartH}
							rx="3"
							fill="var(--rf-hover)"
						/>
					{/if}
					<rect
						x={x + step / 2 - bw - 1}
						y={PAD_TOP + chartH - ch}
						width={bw}
						height={ch}
						rx="2"
						fill="var(--rf-primary)"
						opacity={pt.created > 0 ? 0.72 : 0.16}
					/>
					<rect
						x={x + step / 2 + 1}
						y={PAD_TOP + chartH - dh}
						width={bw}
						height={dh}
						rx="2"
						fill="var(--rf-success)"
						opacity={pt.completed > 0 ? 0.9 : 0.16}
					/>
					{#if i === 0 || i === Math.floor(points.length / 2) || i === points.length - 1}
						<text
							x={x + step / 2}
							y={H - 5}
							text-anchor="middle"
							font-size="10"
							fill="var(--rf-secondary)"
						>
							{shortDate(pt.date)}
						</text>
					{/if}
				</g>
			{/each}
		</svg>
	</div>
</div>
