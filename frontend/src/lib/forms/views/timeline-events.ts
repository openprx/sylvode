import type { BusinessEvent } from '#lib/api/forms.js';
import type { TimelineEventLayout } from '#lib/forms/page-types.js';
import { translate } from '#lib/forms/i18n.js';
import { humanizeKey } from '#lib/forms/ux-helpers.js';
import { csvExportCell } from '#lib/utils/csv.js';
import { eventValue, isRecord } from '#lib/forms/record-format.js';

export const FORM_EVENT_TYPE_KEYS: Readonly<Record<string, string>> = {
	'form.created': 'forms.ux.eventTypes.form.created',
	'form.duplicated': 'forms.ux.eventTypes.form.duplicated',
	'form.created_from_template': 'forms.ux.eventTypes.form.created_from_template',
	'form.updated': 'forms.ux.eventTypes.form.updated',
	'form.archived': 'forms.ux.eventTypes.form.archived',
	'form.restored': 'forms.ux.eventTypes.form.restored',
	'form.view.created': 'forms.ux.eventTypes.form.view.created',
	'form.view.updated': 'forms.ux.eventTypes.form.view.updated',
	'form.view.archived': 'forms.ux.eventTypes.form.view.archived',
	'form.permissions.updated': 'forms.ux.eventTypes.form.permissions.updated',
	'form.attachment.created': 'forms.ux.eventTypes.form.attachment.created',
	'form.attachment.archived': 'forms.ux.eventTypes.form.attachment.archived',
	'form.attachment.restored': 'forms.ux.eventTypes.form.attachment.restored',
	'form.record.created': 'forms.ux.eventTypes.form.record.created',
	'form.record.updated': 'forms.ux.eventTypes.form.record.updated',
	'form.record.recalculated': 'forms.ux.eventTypes.form.record.recalculated',
	'form.record.child_aggregate.updated': 'forms.ux.eventTypes.form.record.child_aggregate.updated',
	'form.record.archived': 'forms.ux.eventTypes.form.record.archived',
	'form.record.restored': 'forms.ux.eventTypes.form.record.restored',
	'form.record.transitioned': 'forms.ux.eventTypes.form.record.transitioned',
	'form.record.relation_changed': 'forms.ux.eventTypes.form.record.relation_changed',
	'form.record.linked': 'forms.ux.eventTypes.form.record.linked',
	'form.record.child_created': 'forms.ux.eventTypes.form.record.child_created',
	'form.record.comment.created': 'forms.ux.eventTypes.form.record.comment.created',
	'form.record.signature.retention_deleted':
		'forms.ux.eventTypes.form.record.signature.retention_deleted',
	'form.record_submitted': 'forms.ux.eventTypes.form.record_submitted',
	'record.created': 'forms.ux.eventTypes.record.created',
	'record.updated': 'forms.ux.eventTypes.record.updated',
	'record.archived': 'forms.ux.eventTypes.record.archived',
	'record.restored': 'forms.ux.eventTypes.record.restored',
	'order.table_changed': 'forms.ux.eventTypes.order.table_changed',
	'print_job.created': 'forms.ux.eventTypes.print_job.created'
};

export function formatFormEventType(
	eventType: string,
	tr: (key: string) => string = translate
): string {
	const key = FORM_EVENT_TYPE_KEYS[eventType];
	if (key) {
		const translated = tr(key);
		if (translated && translated !== key) return translated;
	}
	return humanizeKey(eventType.replace(/\./g, '_')) || eventType;
}

export function timelineEventAggregateKeys(events: BusinessEvent[]): string[] {
	return Array.from(
		new Set(events.map((event) => timelineEventAggregateKey(event)).filter(Boolean))
	);
}

export function timelineEventDateTimeLocal(date: Date): string {
	const localDate = new Date(date.getTime() - date.getTimezoneOffset() * 60_000);

	return localDate.toISOString().slice(0, 16);
}

export function timelineEventLayout(value: unknown): TimelineEventLayout {
	return value === 'detailed' ? 'detailed' : 'summary';
}

