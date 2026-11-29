import assert from 'node:assert/strict';
import { test } from 'node:test';
import { IDBFactory } from 'fake-indexeddb';
import {
	BackgroundRuntime,
	type BackgroundFrame,
	type Notice
} from '../src/lib/notifications/plugin-events/runtime';
import {
	holdLeader,
	audible,
	coordinate,
	channelName
} from '../src/lib/notifications/plugin-events/coordination';
import {
	type Binding,
	type RecordEvent,
	type Check,
	tuple
} from '../src/lib/notifications/plugin-events/types';
import { Handles } from '../src/lib/notifications/plugin-events/handles';
import { ApiClient } from '../src/lib/api/client';
import { eventsApi } from '../src/lib/notifications/plugin-events/api';
import { readEvents } from '../src/lib/notifications/plugin-events/stream';
import {
	createHostDispatcher,
	hostContext,
	type HostTransportResult
} from '../src/lib/plugins/host-methods';

const binding: Binding = {
	project_id: 'c2d4',
	package_id: '91aa',
	key: 'order_alerts',
	version: '1.0.0',
	name: 'Order alerts',
	generation: 7,
	package_sha256: 'pkg',
	web_sha256: 'web',
	contribution: {
		id: 'alerts',
		kind: 'background',
		slot: 'workspace.background',
		label: 'Order alerts',
		view: 'background'
	},
	grants: ['ui.display', 'read:orders', 'events:order_events', 'ui.notify'],
	subscriptions: [{ id: 'order_events', read: 'orders' }],
	kinds: [
		{
			key: 'paid',
			subscription: 'order_events',
			label: { en: 'Paid', zh: '已支付' },
			sound: 'chime_up',
			templates: [
				{
					id: 'default',
					en: 'Order {order_no} paid · {total_amount}',
					zh: '订单 {order_no} 已支付 · {total_amount}'
				}
			]
		}
	],
	preference: { hidden: false }
};
const event: RecordEvent = {
	id: '5f0c',
	project_id: 'c2d4',
	key: 'order_alerts',
	package_id: '91aa',
	generation: 7,
	subscription: 'order_events',
	read: 'orders',
	rule: 'a71e',
	kind: 'paid',
	sound: 'chime_up',
	write: 'changed',
	form_key: 'order',
	record_id: '0d93',
	field: 'status',
	from: 'served',
	to: 'paid',
	transition: null,
	by_me: false,
	at: '2026-11-29T10:12:03.120Z'
};
const allowed: Check = {
	allowed: true,
	title: 'Order 1024 · Table 7',
	values: { order_no: '1024', total_amount: '¥128.00' }
};
function gate<T>() {
	let done!: (value: T) => void;
	const promise = new Promise<T>((resolve) => (done = resolve));
	return { done, promise };
}
function fixture(check: (item: ReturnType<typeof tuple>) => Promise<Check> = async () => allowed) {
	let time = 0,
		current = true,
		frames: BackgroundFrame[] = [];
	const notices: Notice[] = [],
		messages: { name: string; data: { handle: string } }[] = [];
	const runtime = new BackgroundRuntime({
		current: () => current,
		check,
		now: () => time,
		frames: (f) => (frames = f),
		display: (n) => notices.push(n)
	});
	runtime.resume([binding]);
	function receive(e = event) {
		runtime.receive(e);
	}
	function ready(index = 0) {
		const frame = frames[index];
		frame.ready((name, data) => messages.push({ name, data: data as { handle: string } }));
		return frame;
	}
	return {
		runtime,
		receive,
		ready,
		notices,
		messages,
		frames: () => frames,
		advance: (ms: number) => (time += ms),
		leave: () => {
			current = false;
			runtime.dispose();
		}
	};
}

test('one delivery issues a single-use handle scoped to its frame, including after eviction', async () => {
	const f = fixture();
	f.receive();
	const old = f.ready();
	await Promise.resolve();
	const { handle } = f.messages[0].data;
	assert.match(handle, /^h_[\w-]{22}$/);
	const second = { ...binding, key: 'other' };
	f.runtime.resume([binding, second]);
	f.receive({ ...event, key: 'other' });
	const other = f.ready(1);
	await Promise.resolve();
	const invalid = { ok: false, code: 'invalid_params' };
	assert.deepEqual(await other.notify({ handle }), invalid);
	assert.deepEqual(await old.notify({}), invalid);
	assert.deepEqual(await old.notify({ handle }), { ok: true, result: { shown: true } });
	assert.deepEqual(await old.notify({ handle }), invalid);
	f.receive();
	await Promise.resolve();
	const last = f.messages.at(-1)!.data.handle;
	old.close();
	assert.deepEqual(await old.notify({ handle: last }), invalid);
	const expiring = f.messages[1].data.handle;
	f.advance(60000);
	assert.deepEqual(await other.notify({ handle: expiring }), invalid);
});

