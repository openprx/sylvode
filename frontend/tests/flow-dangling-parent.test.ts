/**
 * Client-side defence for unreadable remote updates or snapshots: if importing a remote update or
 * reconnect snapshot fails on the live `LoroDoc`, `FlowObjectRepository` discards the damaged doc,
 * rebuilds a fresh one from the server bootstrap, preserves unsent local edits, and bounds retries.
 *
 * With Loro 1.21+ (which includes upstream cycle validation from `#1417`), forged tree-parent
 * cycles are now rejected cleanly at import time without panicking WASM (`scenarioD` verifies both
 * dangling-parent and parent-cycle rejection). Scenarios A/B/C/E/F/G exercise the client rebuild
 * path against a real `LoroDoc` and `FakeCollabServer` (`tests/support/collab-fakes.ts`).
 *
 * Run standalone: `bun tests/flow-dangling-parent.test.ts`
 */

import { LoroDoc } from 'loro-crdt';
import { Suite, assert, assertEqual, finish, waitFor } from './support/harness';
import {
	FakeCollabServer,
	FakeConnectivity,
	OBJECT_ID,
	OUTBOX_DB,
	WORKSPACE_ID,
	freshIndexedDb,
	installFakes,
	objectView
} from './support/collab-fakes';
import { IndexedDbOutboxStore } from '../src/lib/flow/outbox';
import type { FlowObjectView } from '../src/lib/api/flow';
import type { FlowError } from '../src/lib/flow/types';

const suite = new Suite('flow_dangling_parent_client_recovery');
const GHOST_PEER = '4242';

function seedServer(server: FakeCollabServer): void {
	server.doc.setPeerId(1);
	const root = server.doc.getTree('tree').createNode();
	root.data.set('k', 'root');
	server.doc.getText('body').insert(0, 'base');
	server.doc.commit();
}

/** JSON update by the peer of the server doc's head that creates `x`, `y` under `x` and `q`,
 * then rewrites the move to place `x` below `y` (a parent cycle in its own causal history). */
function cyclicMoveJson(server: FakeCollabServer) {
	const source = server.doc;
	const head = source.frontiers()[0];
	const base = source.export({ mode: 'snapshot' });
	const from = source.version();
	const attacker = new LoroDoc();
	attacker.import(base);
	attacker.setPeerId(head.peer);
	const tree = attacker.getTree('tree');
	const anchor = tree.roots()[0].id;
	const x = tree.createNode(anchor);
	const y = tree.createNode(x.id);
	const q = tree.createNode(anchor);
	attacker.commit();
	tree.move(q.id, y.id);
	tree.move(q.id, x.id);
	attacker.commit();
	const json = attacker.exportJsonUpdates(from, attacker.oplogVersion(), false);
	const last = json.changes[json.changes.length - 1];
	const move = last.ops[last.ops.length - 1] as {
		content: { type: string; target?: string; parent?: string };
	};
	assert(move.content.type === 'move', 'the last op is a move');
	move.content.target = x.id;
	move.content.parent = y.id;
	return json;
}

/** Forces `LoroDoc.prototype.import` on `target` to throw once (simulating an unreadable remote
 * update or snapshot on the live client doc while keeping the server's doc intact for rebuild). */
function injectImportFailureOnce(target: unknown): () => void {
	const proto = LoroDoc.prototype as unknown as { import: (bytes: Uint8Array) => unknown };
	const original = proto.import;
	let armed = true;
	proto.import = function (this: unknown, bytes: Uint8Array) {
		if (armed && this === target) {
			armed = false;
			throw new Error('simulated unreadable remote update');
		}
		return original.call(this, bytes);
	};
	return () => {
		proto.import = original;
	};
}

/** One update by the peer of the server doc's head, depending on the head, that creates a node
 * under a parent that exists nowhere, as JSON: Loro 1.19 refuses it at import. */
