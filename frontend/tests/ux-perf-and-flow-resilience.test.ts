import { test } from 'node:test';
import assert from 'node:assert/strict';
import { get } from 'svelte/store';
import { apiClient } from '../src/lib/api/client';
import { projectsApi, type Project } from '../src/lib/api/projects';
import { clearWorkspacesListCache, workspacesApi, type Workspace } from '../src/lib/api/workspaces';
import { clearFlowMetadataCache, flowApi, type FlowObjectView } from '../src/lib/api/flow';
import { createProjectOptionsStore } from '../src/lib/stores/project-options';
import { FlowObjectRepository } from '../src/lib/flow/object-repository';
import { LoroObjectSession } from '../src/lib/flow/object-session';
import { flowErrorI18nKey, isOriginNotAllowlisted } from '../src/lib/flow/errors';
import type { FlowError } from '../src/lib/flow/types';
import {
	FakeCollabServer,
	FakeConnectivity,
	MockWebSocket,
	OBJECT_ID,
	WORKSPACE_ID,
	freshIndexedDb,
	installFakes,
	objectView,
	tick,
	OUTBOX_DB
} from './support/collab-fakes';
import { IndexedDbOutboxStore } from '../src/lib/flow/outbox';

function deferred<T>() {
	let resolve!: (value: T) => void;
	return { promise: new Promise<T>((done) => (resolve = done)), resolve };
}

function makeProject(workspaceId: string, id: string, name: string): Project {
	return {
		id,
		workspace_id: workspaceId,
		name,
		key: id.toUpperCase(),
		type_key: 'general',
		type_settings: {},
		created_at: '',
		updated_at: ''
	};
}

function makeWorkspace(id: string, name: string): Workspace {
	return {
		id,
		slug: id,
		name,
		created_at: '',
		updated_at: ''
	};
}

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json' }
	});
}

test('ensureWorkspaceLoaded fetches only the requested workspace and merges without clobbering others', async () => {
	const oldWorkspaces = workspacesApi.list;
	const oldProjects = projectsApi.list;
	const fetchedWorkspaces: string[] = [];
	let workspaceListCalls = 0;

	workspacesApi.list = async () => {
		workspaceListCalls++;
		return {
			code: 0,
			message: 'ok',
			data: {
				items: [makeWorkspace('ws-1', 'Alpha'), makeWorkspace('ws-2', 'Beta')],
				total: 2,
				page: 1,
				per_page: 100,
				total_pages: 1
			}
		};
	};

	const ws1Gate = deferred<Awaited<ReturnType<typeof projectsApi.list>>>();
	let ws1Version = 1;
	projectsApi.list = async (workspaceId) => {
		fetchedWorkspaces.push(workspaceId);
		if (workspaceId === 'ws-1' && ws1Version === 1) {
			ws1Version++;
			return ws1Gate.promise;
		}
		if (workspaceId === 'ws-1') {
			return {
				code: 0,
				message: 'ok',
				data: {
					items: [makeProject('ws-1', 'p-1b', 'Alpha Renamed')],
					total: 1,
					page: 1,
					per_page: 100,
					total_pages: 1
				}
			};
		}
		return {
			code: 0,
			message: 'ok',
			data: {
				items: [makeProject('ws-2', 'p-2', 'Beta One')],
				total: 1,
				page: 1,
				per_page: 100,
				total_pages: 1
			}
		};
	};

	const store = createProjectOptionsStore();
	try {
		store.selectUser('user-1');

		// Concurrent calls for the same workspace deduplicate into 1 request and never call workspacesApi.list().
		const [firstPromise, secondPromise] = [
			store.ensureWorkspaceLoaded('ws-1'),
			store.ensureWorkspaceLoaded('ws-1')
		];
		ws1Gate.resolve({
			code: 0,
			message: 'ok',
			data: {
				items: [makeProject('ws-1', 'p-1', 'Alpha One')],
				total: 1,
				page: 1,
				per_page: 100,
				total_pages: 1
			}
		});
		const [first, second] = await Promise.all([firstPromise, secondPromise]);
		assert.deepEqual(
			first.map((p) => p.id),
			['p-1']
		);
		assert.deepEqual(
			second.map((p) => p.id),
			['p-1']
		);
		assert.equal(workspaceListCalls, 0);
		assert.deepEqual(fetchedWorkspaces, ['ws-1']);
		// Partial single-workspace load must not claim all workspaces are loaded.
		assert.equal(get(store).loaded, false);

		// Load a second workspace and verify entries merge cleanly.
		await store.ensureWorkspaceLoaded('ws-2');
		assert.deepEqual(
			get(store)
				.items.map((p) => p.id)
				.sort(),
			['p-1', 'p-2']
		);

		// Force-refreshing ws-1 replaces only ws-1 entries and keeps ws-2 intact.
		await store.ensureWorkspaceLoaded('ws-1', true);
		assert.deepEqual(
			get(store)
				.items.map((p) => p.id)
				.sort(),
			['p-1b', 'p-2']
		);
		assert.equal(workspaceListCalls, 0);
	} finally {
		workspacesApi.list = oldWorkspaces;
		projectsApi.list = oldProjects;
	}
});

