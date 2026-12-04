import type { Sprint } from '#lib/api/sprints.js';
import type { WorkflowStateLike } from '#lib/utils/workflow-state.js';

export interface Membership {
	id: string;
	current: boolean;
	outcome: 'completed' | 'carried_over' | 'removed' | 'cancelled' | null;
}

export interface CycleItem {
	id: string;
	title: string;
	identifier: string;
	state: string;
	priority: string;
	assignee_id: string | null;
	labels: { id: string; name: string; color?: string }[];
	sprints: Membership[];
}

export function isOpen(cycle: Pick<Sprint, 'status'>) {
	return cycle.status === 'planned' || cycle.status === 'active';
}

export function cycleGroups(cycles: Sprint[]) {
	const upcoming = (a: Sprint, b: Sprint) =>
		(a.start_date ?? '~').localeCompare(b.start_date ?? '~');
	return [
		{ key: 'active', cycles: cycles.filter((c) => c.status === 'active').sort(upcoming) },
		{ key: 'planned', cycles: cycles.filter((c) => c.status === 'planned').sort(upcoming) },
		{
			key: 'ended',
			cycles: cycles
				.filter((c) => !isOpen(c))
				.sort((a, b) => (b.end_date ?? '').localeCompare(a.end_date ?? ''))
		}
	];
}

export function suggestedDates(cycles: Sprint[], now = new Date()) {
	const latest = cycles.reduce(
		(day, c) => (c.end_date && c.end_date > day ? c.end_date : day),
		now.toISOString().slice(0, 10)
	);
	const start = new Date(latest + 'T00:00:00Z');
	do {
		start.setUTCDate(start.getUTCDate() + 1);
	} while ([0, 6].includes(start.getUTCDay()));
	const end = new Date(start);
	end.setUTCDate(end.getUTCDate() + 13);
	return { start_date: start.toISOString().slice(0, 10), end_date: end.toISOString().slice(0, 10) };
}

export function groupItems(states: WorkflowStateLike[], items: CycleItem[]) {
	const groups = new Map(states.map((state) => [state.key, { state, items: [] as CycleItem[] }]));
	for (const item of items) {
		const group = groups.get(item.state) ?? { state: { key: item.state }, items: [] };
		group.items.push(item);
		groups.set(item.state, group);
	}
	return [...groups.values()];
}

export function unknownResult(item: CycleItem, id: string) {
	return item.sprints.some((m) => m.id === id && !m.current && m.outcome === null);
}

export function unfinishedTarget(choice: string, source: string, cycles: Sprint[]) {
	if (choice === 'backlog') return { mode: 'backlog' as const };
	if (choice !== source && cycles.some((c) => c.id === choice && isOpen(c)))
		return { mode: 'sprint' as const, target_sprint_id: choice };
	return null;
}

export interface BoardItems {
	members: CycleItem[];
	backlog: CycleItem[];
}

export async function changeMembership(
	before: BoardItems,
	cycle: string,
	issues: CycleItem[],
	direction: 'add' | 'remove' | 'move',
	display: (next: BoardItems) => void,
	persist: () => Promise<void>
) {
	const ids = new Set(issues.map((i) => i.id));
	const members = before.members.filter((i) => !ids.has(i.id));
	const backlog = before.backlog.filter((i) => !ids.has(i.id));
	if (direction === 'add') members.push(...issues);
	if (direction === 'remove')
		backlog.push(...issues.filter((i) => !i.sprints.some((m) => m.current && m.id !== cycle)));
	display({ members, backlog });
	try {
		await persist();
	} catch (error) {
		display(before);
		throw error;
	}
}

export function windowRows(length: number, scroll: number, height: number, rowHeight: number) {
	const count = Math.max(1, Math.ceil(height / rowHeight)) + 6;
	const first = Math.min(
		Math.max(0, length - count),
		Math.max(0, Math.floor(scroll / rowHeight) - 3)
	);
	return { first, end: Math.min(length, first + count) };
}