test('mute and zero volume show the approved notice without playing the rule tone', async () => {
	for (const prefs of [
		{ muted: true, volume: 70 },
		{ muted: false, volume: 0 }
	]) {
		const checked: ReturnType<typeof tuple>[] = [];
		const f = fixture(async (item) => {
			checked.push(item);
			return allowed;
		});
		f.receive();
		const frame = f.ready();
		await Promise.resolve();
		assert.deepEqual(await frame.notify({ handle: f.messages[0].data.handle, sound: true }), {
			ok: true,
			result: { shown: true }
		});
		assert.deepEqual(checked, [tuple(event), tuple(event)]);
		assert.equal(f.notices[0].template.en, binding.kinds[0].templates[0].en);
		assert.equal(f.notices[0].tone, 'chime_up');
		assert.equal(audible(f.notices[0].tone, prefs), false);
		assert.equal(audible(f.notices[0].tone, { muted: false, volume: 70 }), true);
	}
});

test('switching scope clears boot and display work even when an allowed check completes late', async () => {
	const waiting = gate<Check>();
	const boot = fixture(() => waiting.promise);
	boot.receive();
	boot.advance(2001);
	boot.ready();
	boot.leave();
	waiting.done(allowed);
	await Promise.resolve();
	assert.equal(boot.messages.length, 0);
	assert.equal(boot.frames().length, 0);
	const result = gate<Check>();
	let checks = 0;
	const f = fixture(async () => (++checks === 1 ? allowed : result.promise));
	f.receive();
	const frame = f.ready();
	await Promise.resolve();
	const notify = frame.notify({ handle: f.messages[0].data.handle });
	f.leave();
	result.done(allowed);
	await notify;
	assert.equal(f.notices.length, 0);
});

test('reset and aged queues recheck before delivery and a generation change retires the frame', async () => {
	const checks: ReturnType<typeof tuple>[] = [];
	const f = fixture(async (item) => {
		checks.push(item);
		return { allowed: false };
	});
	f.receive();
	f.runtime.pause(true);
	f.runtime.resume([binding]);
	f.ready();
	await Promise.resolve();
	assert.deepEqual(checks, [tuple(event)]);
	assert.deepEqual(
		f.messages.map((m) => m.name),
		['reset']
	);
	f.runtime.pause();
	f.receive();
	f.runtime.resume([{ ...binding, generation: 8 }]);
	assert.equal(f.frames().length, 0);
	assert.deepEqual(checks, [tuple(event)]);
});

test('boot overflow delivers a silent reset and a binding starts only on a matching event', () => {
	const f = fixture();
	f.receive({ ...event, read: 'order_events' });
	assert.equal(f.frames().length, 0);
	for (let i = 0; i < 17; i++) f.receive();
	f.ready();
	assert.deepEqual(
		f.messages.map((m) => m.name),
		['reset']
	);
});

test('exclusive browser leadership is shared per user and workspace and transfers on release', async () => {
	const db = new IDBFactory();
	const entered: string[] = [];
	function tab(label: string, user: string, ws: string) {
		const started = gate<void>(),
			stop = gate<void>();
		const controller = new AbortController();
		const finished = holdLeader(
			undefined,
			user,
			ws,
			controller.signal,
			async () => {
				entered.push(label);
				started.done();
				await stop.promise;
			},
			undefined,
			db
		);
		return {
			started: started.promise,
			finished,
			stop: () => {
				controller.abort();
				stop.done();
			}
		};
	}
	const a = tab('a', 'u', 'w');
	await a.started;
	const b = tab('b', 'u', 'w'),
		c = tab('c', 'u', 'else'),
		d = tab('d', 'v', 'w');
	await Promise.all([c.started, d.started]);
	assert.deepEqual(entered.slice().sort(), ['a', 'c', 'd']);
	a.stop();
	await b.started;
	b.stop();
	c.stop();
	d.stop();
	await Promise.all([a.finished, b.finished, c.finished, d.finished]);
});

