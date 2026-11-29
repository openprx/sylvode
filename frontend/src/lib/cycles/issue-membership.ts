import type { Sprint, SprintStatus } from '#lib/api/sprints.js';

export type CycleInfo = Pick<Sprint, 'id' | 'name' | 'status' | 'start_date' | 'end_date'>;

export interface CycleMembership extends CycleInfo {
	current: boolean;
	outcome: 'completed' | 'carried_over' | 'removed' | 'cancelled' | null;
	added_at: string;
	removed_at: string | null;
	carried_from: string | null;
	carried_to: string | null;
}

export function groupMemberships(rows: CycleMembership[]) {
	const current = rows.filter((row) => row.current);
	const history = rows.filter((row) => !row.current);
	const count = new Set(
		rows.filter((row) => row.current || row.outcome !== null).map((row) => row.id)
	).size;
	return { current, history, count };
}

export function openCycle(status: SprintStatus) {
	return status === 'planned' || status === 'active';
}

export interface MembershipChange {
	cycle: CycleInfo;
	join: boolean;
	at: string;
}

// The pending projection is discarded on refusal. The confirmed array stays untouched.
export function projectMembership(rows: CycleMembership[], change: MembershipChange | null) {
	if (!change) return rows;
	const { cycle, join, at } = change;
	const existing = rows.find((row) => row.id === cycle.id && row.current);
	if (join && !existing) {
		return [
			{
				...cycle,
				current: true,
				added_at: at,
				removed_at: null,
				outcome: null,
				carried_from: null,
				carried_to: null
			},
			...rows
		];
	}
	if (!join && existing) {
		return [
			{ ...existing, current: false, removed_at: at, outcome: 'removed' as const },
			...rows.filter((row) => row !== existing)
		];
	}
	return rows;
}

export async function persistMembership(
	change: MembershipChange,
	display: (change: MembershipChange | null) => void,
	write: () => Promise<void>,
	refresh: () => Promise<boolean>
) {
	display(change);
	try {
		await write();
	} catch (error) {
		display(null);
		throw error;
	}
	// The write succeeded. Keep its projection until the authoritative read succeeds.
	if (await refresh()) display(null);
}

const day = 86_400_000;

export function suggestedDates(now = new Date()) {
	const start = new Date(now);
	do {
		start.setUTCDate(start.getUTCDate() + 1);
	} while (start.getUTCDay() === 0 || start.getUTCDay() === 6);
	return {
		start_date: start.toISOString().slice(0, 10),
		end_date: new Date(+start + 13 * day).toISOString().slice(0, 10)
	};
}

export function daysLeft(end: string, now = new Date()) {
	return Math.max(
		0,
		Math.round((Date.parse(end) - Date.parse(now.toISOString().slice(0, 10))) / day)
	);
}

export type Unfinished = { mode: 'backlog' } | { mode: 'sprint'; target_sprint_id: string };

export function completionChoice(
	sourceId: string,
	cycles: CycleInfo[],
	targetId: string
): Unfinished | null {
	if (!targetId) return { mode: 'backlog' };
	const target = cycles.find((c) => c.id === targetId && c.id !== sourceId && openCycle(c.status));
	return target ? { mode: 'sprint', target_sprint_id: target.id } : null;
}