function danglingParentJson(server: FakeCollabServer) {
	const source = server.doc;
	const head = source.frontiers()[0];
	const base = source.export({ mode: 'snapshot' });
	const from = source.version();
	const attacker = new LoroDoc();
	attacker.import(base);
	attacker.setPeerId(head.peer);
	const tree = attacker.getTree('tree');
	tree.createNode(tree.roots()[0].id);
	attacker.commit();
	const json = attacker.exportJsonUpdates(from);
	const ghost = json.peers.push(GHOST_PEER) - 1;
	let rewritten = 0;
	for (const change of json.changes) {
		for (const op of change.ops as Array<{ content: { type: string; parent?: string } }>) {
			if (op.content.type === 'create' && op.content.parent !== undefined) {
				op.content.parent = `999999@${ghost}`;
				rewritten += 1;
			}
		}
	}
	assert(rewritten === 1, 'one create rewritten');
	return json;
}

/** An ordinary text edit by another peer on top of the server's head. */
function ordinaryUpdate(server: FakeCollabServer, text: string): Uint8Array {
	const peer = new LoroDoc();
	peer.import(server.doc.export({ mode: 'snapshot' }));
	peer.setPeerId(77);
	const from = peer.version();
	const body = peer.getText('body');
	body.insert(body.length, text);
	peer.commit();
	return peer.export({ mode: 'update', from });
}

async function open() {
	const server = new FakeCollabServer();
	seedServer(server);
	const factory = await freshIndexedDb();
	const restore = await installFakes(server);
	const store = await IndexedDbOutboxStore.open(factory, OUTBOX_DB);
	assert(store, 'fake IndexedDB opens');
	const { FlowObjectRepository } = await import('../src/lib/flow/object-repository');
	const repository = new FlowObjectRepository({
		outboxStore: store,
		session: { connectivity: new FakeConnectivity(), answerTimeoutMs: 1500 },
		offlineSync: { sleep: (ms) => new Promise((r) => setTimeout(r, Math.min(ms, 20))) }
	});
	const entry = await repository.open({
		scopeId: WORKSPACE_ID,
		objectId: OBJECT_ID,
		signal: new AbortController().signal,
		object: objectView() as unknown as FlowObjectView
	});
	// The editor subscribes to the doc's events and rebinds on every generation.
	entry.docGeneration.subscribe(() => {
		entry.doc.subscribe(() => {});
	});
	let flowError: FlowError | null = null;
	entry.flowError.subscribe((value) => (flowError = value));
	const generation = () => {
		let value = 0;
		entry.docGeneration.subscribe((v) => (value = v))();
		return value;
	};
	const close = async () => {
		await repository.close(OBJECT_ID);
		restore();
	};
	return { server, entry, generation, error: () => flowError, close };
}

function usable(doc: LoroDoc): boolean {
	try {
		JSON.stringify(doc.toJSON());
		doc.getTree('tree').nodes();
		return true;
	} catch {
		return false;
	}
}

async function scenarioA(): Promise<void> {
	const { server, entry, generation, error, close } = await open();
	let restoreImport = () => {};
	try {
		const dead = entry.doc as unknown as LoroDoc;
		assertEqual(generation(), 0, 'generation before');
		restoreImport = injectImportFailureOnce(dead);
		server.commitFromPeer(ordinaryUpdate(server, '+hostile'));
		await waitFor(() => generation() >= 1, 'the doc is rebuilt');
		const fresh = entry.doc as unknown as LoroDoc;
		assert(fresh !== dead, 'a new doc replaced the failed one');
		assert(usable(fresh), 'the new doc is usable');
		assertEqual(error(), null, 'no error is shown for a recovered doc');
		// The session is alive and applies the next ordinary update to the new, subscribed doc.
		await waitFor(() => server.connections.size === 1, 'the session reconnected');
		await new Promise((r) => setTimeout(r, 50));
		server.commitFromPeer(ordinaryUpdate(server, '+more'));
		await waitFor(
			() => fresh.getText('body').toString() === 'base+hostile+more',
			'the next update applies to the new doc'
		);
	} finally {
		restoreImport();
		await close();
	}
}

