import { confirmAction } from '#lib/ui/dialog/confirm.js';
import type { Translate } from './rules.js';

export const selectionLimit = 200;

export function confirmMoves(
	t: Translate,
	destination: string,
	sources: string[]
): Promise<boolean> {
	if (!sources.length) return Promise.resolve(true);
	return confirmAction({
		tone: 'neutral',
		title: t('milestones.selection.moveTitle', { values: { name: destination } }),
		body: t('milestones.selection.moveBody', {
			values: { count: sources.length, sources: [...new Set(sources)].join(', ') }
		}),
		confirmLabel: t('milestones.selection.move')
	});
}