test('ensureLoaded prioritizes active workspace and enforces bounded concurrency of 2', async () => {
	const oldWorkspaces = workspacesApi.list;
	const oldProjects = projectsApi.list;
	const workspaces = ['ws-a', 'ws-b', 'ws-c', 'ws-d', 'ws-e', 'ws-f'].map((id) =>
		makeWorkspace(id, id.toUpperCase())
	);
	const startOrder: string[] = [];
	let activeRequests = 0;
	let maxConcurrent = 0;

	workspacesApi.list = async () => ({
		code: 0,
		message: 'ok',
		data: { items: workspaces, total: workspaces.length, page: 1, per_page: 100, total_pages: 1 }
	});
	projectsApi.list = async (workspaceId) => {
		startOrder.push(workspaceId);
		activeRequests++;
		maxConcurrent = Math.max(maxConcurrent, activeRequests);
		await tick(15);
		activeRequests--;
		return {
			code: 0,
			message: 'ok',
			data: {
				items: [makeProject(workspaceId, `proj-${workspaceId}`, `Project ${workspaceId}`)],
				total: 1,
				page: 1,
				per_page: 100,
				total_pages: 1
			}
		};
	};

	const store = createProjectOptionsStore();
	try {
		store.selectUser('user-bounded');
		const items = await store.ensureLoaded(false, { priorityWorkspaceId: 'ws-e' });
		assert.equal(items.length, 6);
		assert.equal(startOrder[0], 'ws-e', 'priority workspace fetched first');
		assert.ok(maxConcurrent <= 2, `expected concurrency <= 2, observed ${maxConcurrent}`);
		assert.equal(get(store).loaded, true);
	} finally {
		workspacesApi.list = oldWorkspaces;
		projectsApi.list = oldProjects;
	}
});

test('workspacesApi.list deduplicates in-flight calls, caches briefly, and invalidates on mutation or auth epoch change', async () => {
	const oldFetch = globalThis.fetch;
	clearWorkspacesListCache();
	apiClient.beginAuthSession();

	let listFetches = 0;
	const listGate = deferred<Response>();

	globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
		const url = String(input);
		const method = init?.method ?? 'GET';
		if (method === 'GET' && url.endsWith('/api/v1/workspaces')) {
			listFetches++;
			if (listFetches === 1) return listGate.promise;
			return jsonResponse({
				code: 0,
				message: 'ok',
				data: {
					items: [makeWorkspace(`ws-${listFetches}`, `Workspace ${listFetches}`)],
					total: 1,
					page: 1,
					per_page: 100,
					total_pages: 1
				}
			});
		}
		if (method === 'POST' && url.endsWith('/api/v1/workspaces')) {
			return jsonResponse({ code: 0, message: 'ok', data: makeWorkspace('ws-new', 'New') });
		}
		return jsonResponse({ code: 404, message: 'not found', data: null }, 404);
	}) as typeof fetch;

	try {
		const p1 = workspacesApi.list();
		const p2 = workspacesApi.list();
		assert.equal(listFetches, 1, 'concurrent list calls share a single HTTP request');
		listGate.resolve(
			jsonResponse({
				code: 0,
				message: 'ok',
				data: {
					items: [makeWorkspace('ws-1', 'Workspace 1')],
					total: 1,
					page: 1,
					per_page: 100,
					total_pages: 1
				}
			})
		);
		const [r1, r2] = await Promise.all([p1, p2]);
		assert.equal(r1.code, 0);
		assert.equal(r2.data?.items[0].id, 'ws-1');

		// Repeat call hits TTL cache.
		const cached = await workspacesApi.list();
		assert.equal(listFetches, 1);
		assert.equal(cached.data?.items[0].id, 'ws-1');

		// Workspace mutation clears cache.
		await workspacesApi.create({ slug: 'ws-new', name: 'New' });
		const afterMutation = await workspacesApi.list();
		assert.equal(listFetches, 2);
		assert.equal(afterMutation.data?.items[0].id, 'ws-2');

		// Auth session epoch change invalidates cache.
		apiClient.beginAuthSession();
		const afterAuthChange = await workspacesApi.list();
		assert.equal(listFetches, 3);
		assert.equal(afterAuthChange.data?.items[0].id, 'ws-3');
	} finally {
		globalThis.fetch = oldFetch;
		clearWorkspacesListCache();
	}
});