async function scenarioB(): Promise<void> {
	const { server, entry, generation, error, close } = await open();
	let restoreImport = () => {};
	try {
		const dead = entry.doc as unknown as LoroDoc;
		// The unreadable payload arrives on a reconnect snapshot onto the existing subscribed doc.
		server.doc.import(ordinaryUpdate(server, '+snap'));
		server.headSeq += 1;
		restoreImport = injectImportFailureOnce(dead);
		await entry.session.reconnect('stale_frontier');
		await waitFor(() => generation() >= 1, 'the doc is rebuilt after the snapshot');
		assert(entry.doc !== (dead as unknown), 'a new doc replaced the failed one');
		assert(usable(entry.doc as unknown as LoroDoc), 'the new doc is usable');
		assertEqual(error(), null, 'no error is shown for a recovered doc');
	} finally {
		restoreImport();
		await close();
	}
}

async function scenarioC(): Promise<void> {
	const { server, entry, generation, error, close } = await open();
	let restoreImport = () => {};
	try {
		for (let attempt = 1; attempt <= 2; attempt += 1) {
			restoreImport = injectImportFailureOnce(entry.doc);
			server.commitFromPeer(ordinaryUpdate(server, `+fail${attempt}`));
			await waitFor(() => generation() >= attempt, `rebuild ${attempt}`);
			restoreImport();
			restoreImport = () => {};
			await waitFor(() => server.connections.size === 1, `reconnect ${attempt}`);
			await new Promise((r) => setTimeout(r, 50));
		}
		assertEqual(error(), null, 'two rebuilds are not an error');
		restoreImport = injectImportFailureOnce(entry.doc);
		server.commitFromPeer(ordinaryUpdate(server, '+fail3'));
		await waitFor(() => error() !== null, 'the load error after the third failure');
		assertEqual(error()?.code, 'invalid_update', 'the error code');
		assertEqual(
			(error()?.details as { reason?: string } | undefined)?.reason,
			'remote_update_unreadable',
			'the error reason'
		);
		await new Promise((r) => setTimeout(r, 100));
		assertEqual(generation(), 2, 'no third rebuild');
	} finally {
		restoreImport();
		await close();
	}
}

async function scenarioE(): Promise<void> {
	const { server, entry, close } = await open();
	try {
		const session = entry.session as unknown as {
			lastAppliedSeq: number;
			hooks: {
				onAccepted: (notice: unknown) => void;
				onSnapshot: (payload: unknown) => void;
				onImportFailure: (error: unknown, frame: string) => void;
			};
		};
		const failures: string[] = [];
		session.hooks.onAccepted = () => {
			throw new Error('import threw');
		};
		session.hooks.onImportFailure = (_error, frame) => failures.push(frame);
		const applied = session.lastAppliedSeq;
		server.commitFromPeer(ordinaryUpdate(server, '+x'));
		await waitFor(() => failures.length === 1, 'the failure is reported');
		assertEqual(failures[0], 'accepted', 'the failing frame');
		assertEqual(session.lastAppliedSeq, applied, 'the applied sequence did not advance');
		// A snapshot whose hook throws does not move the baseline either.
		session.hooks.onSnapshot = () => {
			throw new Error('import threw');
		};
		await entry.session.reconnect('stale_frontier');
		await waitFor(() => failures.length === 2, 'the snapshot failure is reported');
		assertEqual(failures[1], 'snapshot', 'the failing frame');
		assertEqual(session.lastAppliedSeq, applied, 'the baseline did not move');
	} finally {
		await close();
	}
}