test('background method restrictions, grants and request budget follow the contract', async () => {
	const context = hostContext(
		{ ...binding, contribution: { ...binding.contribution, form_key: null, route: null } },
		{ projectName: '', locale: 'en', theme: 'light' }
	);
	assert.deepEqual([context.form, context.record, context.route], [null, null, null]);
	const host = createHostDispatcher({
		context: () => context,
		grants: () => binding.grants.filter((g) => g !== 'ui.notify'),
		transport: async () => {
			throw Error('unexpected transport');
		}
	});
	for (const method of ['amount.preview', 'amount.apply', 'host.navigate'] as const)
		assert.deepEqual(await host.handle(method, method, {}), {
			ok: false,
			code: 'method_unavailable'
		});
	assert.deepEqual(await host.handle('notify', 'host.notify', {}), { ok: false, code: 'denied' });
	for (let i = 4; i < 60; i++)
		assert.equal((await host.handle(String(i), 'host.context', {})).ok, true);
	assert.deepEqual(await host.handle('limit', 'host.context', {}), {
		ok: false,
		code: 'rate_limited'
	});
});

test('SSE chunks preserve a contract event, a silent reset, and a terminal revocation', async () => {
	const bytes = new TextEncoder().encode(
		': keep-alive\r\n\r\nevent: plugin_event\r\ndata: ' +
			JSON.stringify(event) +
			'\r\n\r\nevent: reset\ndata: {}\n\nevent: revoked\ndata: {"reason":"session"}\n\n'
	);
	const stream = new ReadableStream<Uint8Array>({
		start(c) {
			for (const b of bytes) c.enqueue(Uint8Array.of(b));
			c.close();
		}
	});
	const seen: unknown[] = [];
	await readEvents(stream, (name, data) => {
		seen.push([name, data]);
		return name !== 'revoked';
	});
	assert.deepEqual(seen, [
		['plugin_event', event],
		['reset', {}],
		['revoked', { reason: 'session' }]
	]);
});

test('a field denied before frame readiness drops a newly received event', async () => {
	let readable = true;
	const checked: ReturnType<typeof tuple>[] = [];
	const f = fixture(async (item) => {
		checked.push(item);
		return readable ? allowed : { allowed: false };
	});
	f.receive();
	f.advance(1);
	readable = false;
	f.ready();
	await Promise.resolve();
	assert.deepEqual(checked, [tuple(event)]);
	assert.deepEqual(f.messages, []);
});

test('a pending frame read is canceled across same-generation rediscovery', async () => {
	const f = fixture(),
		pending = gate<HostTransportResult>();
	f.receive();
	const frame = f.ready();
	const reply = frame.read(() => pending.promise);
	f.runtime.pause();
	f.runtime.resume([binding]);
	assert.equal(f.frames()[0], frame);
	pending.done({ ok: true, result: { field: 'previous' } });
	assert.deepEqual(await reply, { ok: false, code: 'canceled' });
});

test('an unchanged safety rediscovery keeps the frame and its live handle', async () => {
	const f = fixture();
	f.receive();
	const frame = f.ready();
	await Promise.resolve();
	const { handle } = f.messages[0].data;
	const same = { code: 0, data: { workspace_id: 'w', items: [{ ...binding }] } };
	assert.equal(f.runtime.unchanged('w', same), true);
	assert.equal(f.frames()[0], frame);
	assert.deepEqual(await frame.notify({ handle }), { ok: true, result: { shown: true } });
	assert.equal(f.notices.length, 1);
	const changed = { code: 0, data: { workspace_id: 'w', items: [{ ...binding, generation: 8 }] } };
	assert.equal(f.runtime.unchanged('w', changed), false);
	assert.equal(f.runtime.unchanged('w', { ...same, data: { ...same.data, items: [] } }), false);
	assert.equal(f.runtime.unchanged('other', same), false);
	assert.equal(f.runtime.unchanged('w', { code: 403, data: null }), false);
	f.runtime.pause();
	assert.equal(f.runtime.unchanged('w', same), false);
});

test('a refused discovery clears queued records before same-generation reentry', async () => {
	const f = fixture();
	f.receive();
	const frame = f.ready();
	await Promise.resolve();
	f.runtime.pause();
	f.receive();
	let revoked = 0;
	const tabs = { revoked: () => revoked++, invalidate: () => {} };
	assert.equal(f.runtime.applyDiscovery('w', { code: 403, data: null }, tabs), false);
	assert.equal(revoked, 1);
	assert.deepEqual(f.frames(), []);
	assert.deepEqual(await frame.notify({ handle: f.messages[0].data.handle }), {
		ok: false,
		code: 'invalid_params'
	});
	assert.equal(
		f.runtime.applyDiscovery('w', { code: 0, data: { workspace_id: 'w', items: [binding] } }, tabs),
		true
	);
	assert.deepEqual(f.frames(), []);
	f.receive();
	f.ready();
	await Promise.resolve();
	assert.equal(f.messages.length, 2);
});

