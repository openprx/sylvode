import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Sprint } from '../../src/lib/api/sprints';
import {
	changeMembership,
	cycleGroups,
	groupItems,
	suggestedDates,
	unknownResult,
	unfinishedTarget,
	windowRows,
	type BoardItems,
	type CycleItem
} from '../../src/lib/cycles/page-state';

function cycle(id: string, status: Sprint['status'], end_date: string | null = null): Sprint {
	return {
		id,
		status,
		end_date,
		name: id,
		project_id: 'project',
		created_at: '',
		updated_at: '',
		start_date: null
	};
}
function item(id: string, state: string, other = false): CycleItem {
	return {
		id,
		title: id,
		identifier: id,
		state,
		priority: 'low',
		assignee_id: null,
		labels: [],
		sprints: other ? [{ id: 'parallel', current: true, outcome: null }] : []
	};
}
const planned = cycle('next', 'planned'),
	active = cycle('parallel', 'active'),
	source = cycle('source', 'active');
const ended = cycle('old', 'completed', '2026-11-20'),
	cancelled = cycle('cancel', 'cancelled', '2026-11-27');
const cycles = [ended, source, cancelled, planned, active];

test('group parallel active cycles, planned cycles and both ended statuses by date', () => {
	assert.deepEqual(
		cycleGroups(cycles).map((g) => g.cycles.map((c) => c.id)),
		[['source', 'parallel'], ['next'], ['cancel', 'old']]
	);
	assert.deepEqual(suggestedDates(cycles, new Date('2026-11-20T18:00Z')), {
		start_date: '2026-11-30',
		end_date: '2026-12-13'
	});
});
test('keep workflow order and empty drop targets, retain unconfigured item states', () => {
	const a = item('a', 'review'),
		b = item('b', 'archived');
	assert.deepEqual(
		groupItems([{ key: 'todo' }, { key: 'review' }], [b, a]).map((g) => [
			g.state.key,
			g.items.map((i) => i.id)
		]),
		[
			['todo', []],
			['review', ['a']],
			['archived', ['b']]
		]
	);
});
test('optimistic add displays immediately and rolls back both lists on refusal', async () => {
	const a = item('a', 'todo');
	const before = { backlog: [a], members: [] } satisfies BoardItems;
	const views: BoardItems[] = [];
	await assert.rejects(
		changeMembership(
			before,
			'source',
			[a],
			'add',
			(next) => views.push(next),
			async () => {
				assert.deepEqual(views.at(-1), { members: [a], backlog: [] });
				throw Error('denied');
			}
		),
		/denied/
	);
	assert.equal(views.at(-1), before);
});
test('optimistic remove sends only singly-enrolled items to backlog and restores on failure', async () => {
	const a = item('a', 'todo'),
		b = item('b', 'todo', true);
	const before = { backlog: [], members: [a, b] };
	const views: BoardItems[] = [];
	await assert.rejects(
		changeMembership(
			before,
			'source',
			[a, b],
			'remove',
			(next) => views.push(next),
			async () => {
				assert.deepEqual(views.at(-1), { members: [], backlog: [a] });
				throw Error('denied');
			}
		)
	);
	assert.equal(views.at(-1), before);
	await changeMembership(
		before,
		'source',
		[a, b],
		'move',
		(next) => views.push(next),
		async () => {}
	);
	assert.deepEqual(views.at(-1), { members: [], backlog: [] });
});
test('completion accepts backlog, planned, active and newly created targets only', () => {
	assert.deepEqual(unfinishedTarget('backlog', 'source', cycles), { mode: 'backlog' });
	for (const choice of [planned.id, active.id])
		assert.deepEqual(unfinishedTarget(choice, source.id, cycles), {
			mode: 'sprint',
			target_sprint_id: choice
		});
	for (const choice of [source.id, ended.id, cancelled.id, 'new', 'stale'])
		assert.equal(unfinishedTarget(choice, source.id, cycles), null);
	assert.deepEqual(
		unfinishedTarget('created', source.id, [...cycles, cycle('created', 'planned')]),
		{ mode: 'sprint', target_sprint_id: 'created' }
	);
});
test('legacy closed links stay unknown even when the current work item is finished', () => {
	const a = item('a', 'done', true);
	a.sprints.push({ id: ended.id, current: false, outcome: null });
	assert.equal(unknownResult(a, ended.id), true);
	assert.equal(unknownResult(a, active.id), false);
});
test('500 rows render a bounded window through the last row and clamp when filtered', () => {
	assert.deepEqual(windowRows(500, 0, 320, 48), { first: 0, end: 13 });
	assert.equal(windowRows(500, 12000, 320, 48).first, 247);
	assert.deepEqual(windowRows(500, 24000, 320, 48), { first: 487, end: 500 });
	assert.deepEqual(windowRows(2, 24000, 320, 48), { first: 0, end: 2 });
});
