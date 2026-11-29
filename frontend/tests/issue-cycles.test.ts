import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
	completionChoice,
	groupMemberships,
	persistMembership,
	projectMembership,
	suggestedDates,
	type CycleMembership,
	type MembershipChange
} from '../src/lib/cycles/issue-membership';

const first: CycleMembership = {
	id: 'a',
	name: 'First',
	status: 'active',
	start_date: null,
	end_date: null,
	current: true,
	outcome: null,
	added_at: '2026-11-29T08:00:00Z',
	removed_at: null,
	carried_from: null,
	carried_to: null
};
const second = { ...first, id: 'b', name: 'Next', status: 'planned' as const };
const at = '2026-11-29T12:00:00Z';
const removed: CycleMembership = { ...first, current: false, outcome: 'removed', removed_at: at };
const legacy: CycleMembership = { ...removed, id: 'legacy', status: 'completed', outcome: null };

test('history keeps repeated intervals and unknown results, counting distinct known cycles', () => {
	const result = groupMemberships([first, second, removed, legacy]);
	assert.deepEqual(result.current, [first, second]);
	assert.deepEqual(result.history, [removed, legacy]);
	assert.equal(result.count, 2);
	assert.equal(groupMemberships([legacy]).count, 0);
});

for (const join of [true, false]) {
	test(`optimistic ${join ? 'join' : 'removal'} rolls back on a refused write`, async () => {
		const before = [first, removed, legacy];
		const change: MembershipChange = { join, cycle: join ? second : first, at };
		let visible = before;
		await assert.rejects(
			persistMembership(
				change,
				(pending) => {
					visible = projectMembership(before, pending);
				},
				async () => {
					assert.deepEqual(
						groupMemberships(visible).current.map((s) => s.id),
						join ? ['b', 'a'] : []
					);
					throw new Error('refused');
				},
				() => {
					throw new Error('unexpected refresh');
				}
			),
			/refused/
		);
		assert.deepEqual(visible, before);
	});
}

test('an acknowledged write stays visible on refresh failure and yields to freshly read history on success', async () => {
	const change = { cycle: second, join: true, at };
	for (const refreshed of [false, true]) {
		const shown: (MembershipChange | null)[] = [];
		await persistMembership(
			change,
			(pending) => {
				shown.push(pending);
			},
			async () => {},
			async () => refreshed
		);
		assert.deepEqual(shown, refreshed ? [change, null] : [change]);
	}
});

test('unfinished items go to backlog or another planned/active cycle, including a newly created target', () => {
	const cycles = [
		first,
		second,
		{ ...first, id: 'parallel' },
		{ ...first, id: 'closed', status: 'cancelled' as const }
	];
	assert.deepEqual(completionChoice(first.id, cycles, ''), { mode: 'backlog' });
	for (const target of ['b', 'parallel'])
		assert.deepEqual(completionChoice('a', cycles, target), {
			mode: 'sprint',
			target_sprint_id: target
		});
	for (const target of ['a', 'closed', 'new'])
		assert.equal(completionChoice('a', cycles, target), null);
	assert.deepEqual(completionChoice('a', [...cycles, { ...second, id: 'created' }], 'created'), {
		mode: 'sprint',
		target_sprint_id: 'created'
	});
});

test('Friday quick-create uses the next UTC weekday and a fortnight inclusive', () => {
	assert.deepEqual(suggestedDates(new Date('2026-11-27T23:59:00Z')), {
		start_date: '2026-11-30',
		end_date: '2026-12-13'
	});
});