async function scenarioF(): Promise<void> {
	const { server, entry, generation, error, close } = await open();
	let restoreImport = () => {};
	try {
		// An unsent local edit sits in the outbox, outside the doc that is about to fail.
		server.setOnline(false);
		const live = entry.doc as unknown as LoroDoc;
		live.getText('body').insert(live.getText('body').length, '+mine');
		live.commit();
		let pending = 0;
		entry.pending.subscribe((n) => (pending = n));
		await waitFor(() => pending === 1, 'the edit is pending');
		server.setOnline(true);
		await waitFor(() => server.connections.size === 1, 'back online');
		restoreImport = injectImportFailureOnce(live);
		server.commitFromPeer(ordinaryUpdate(server, '+peer'));
		await waitFor(() => generation() >= 1, 'the doc is rebuilt');
		await waitFor(() => pending === 0, 'the unsent edit was replayed onto the new doc');
		assertEqual(error(), null, 'no error');
		assert(
			server.doc.getText('body').toString().includes('+mine'),
			'the unsent edit reached the server'
		);
		assert(
			(entry.doc as unknown as LoroDoc).getText('body').toString().includes('+mine'),
			'and is in the new doc'
		);
	} finally {
		restoreImport();
		await close();
	}
}

async function scenarioG(): Promise<void> {
	const { server, entry, generation, error, close } = await open();
	const proto = LoroDoc.prototype as unknown as { import: (bytes: Uint8Array) => unknown };
	const original = proto.import;
	try {
		let readOnly = false;
		entry.readOnly.subscribe((v) => (readOnly = v));
		const dead = entry.doc as unknown;
		const update = ordinaryUpdate(server, '+trap');
		// Both the live doc and every rebuilt doc refuse to import, as if the stored history
		// itself trapped the rebuilt doc.
		proto.import = function (this: unknown, bytes: Uint8Array) {
			if (this === dead || this !== (server.doc as unknown)) {
				throw new Error('injected import failure');
			}
			return original.call(this, bytes);
		};
		server.commitFromPeer(update);
		await waitFor(() => error() !== null, 'the rebuild fails and the load error is shown');
		assertEqual(error()?.code, 'invalid_update', 'the error code');
		assertEqual(
			(error()?.details as { reason?: string } | undefined)?.reason,
			'remote_update_unreadable',
			'the error reason'
		);
		assert(readOnly, 'editing is stopped');
		await new Promise((r) => setTimeout(r, 100));
		assertEqual(generation(), 0, 'no doc was swapped in');
	} finally {
		proto.import = original;
		await close();
	}
}

function scenarioD(): void {
	const server = new FakeCollabServer();
	seedServer(server);
	const doc = new LoroDoc();
	doc.import(server.doc.export({ mode: 'snapshot' }));
	const before = JSON.stringify(doc.frontiers());
	doc.subscribe(() => {});
	let error: unknown;
	try {
		doc.importJsonUpdates(danglingParentJson(server));
	} catch (cause) {
		error = cause;
	}
	assert(String(error).includes('causal history'), 'the missing parent is rejected at import');
	assertEqual(JSON.stringify(doc.frontiers()), before, 'rejection preserves the frontier');

	// Loro 1.21+ (#1417) also rejects forged tree parent cycles at import without panicking.
	let cycleError: unknown;
	try {
		doc.importJsonUpdates(cyclicMoveJson(server));
	} catch (cause) {
		cycleError = cause;
	}
	assert(String(cycleError).includes('parent cycle'), 'the forged cycle is rejected at import');
	assertEqual(JSON.stringify(doc.frontiers()), before, 'cycle rejection preserves the frontier');

	doc.getTree('tree').roots()[0].createNode();
	doc.commit();
	assert(usable(doc), 'a local edit after both rejections');
}

console.log(`\n${suite.name}`);
await suite.checkAsync(
	'A. a relayed hostile update: the doc is rebuilt and the session goes on',
	scenarioA
);
await suite.checkAsync(
	'B. a stored hostile cycle in a reconnect snapshot: the doc is rebuilt',
	scenarioB
);
await suite.checkAsync('C. repeated failures are bounded and end in the load error', scenarioC);
await suite.checkAsync('E. a throwing import does not advance the applied sequence', scenarioE);
await suite.checkAsync(
	'F. unsent edits are conserved through the rebuild (replayed onto the new doc)',
	scenarioF
);
await suite.checkAsync(
	'G. a rebuilt doc that cannot import stops with the error state and no loop',
	scenarioG
);
suite.check('D. a subscribed doc rejects a dangling parent and stays editable', scenarioD);
finish(suite.result());
