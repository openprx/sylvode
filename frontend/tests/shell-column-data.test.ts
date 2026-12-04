/**
 * Column data loading: each list loads and fails on its own, 403 is its own state, a newer
 * request wins, and a loaded list is not requested again unless forced (`column-data.svelte.ts`).
 *
 * Run standalone: `bun tests/shell-column-data.test.ts`
 */
import { Suite, assertDeepEqual, assertEqual, finish } from './support/harness';
import { installRuneModules } from './shell-rune-loader';

await installRuneModules();
const { ColumnData, loadFromResult } = await import('../src/lib/shell/column/column-data.svelte');
const { SpacesStore } = await import('../src/lib/spaces/store.svelte');
type Apis = import('../src/lib/shell/column/column-data.svelte').ColumnApis;
type SpaceResponse = import('../src/lib/api/spaces').SpaceResponse;
type MountResponse = import('../src/lib/api/spaces').MountResponse;

const suite = new Suite('shell-column-data');
const ok = <T>(data: T) => ({ code: 0, message: 'ok', data });
const fail = (code: number) => ({ code, message: 'no', data: null });
const page = <T>(items: T[]) =>
	ok({ items, total: items.length, page: 1, per_page: 100, total_pages: 1 });

function apis(over: Partial<Apis> = {}): { apis: Apis; calls: string[] } {
	const calls: string[] = [];
	return {
		calls,
		apis: {
			workspaces: async () => (calls.push('workspaces'), page([{ id: 'w1', name: 'North' }])),
			forms: async (p) => (calls.push(`forms:${p}`), page([{ id: 'f1', name: 'Orders' }])),
			...over
		} as Apis
	};
}

suite.check('loadFromResult: ready, forbidden, failed', () => {
	const pick = (d: { items: number[] }) => ({ items: d.items, total: null });
	assertEqual(loadFromResult(ok({ items: [1] }), pick).status, 'ready', 'ready');
	assertEqual(loadFromResult(fail(403), pick).status, 'forbidden', '403');
	assertEqual(loadFromResult(fail(500), pick).status, 'error', '500');
	assertEqual(loadFromResult(null, pick).status, 'error', 'null');
});

await suite.checkAsync('lists load on their own and are cached', async () => {
	const { apis: a, calls } = apis();
	const data = new ColumnData(a);
	assertEqual(data.workspaces.status, 'idle', 'idle first');
	await data.loadWorkspaces();
	await data.loadWorkspaces();
	assertEqual(data.workspaces.status, 'ready', 'ready');
	assertEqual(data.workspaces.items[0].name, 'North', 'items');
	await data.loadForms('p1');
	assertEqual(data.formsOf('p1').items[0].id, 'f1', 'forms');
	assertEqual(data.formsOf('p9').status, 'idle', 'other project untouched');
	await data.loadForms('p1');
	assertDeepEqual(calls, ['workspaces', 'forms:p1'], 'no repeat requests');
	await data.loadForms('p1', true);
	assertEqual(calls.filter((c) => c === 'forms:p1').length, 2, 'force reloads');
});

await suite.checkAsync(
	'one failed list does not touch the others; failure can be retried',
	async () => {
		let formCalls = 0;
		const { apis: a } = apis({
			forms: async () => (++formCalls === 1 ? fail(500) : page([{ id: 'f1', name: 'Orders' }])),
			workspaces: async () => fail(403)
		});
		const data = new ColumnData(a);
		await Promise.all([data.loadWorkspaces(), data.loadForms('p1')]);
		assertEqual(data.workspaces.status, 'forbidden', 'workspaces forbidden');
		assertEqual(data.formsOf('p1').status, 'error', 'forms failed');
		await data.loadForms('p1');
		assertEqual(data.formsOf('p1').status, 'ready', 'retry after failure succeeds without force');
		assertEqual(data.workspaces.status, 'forbidden', 'the other list is untouched');
	}
);