test('flowApi metadata/list and FlowObjectRepository.get deduplicate concurrent reads and clear on auth/feature mutation', async () => {
	const oldFetch = globalThis.fetch;
	clearFlowMetadataCache();
	apiClient.beginAuthSession();

	const counts = {
		capabilities: 0,
		scope: 0,
		listObjects: 0,
		getObject: 0
	};
	const capGate = deferred<Response>();
	const scopeGate = deferred<Response>();
	const listGate = deferred<Response>();
	const objGate = deferred<Response>();

	globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
		const url = String(input);
		const method = init?.method ?? 'GET';
		if (method === 'GET' && url.endsWith('/api/v2/flow/capabilities')) {
			counts.capabilities++;
			if (counts.capabilities === 1) return capGate.promise;
			return jsonResponse({ code: 0, message: 'ok', data: { personal_writes: true } });
		}
		if (method === 'GET' && url.endsWith('/api/v2/flow/workspaces/ws-1/scope')) {
			counts.scope++;
			if (counts.scope === 1) return scopeGate.promise;
			return jsonResponse({
				code: 0,
				message: 'ok',
				data: { scope: { id: 'scope-1', kind: 'workspace', lifecycle_status: 'active' }, roots: [] }
			});
		}
		if (method === 'PUT' && url.endsWith('/api/v1/workspaces/ws-1/features/flow')) {
			return jsonResponse({
				code: 0,
				message: 'ok',
				data: {
					flow_enabled: true,
					default_member_level: 'edit',
					bridge_enabled: true,
					authz_epoch: 2,
					updated_at: null,
					updated_by: null,
					event_id: 'ev-1'
				}
			});
		}
		if (method === 'GET' && url.includes('/api/v2/flow/scopes/scope-1/objects')) {
			counts.listObjects++;
			if (counts.listObjects === 1) return listGate.promise;
			return jsonResponse({ code: 0, message: 'ok', data: { items: [] } });
		}
		if (method === 'GET' && url.endsWith('/api/v2/flow/objects/obj-1')) {
			counts.getObject++;
			if (counts.getObject === 1) return objGate.promise;
			return jsonResponse({
				code: 0,
				message: 'ok',
				data: { ...objectView(), id: 'obj-1' } as unknown as FlowObjectView
			});
		}
		return jsonResponse({ code: 404, message: 'not found', data: null }, 404);
	}) as typeof fetch;

	try {
		const c1 = flowApi.getCapabilities();
		const c2 = flowApi.getCapabilities();
		const s1 = flowApi.getWorkspaceScope('ws-1');
		const s2 = flowApi.getWorkspaceScope('ws-1');
		const l1 = flowApi.listObjects('scope-1', { object_type: 'page', limit: 100 });
		const l2 = flowApi.listObjects('scope-1', { object_type: 'page', limit: 100 });

		const repo = new FlowObjectRepository();
		const o1 = repo.get('obj-1');
		const o2 = repo.get('obj-1');
		const o3 = repo.get('obj-1');

		assert.equal(counts.capabilities, 1);
		assert.equal(counts.scope, 1);
		assert.equal(counts.listObjects, 1);
		assert.equal(counts.getObject, 1, '3 concurrent repository.get calls fire 1 HTTP GET');

		capGate.resolve(jsonResponse({ code: 0, message: 'ok', data: { personal_writes: false } }));
		scopeGate.resolve(
			jsonResponse({
				code: 0,
				message: 'ok',
				data: { scope: { id: 'scope-1', kind: 'workspace', lifecycle_status: 'active' }, roots: [] }
			})
		);
		listGate.resolve(jsonResponse({ code: 0, message: 'ok', data: { items: [] } }));
		objGate.resolve(
			jsonResponse({ code: 0, message: 'ok', data: { ...objectView(), id: 'obj-1' } })
		);

		const [capA, capB, scopeA, scopeB, listA, listB, objA, objB, objC] = await Promise.all([
			c1,
			c2,
			s1,
			s2,
			l1,
			l2,
			o1,
			o2,
			o3
		]);
		assert.equal(capA.code, 0);
		assert.equal(capB.code, 0);
		assert.equal(scopeA.data?.scope.id, 'scope-1');
		assert.equal(scopeB.data?.scope.id, 'scope-1');
		assert.equal(listA.code, 0);
		assert.equal(listB.code, 0);
		assert.equal(objA.data?.id, 'obj-1');
		assert.equal(objB.data?.id, 'obj-1');
		assert.equal(objC.data?.id, 'obj-1');

		// Repeat capabilities + workspace scope hit TTL cache.
		await flowApi.getCapabilities();
		await flowApi.getWorkspaceScope('ws-1');
		assert.equal(counts.capabilities, 1);
		assert.equal(counts.scope, 1);

		// Feature mutation invalidates both scope and capabilities caches.
		await flowApi.setFeatureFlags('ws-1', { enabled: true, idempotency_key: 'k-1' });
		await flowApi.getWorkspaceScope('ws-1');
		await flowApi.getCapabilities();
		assert.equal(counts.scope, 2);
		assert.equal(counts.capabilities, 2);

		// Auth epoch change invalidates both caches.
		apiClient.beginAuthSession();
		await flowApi.getWorkspaceScope('ws-1');
		await flowApi.getCapabilities();
		assert.equal(counts.scope, 3);
		assert.equal(counts.capabilities, 3);
	} finally {
		globalThis.fetch = oldFetch;
		clearFlowMetadataCache();
	}
});

