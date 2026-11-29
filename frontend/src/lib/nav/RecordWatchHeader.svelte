<svelte:options runes />

<script lang="ts">
	import type { BusinessEvent, FormRecord, FormRecordComment } from '#lib/api/forms.js';
	import { latestWatchActivity } from './watching.svelte';
	import WatchControl from './WatchControl.svelte';

	let {
		record,
		formKey,
		comments,
		events,
		formatDate
	}: {
		record: FormRecord;
		formKey: string;
		comments: FormRecordComment[];
		events: BusinessEvent[];
		formatDate: (value: string) => string;
	} = $props();

	const recordComments = $derived(comments.filter((c) => c.record_id === record.id));
	const recordEvents = $derived(
		events.filter(
			(e) =>
				e.aggregate_id === record.id &&
				e.project_id === record.project_id &&
				(e.aggregate_type === 'form_record' || e.aggregate_type === `form.${formKey}`)
		)
	);
	const cutoff = $derived(
		latestWatchActivity([
			record.updated_at,
			...recordComments.map((c) => c.updated_at),
			...recordEvents.map((e) => e.created_at)
		])
	);
	const comment = $derived(recordComments.find((c) => c.updated_at === cutoff));
	const event = $derived(recordEvents.find((e) => e.created_at === cutoff));
</script>

<WatchControl
	ws={record.workspace_id}
	kind="record"
	id={record.id}
	title={record.title}
	seenUntil={cutoff}
	header
/>
{#if cutoff && (comment || event)}
	<p class="text-meta text-fg-muted">
		<time datetime={cutoff}>{formatDate(cutoff)}</time>
		<span class="line-clamp-2 break-words">{comment?.body ?? event?.event_type}</span>
	</p>
{/if}