await suite.checkAsync('a thrown request is an error, not an unhandled rejection', async () => {
	const { apis: a } = apis({
		workspaces: async () => {
			throw new Error('network');
		}
	});
	const data = new ColumnData(a);
	await data.loadWorkspaces();
	assertEqual(data.workspaces.status, 'error', 'error');
});

await suite.checkAsync('only the newest request stores its result', async () => {
	const resolvers: Array<(items: Array<{ id: string; name: string }>) => void> = [];
	const { apis: a } = apis({
		forms: () => new Promise((resolve) => resolvers.push((items) => resolve(page(items))))
	});
	const data = new ColumnData(a);
	const first = data.loadForms('p1');
	const second = data.loadForms('p1', true);
	assertEqual(data.formsOf('p1').status, 'loading', 'loading');
	resolvers[1]([{ id: 'new', name: 'New' }]);
	await second;
	resolvers[0]([{ id: 'old', name: 'Old' }]);
	await first;
	assertEqual(data.formsOf('p1').items[0].id, 'new', 'stale response dropped');
});

suite.check('apps count: unknown until set', () => {
	const data = new ColumnData(apis().apis);
	assertEqual(data.appsCountOf('p1'), null, 'unknown');
	data.setAppsCount('p1', 2);
	assertEqual(data.appsCountOf('p1'), 2, 'set');
	data.setAppsCount('p1', null);
	assertEqual(data.appsCountOf('p1'), null, 'reset');
});

await suite.checkAsync(
	'spaces store: deduplicates in-flight loads, caches by workspace, supports sync mount updates and refresh',
	async () => {
		let calls = 0;
		const resolvers: Array<() => void> = [];
		const sampleSpace: SpaceResponse = {
			id: 's1',
			workspace_id: 'w1',
			parent_id: null,
			path: ['s1'],
			depth: 1,
			node_kind: 'space',
			slug: 's1',
			name: 'Store 1',
			icon: 'store',
			inherit_acl: true,
			is_system_root: false,
			region_code: 'global',
			default_locale: null,
			position: 0,
			properties: {},
			created_at: '2026-12-01T00:00:00Z',
			updated_at: '2026-12-01T00:00:00Z',
			archived_at: null
		};
		const sampleMount: MountResponse = {
			id: 'm1',
			workspace_id: 'w1',
			space_id: 's1',
			module_kind: 'work_items',
			target_id: null,
			mount_mode: 'owned',
			position: 0,
			enabled: true,
			regions: ['global'],
			locales: [],
			config: {},
			created_at: '2026-12-01T00:00:00Z',
			updated_at: '2026-12-01T00:00:00Z'
		};
		const store = new SpacesStore(async () => {
			calls += 1;
			await new Promise<void>((resolve) => resolvers.push(resolve));
			return ok({ spaces: [sampleSpace], mounts: [sampleMount] });
		});

		const p1 = store.load('w1');
		const p2 = store.load('w1');
		assertEqual(calls, 1, 'concurrent loads deduplicated');
		assertEqual(store.state('w1').status, 'loading', 'loading state');
		resolvers.shift()?.();
		await Promise.all([p1, p2]);
		assertEqual(store.state('w1').status, 'ready', 'ready');
		assertEqual(store.state('w1').spaces.length, 1, 'spaces stored');

		await store.load('w1');
		assertEqual(calls, 1, 'cached ready state skips reload');

		store.upsertMount('w1', { ...sampleMount, enabled: false });
		assertEqual(store.state('w1').mounts[0].enabled, false, 'sync mount toggle');
		store.removeMount('w1', 'm1');
		assertEqual(store.state('w1').mounts.length, 0, 'sync mount detach');

		const ref = store.refresh('w1');
		assertEqual(calls, 2, 'refresh forces reload');
		assertEqual(store.state('w1').status, 'ready', 'keeps rendered data while refreshing');
		resolvers.shift()?.();
		await ref;
		assertEqual(store.state('w1').mounts.length, 1, 'refreshed mounts restored');

		store.invalidate('w1');
		assertEqual(store.state('w1').status, 'idle', 'invalidate resets workspace');
	}
);

finish(suite.result());
