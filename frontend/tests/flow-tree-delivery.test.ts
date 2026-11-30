import assert from 'node:assert/strict';
import { test } from 'node:test';
import { LoroDoc } from 'loro-crdt';

function replica(snapshot: Uint8Array | null, peer: number) {
	const doc = new LoroDoc();
	if (snapshot) doc.import(snapshot);
	doc.setPeerId(peer);
	return doc;
}
function since(doc: LoroDoc, from: ReturnType<LoroDoc['version']>) {
	return doc.export({ mode: 'update', from });
}
test('subscribed replicas converge for all four delivery orders', async () => {
	const base = replica(null, 10);
	const left = base.getTree('outline').createNode().id;
	const right = base.getTree('outline').createNode().id;
	base.commit();
	const snapshot = base.export({ mode: 'snapshot' });
	const prefixDoc = replica(snapshot, 11);
	prefixDoc.getMap('settings').set('label', 'draft');
	prefixDoc.commit();
	const prefix = since(prefixDoc, base.version());
	const forkPoint = prefixDoc.export({ mode: 'snapshot' });
	const a = replica(forkPoint, 12);
	const b = replica(forkPoint, 13);
	a.getTree('outline').move(left, right);
	b.getTree('outline').move(right, left);
	a.commit();
	b.commit();
	const moveA = since(a, prefixDoc.version());
	const moveB = since(b, prefixDoc.version());
	const joined = replica(forkPoint, 14);
	joined.import(moveA);
	joined.import(moveB);
	const branches = since(joined, base.version());
	const joinedVersion = joined.version();
	joined.getTree('outline').createNode(joined.getTree('outline').roots()[0].id);
	joined.commit();
	const tail = since(joined, joinedVersion);
	const combined = since(joined, base.version());
	const cases: [string, Uint8Array[]][] = [
		['prefix and two branches in one update', [combined]],
		['subscriber already has prefix and one branch', [prefix, moveA, combined]],
		['subscriber already has both branches and needs one authored change', [branches, combined]],
		['both branches arrive before their common dependency', [moveB, moveA, prefix, tail]]
	];
	for (const [label, updates] of cases) {
		const sub = replica(snapshot, 15);
		let events = 0;
		const unsubscribe = sub.subscribe(() => {
			events++;
		});
		try {
			for (const [index, update] of updates.entries()) {
				const status = sub.import(update);
				if (label.startsWith('both branches') && index < 2) assert.ok(status.pending?.size);
			}
			await new Promise(setImmediate);
			assert.ok(events > 0);
			assert.equal(sub.exportPendingUpdates(), undefined);
			assert.deepEqual(sub.toJSON(), joined.toJSON());
			assert.equal(sub.getTree('outline').roots().length, 1);
			assert.deepEqual(sub.version().toJSON(), joined.version().toJSON(), label);
		} finally {
			unsubscribe();
		}
	}
});
