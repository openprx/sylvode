<script lang="ts">
	interface Segment {
		label: string;
		value: number;
		colorClass: string;
	}

	interface Props {
		segments?: Segment[];
		/** Simple single-value mode when `segments` is omitted. */
		done?: number;
		total?: number;
		showLegend?: boolean;
		compact?: boolean;
	}

	let { segments, done = 0, total = 0, showLegend = false, compact = false }: Props = $props();

	const effectiveTotal = $derived.by(() => {
		if (segments) return segments.reduce((sum, s) => sum + Math.max(0, s.value), 0);
		return Math.max(0, total);
	});

	const percent = $derived(
		effectiveTotal > 0 ? Math.round((Math.max(0, done) / effectiveTotal) * 100) : 0
	);
</script>

<div class="space-y-1.5">
	<div
		class="flex w-full overflow-hidden rounded-full bg-surface {compact ? 'h-1.5' : 'h-2.5'}"
		role="progressbar"
		aria-valuenow={segments ? effectiveTotal : percent}
		aria-valuemin={0}
		aria-valuemax={segments ? Math.max(effectiveTotal, 1) : 100}
	>
		{#if segments}
			{#if effectiveTotal > 0}
				{#each segments as seg (seg.label)}
					{#if seg.value > 0}
						<div
							class="h-full motion-safe:transition-all {seg.colorClass}"
							style:width={`${(seg.value / effectiveTotal) * 100}%`}
							title={`${seg.label}: ${seg.value}`}
						></div>
					{/if}
				{/each}
			{/if}
		{:else}
			<div
				class="h-full rounded-full bg-success motion-safe:transition-all"
				style:width={`${percent}%`}
			></div>
		{/if}
	</div>

	{#if showLegend && segments}
		<div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-caption text-fg-muted">
			{#each segments as seg (seg.label)}
				<span class="inline-flex items-center gap-1.5">
					<span class="h-2 w-2 rounded-full {seg.colorClass}"></span>
					<span>{seg.label}</span>
					<span class="font-medium text-fg">{seg.value}</span>
				</span>
			{/each}
		</div>
	{/if}
</div>