test('collab/tickets 403 origin_not_allowlisted fails fast with zero retries on session and concurrent repository.open', async () => {
	const server = new FakeCollabServer();
	const restore = await installFakes(server);
	const connectivity = new FakeConnectivity();
	let ticketCalls = 0;
	const seenErrors: FlowError[] = [];

	const session = new LoroObjectSession(
		{
			onSnapshot: () => {},
			onAccepted: () => {},
			onFlowError: (error) => seenErrors.push(error)
		},
		{
			createTicket: async () => {
				ticketCalls++;
				return {
					code: 403,
					message: 'origin is not allowlisted for collab',
					data: null,
					error_code: 'forbidden',
					details: { reason: 'origin_not_allowlisted' }
				};
			}
		},
		{ connectivity }
	);

	const handle = {
		objectId: OBJECT_ID,
		documentId: '22222222-2222-4222-8222-222222222222',
		scopeId: WORKSPACE_ID,
		objectType: 'page' as const,
		object: objectView() as unknown as FlowObjectView
	};

	try {
		let caught: FlowError | null = null;
		try {
			await session.connect(handle);
		} catch (error) {
			caught = error as FlowError;
		}
		assert.ok(caught, 'connect must reject immediately on 403 origin_not_allowlisted');
		assert.equal(caught.code, 'forbidden');
		assert.equal(caught.recoverable, false);
		assert.equal(isOriginNotAllowlisted(caught), true);
		assert.equal(flowErrorI18nKey(caught), 'flow.error.origin_not_allowlisted');
		assert.equal(ticketCalls, 1, 'createTicket called exactly once (no automatic retries)');
		assert.equal(MockWebSocket.instances.length, 0, 'no WebSocket opened on 403');
		assert.equal(seenErrors.length, 1);

		// Even after waiting and firing an online event, permanent 403 must not auto-retry.
		connectivity.goOnline();
		await tick(40);
		assert.equal(ticketCalls, 1, 'no retry after online event or timer');

		// Repository-level test: concurrent open() calls also fail fast on 403 without re-issuing ticket.
		const idb = await freshIndexedDb();
		const outboxStore = await IndexedDbOutboxStore.open(idb, OUTBOX_DB);
		assert.ok(outboxStore);
		const oldCreateTicket = flowApi.createTicket;
		let repoTicketCalls = 0;
		const ticketGate = deferred<Awaited<ReturnType<typeof flowApi.createTicket>>>();
		flowApi.createTicket = async () => {
			repoTicketCalls++;
			return ticketGate.promise;
		};
		const repo = new FlowObjectRepository({
			outboxStore,
			session: { connectivity }
		});
		const obj = {
			...(objectView() as unknown as FlowObjectView),
			permitted_actions: ['view', 'comment', 'edit']
		};
		try {
			const open1 = repo.open({
				scopeId: WORKSPACE_ID,
				objectId: OBJECT_ID,
				signal: new AbortController().signal,
				object: obj
			});
			const open2 = repo.open({
				scopeId: WORKSPACE_ID,
				objectId: OBJECT_ID,
				signal: new AbortController().signal,
				object: obj
			});
			ticketGate.resolve({
				code: 403,
				message: 'origin is not allowlisted for collab',
				data: null,
				error_code: 'forbidden',
				details: { reason: 'origin_not_allowlisted' }
			});
			const [res1, res2] = await Promise.allSettled([open1, open2]);
			assert.equal(res1.status, 'rejected');
			assert.equal(res2.status, 'rejected');
			assert.equal(
				repoTicketCalls,
				1,
				'concurrent repository.open calls share 1 ticket attempt and do not retry'
			);
			assert.equal(isOriginNotAllowlisted(res1.reason as FlowError), true);
			assert.equal(isOriginNotAllowlisted(res2.reason as FlowError), true);
		} finally {
			flowApi.createTicket = oldCreateTicket;
		}
	} finally {
		await session.dispose();
		restore();
	}
});
