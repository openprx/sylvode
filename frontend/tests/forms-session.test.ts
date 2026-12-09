import { describe, test } from 'node:test';
import assert from 'node:assert/strict';
import {
	buildFormsRefreshRecordParams,
	cloneFormsSnapshot,
	formsDraftDirty,
	formsFingerprint,
	FormsRefreshLatch,
	mayRefreshForms,
	preserveSelectedRecordOnRefresh,
	recordWriteVersion,
	restoredFormsSnapshot,
	type FormsSessionSnapshot
} from '../src/lib/workbench/forms-session';
const snapshot = (): FormsSessionSnapshot => ({
	formId: 'form-a',
	state: { selectedRecordId: 'record-a', recordDraft: { note: 'unsaved' }, filter: 'needle' },
	clean: { record: formsFingerprint({ note: 'original' }) },
	formSchemaVersion: 3,
	recordVersion: {
		recordId: 'record-a',
		updatedAt: '2026-11-15T07:00:00.123456Z',
		schemaVersion: 3
	},
	viewUpdatedAt: '2026-11-15T07:00:00.654321Z'
});
describe('retained Forms session contract', () => {
	test('restores only the same reauthorized resource, preserving original microsecond token', () => {
		const saved = snapshot();
		assert.equal(restoredFormsSnapshot(saved, 'form-a', false), null);
		assert.equal(restoredFormsSnapshot(saved, 'form-b', true), null);
		const restored = restoredFormsSnapshot(saved, 'form-a', true)!;
		assert.equal(restored.recordVersion?.updatedAt, '2026-11-15T07:00:00.123456Z');
		assert.deepEqual(restored.state.recordDraft, { note: 'unsaved' });
		restored.state.recordDraft = { note: 'changed' };
		assert.deepEqual(saved.state.recordDraft, { note: 'unsaved' });
	});
	test('fresh server version never silently rebases a record draft', () => {
		const base = snapshot().recordVersion;
		assert.deepEqual(
			recordWriteVersion('record-a', base, { id: 'record-a', updated_at: 'newer' }, 4),
			{
				expected_updated_at: '2026-11-15T07:00:00.123456Z',
				expected_schema_version: 3
			}
		);
		assert.equal(recordWriteVersion('missing', null, null, 4), null);
	});
	test('dirty is based on editable data rather than new server metadata', () => {
		const clean = { record: formsFingerprint({ note: 'original' }) };
		assert.equal(formsDraftDirty({ record: { note: 'original' } }, clean), false);
		assert.equal(formsDraftDirty({ record: { note: 'unsaved' } }, clean), true);
		assert.equal(cloneFormsSnapshot(snapshot()).state.filter, 'needle');
	});
	test('background/hidden/offline/saving pages do not poll', () => {
		const active = { active: true, visible: true, online: true, saving: false, loading: false };
		assert.equal(mayRefreshForms(active), true);
		for (const state of [
			{ active: false },
			{ visible: false },
			{ online: false },
			{ saving: true },
			{ loading: true }
		])
			assert.equal(mayRefreshForms({ ...active, ...state }), false);
	});
	test('refresh never overlaps; a failed read releases the latch without changing snapshots', async () => {
		const latch = new FormsRefreshLatch();
		let finish!: () => void;
		const first = latch.run(
			() =>
				new Promise<void>((resolve) => {
					finish = resolve;
				})
		);
		assert.equal(await latch.run(async () => {}), false);
		finish();
		assert.equal(await first, true);
		await assert.rejects(
			latch.run(async () => {
				throw new Error('offline');
			}),
			/offline/
		);
		assert.equal(await latch.run(async () => {}), true);
		latch.dispose();
		assert.equal(await latch.run(async () => {}), false);
	});
	test('refresh record params preserve active page, page size, view, sort, filter, and focused ids', () => {
		const params = buildFormsRefreshRecordParams({
			paging: true,
			recordPage: 3,
			listPageSize: 25,
			query: {
				view_id: 'view-1',
				sort: 'created_at:desc',
				filter: { logic: 'and', conditions: [{ field: 'status', operator: 'eq', value: 'open' }] },
				per_page: 100,
				clientFilter: false
			},
			focusedRecordIds: ['r1', 'r2'],
			maxExportRecordIds: 50
		});
		assert.deepEqual(params, {
			page: 3,
			per_page: 25,
			view_id: 'view-1',
			sort: 'created_at:desc',
			filter: JSON.stringify({
				logic: 'and',
				conditions: [{ field: 'status', operator: 'eq', value: 'open' }]
			}),
			record_ids: ['r1', 'r2']
		});
		const nonPaged = buildFormsRefreshRecordParams({
			paging: false,
			recordPage: 4,
			listPageSize: 25,
			query: { filter: null, per_page: 100, clientFilter: true },
			focusedRecordIds: ['r1'],
			maxExportRecordIds: 50
		});
		assert.equal(nonPaged.page, 1);
		assert.equal(nonPaged.per_page, 100);
		assert.equal(nonPaged.filter, 'null');
		assert.equal(nonPaged.record_ids, undefined);
	});
	test('refresh preserves an open side-panel record even when absent from the current page', () => {
		const open = { id: 'rec-page-2', title: 'Open' };
		const refreshed = { id: 'rec-page-2', title: 'Updated' };
		assert.deepEqual(
			preserveSelectedRecordOnRefresh(open, 'rec-page-2', [{ id: 'rec-page-1', title: 'Other' }]),
			open
		);
		assert.deepEqual(preserveSelectedRecordOnRefresh(open, 'rec-page-2', [refreshed]), refreshed);
		assert.equal(
			preserveSelectedRecordOnRefresh(open, null, [{ id: 'rec-page-1', title: 'Other' }]),
			null
		);
	});
});