export function timelineEventsCsv(events: BusinessEvent[]): string {
	const header = [
		'Event ID',
		'Type',
		'Title',
		'Subtitle',
		'Aggregate Type',
		'Aggregate ID',
		'Actor',
		'Created At',
		'Payload',
		'Metadata',
		'Source'
	]
		.map((cell) => csvExportCell(cell))
		.join(',');

	const rows = events.map((event) =>
		[
			event.id,
			event.event_type,
			timelineEventTitle(event),
			timelineEventSubtitle(event),
			event.aggregate_type,
			event.aggregate_id,
			event.actor_id ?? '',
			event.created_at,
			timelineEventJson(event.payload),
			timelineEventJson(event.metadata),
			timelineEventJson(event.source)
		]
			.map((cell) => csvExportCell(cell))
			.join(',')
	);

	return [header, ...rows].join('\n');
}

export function timelineEventAggregateKey(event: BusinessEvent): string {
	return `${event.aggregate_type}:${event.aggregate_id}`;
}

export function timelineEventTitle(event: BusinessEvent): string {
	return eventValue(event, ['title', 'record_title', 'form_name']) || event.event_type;
}

export function timelineEventSubtitle(event: BusinessEvent): string {
	const actor = event.actor_id ? `${translate('forms.eventActor')} ${event.actor_id}` : '';
	const aggregate = timelineEventAggregateKey(event);

	return actor ? `${aggregate} · ${actor}` : aggregate;
}

export function timelineEventJson(value: unknown): string {
	if (!value || (isRecord(value) && Object.keys(value).length === 0)) return '{}';

	return JSON.stringify(value, null, 2);
}

export function timelineEventDetailsPayload(event: BusinessEvent) {
	return {
		id: event.id,
		event_type: event.event_type,
		created_at: event.created_at,
		aggregate_type: event.aggregate_type,
		aggregate_id: event.aggregate_id,
		actor_id: event.actor_id,
		title: timelineEventTitle(event),
		subtitle: timelineEventSubtitle(event),
		payload: event.payload,
		metadata: event.metadata,
		source: event.source
	};
}

export function timelineEventDetailsJson(event: BusinessEvent): string {
	return JSON.stringify(timelineEventDetailsPayload(event), null, 2);
}

export function timelineEventsDetailsJson(events: BusinessEvent[]): string {
	return JSON.stringify(
		events.map((event) => timelineEventDetailsPayload(event)),
		null,
		2
	);
}

export function timelineEventSearchText(event: BusinessEvent): string {
	return [
		event.id,
		event.event_type,
		event.aggregate_type,
		event.aggregate_id,
		event.actor_id ?? '',
		timelineEventTitle(event),
		timelineEventSubtitle(event),
		timelineEventJson(event.payload),
		timelineEventJson(event.metadata),
		timelineEventJson(event.source)
	]
		.join('\n')
		.toLowerCase();
}

export function eventsByCreatedAt(sourceEvents: BusinessEvent[]): BusinessEvent[] {
	return [...sourceEvents].sort(
		(left, right) => new Date(right.created_at).getTime() - new Date(left.created_at).getTime()
	);
}

export function eventTypes(sourceEvents: BusinessEvent[]): string[] {
	return Array.from(new Set(sourceEvents.map((event) => event.event_type).filter(Boolean))).sort();
}

export function eventActors(sourceEvents: BusinessEvent[]): string[] {
	return Array.from(
		new Set(
			sourceEvents
				.map((event) => event.actor_id)
				.filter((actorId): actorId is string => typeof actorId === 'string' && actorId.length > 0)
		)
	).sort();
}

export function eventAggregates(sourceEvents: BusinessEvent[]): string[] {
	return Array.from(new Set(sourceEvents.map((event) => timelineEventAggregateKey(event)))).sort();
}

export function timelineEventBoundary(value: string): number | null {
	const trimmed = value.trim();

	if (!trimmed) return null;

	const parsed = new Date(trimmed).getTime();

	return Number.isFinite(parsed) ? parsed : null;
}