test(
	'follower invalidation clears visible notices and rejects a pending allowed display',
	{ timeout: 3000 },
	async () => {
		const scope = new AbortController();
		const oldWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
		const oldDocument = Object.getOwnPropertyDescriptor(globalThis, 'document');
		Object.defineProperty(globalThis, 'window', { configurable: true, value: new EventTarget() });
		Object.defineProperty(globalThis, 'document', {
			configurable: true,
			value: Object.assign(new EventTarget(), { hasFocus: () => true, visibilityState: 'visible' })
		});
		const channel = new BroadcastChannel(channelName('user', 'workspace'));
		const started = gate<void>(),
			pending = gate<Check>(),
			cleared = gate<void>(),
			shown = gate<void>();
		const rows: string[] = [];
		let calls = 0;
		try {
			coordinate({
				user: 'user',
				ws: 'workspace',
				signal: scope.signal,
				current: () => true,
				check: async () => {
					if (++calls === 1) return allowed;
					started.done();
					return pending.promise;
				},
				show: (n) => {
					rows.push(n.id);
					shown.done();
				},
				clear: () => {
					rows.length = 0;
					cleared.done();
				},
				play: async () => {},
				end: () => scope.abort()
			});
			const notice = {
				id: event.id,
				tuple: tuple(event),
				label: binding.name,
				template: { en: 'Paid' },
				more: false,
				tone: null
			};
			const message = { type: 'notice', notice, owner: null, expires: Date.now() + 10000 };
			channel.postMessage(message);
			await shown.promise;
			channel.postMessage(message);
			await started.promise;
			channel.postMessage({ type: 'invalidate' });
			await cleared.promise;
			pending.done(allowed);
			await new Promise((resolve) => setTimeout(resolve, 0));
			assert.deepEqual(rows, []);
		} finally {
			scope.abort();
			channel.close();
			for (const [key, original] of [
				['window', oldWindow],
				['document', oldDocument]
			] as const) {
				if (original) Object.defineProperty(globalThis, key, original);
				else Reflect.deleteProperty(globalThis, key);
			}
		}
	}
);

test('idle handle pruning releases the tuple and retains no event field values', () => {
	let now = 1;
	const handles = new Handles(() => now),
		frame = Symbol();
	const first = handles.issue(frame, event);
	const kept = handles.consume(frame, first);
	assert.deepEqual(kept, {
		...tuple(event),
		id: event.id,
		kind: event.kind,
		read: event.read,
		sound: event.sound,
		subscription: event.subscription
	});
	const second = handles.issue(frame, event);
	now += 60000;
	handles.prune();
	now = 1;
	assert.equal(handles.consume(frame, second), undefined);
});

test('rule saves preserve each frozen HTTP conflict code', async () => {
	const original = globalThis.fetch;
	try {
		for (const code of ['stale_binding', 'rule_budget_exceeded', 'request_id_reused']) {
			globalThis.fetch = (async () => Response.json({ code }, { status: 409 })) as typeof fetch;
			const response = await eventsApi.saveRules('p', 'key', 2, 'id', []);
			assert.equal(response.code, 409);
			assert.equal(response.error_code, code);
		}
	} finally {
		globalThis.fetch = original;
	}
});

test('client startup erases stored hidden identities across account changes', () => {
	const keys = ['sv-plugin-hidden:alice:w', 'theme', 'sv-plugin-hidden:bob:w'];
	const oldWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
	const oldStorage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
	Object.defineProperty(globalThis, 'window', { configurable: true, value: new EventTarget() });
	Object.defineProperty(globalThis, 'localStorage', {
		configurable: true,
		value: {
			get length() {
				return keys.length;
			},
			key: (i: number) => keys[i] ?? null,
			getItem: () => null,
			removeItem: (key: string) => keys.splice(keys.indexOf(key), 1)
		}
	});
	try {
		const client = new ApiClient('');
		client.dispose();
		assert.deepEqual(keys, ['theme']);
	} finally {
		for (const [key, original] of [
			['window', oldWindow],
			['localStorage', oldStorage]
		] as const) {
			if (original) Object.defineProperty(globalThis, key, original);
			else Reflect.deleteProperty(globalThis, key);
		}
	}
});
