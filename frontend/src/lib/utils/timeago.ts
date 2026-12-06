import { get } from 'svelte/store';
import { t } from 'svelte-i18n';

export type TimeAgoTranslate = (
	key: string,
	options?: { values?: Record<string, string | number> }
) => string;

export function timeAgo(date: string | Date, translate?: TimeAgoTranslate): string {
	const tr = translate ?? get(t);
	const now = new Date();
	const past = new Date(date);
	const diffMs = now.getTime() - past.getTime();
	const diffMin = Math.floor(diffMs / 60000);
	const diffHour = Math.floor(diffMs / 3600000);
	const diffDay = Math.floor(diffMs / 86400000);

	if (diffMin < 1) return tr('common.justNow');
	if (diffMin < 60) return tr('common.minutesAgo', { values: { count: diffMin } });
	if (diffHour < 24) return tr('common.hoursAgo', { values: { count: diffHour } });
	return tr('common.daysAgo', { values: { count: diffDay } });
}
