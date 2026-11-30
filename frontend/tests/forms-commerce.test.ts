import assert from 'node:assert/strict';
import { installSvelteSsr } from './support/svelte-ssr';
import type { FieldTypeDocument, FormField } from '../src/lib/api/forms';
import {
	commerceCapabilities,
	conflictFields,
	managedInput,
	sourcePath,
	transitionAvailability
} from '../src/lib/forms/commerce';
import { galleryUrl } from '../src/lib/forms/gallery-url';
await installSvelteSsr();
const { fieldDraftsFromSchema, schemaFromDrafts } =
	await import('../src/lib/forms/designer-schema');
const { FIELD_TYPES } = await import('../src/lib/forms/types/descriptors');
const { draftValueFromRecordValue, recordValueFromDraftValue, isMissingRequiredValue } =
	await import('../src/lib/forms/record-values');

const reverse = {
	key: 'lines',
	display: 'timeline',
	sort: { field: 'created_at', direction: 'desc' },
	time_field: 'created_at',
	title_field: 'title',
	body_field: 'notes'
};
const claim = { form_key: 'lines', scope: 'own', min: 1, max: 100, match: 'record.order == null' };
const lookup = {
	via: 'product',
	field: 'price',
	mode: 'snapshot',
	snapshot_on: 'link',
	link_via: 'order'
};
const rollup = { op: 'rollup_sum', reverse: 'lines', field: 'subtotal', where: 'true', scale: 2 };
const unique = [{ fields: ['owner', 'product'], on_conflict: 'merge:quantity' }];
const raw = {
	unique,
	fields: [
		{
			key: 'order',
			type: 'relation',
			relation: { form_key: 'orders', cardinality: 'one', reverse, claim }
		},
		{ key: 'price', type: 'lookup', lookup },
		{ key: 'total', type: 'formula', formula: rollup },
		{ key: 'stock', type: 'integer', counter: { min: 0, max: 99 } },
		{
			key: 'state',
			type: 'single_select',
			options: ['open', 'done'],
			initial: 'open',
			transitions: [
				{
					key: 'ship',
					from: ['open'],
					to: 'done',
					actors: ['member'],
					requires: ['tracking'],
					guard: 'true',
					after: '15m'
				}
			]
		},
		{ key: 'owner', type: 'owner', inherit: 'order', owner_can: { read: true } },
		{ key: 'fee', type: 'computed', computed: { cel: '42', result: 'int' } },
		{ key: 'address', type: 'address', address: { required: { recipient: true } } },
		{
			key: 'payment',
			type: 'payment',
			payment: {
				provider: 'mock',
				amount: 'total',
				on_success: 'pay',
				on_failure: 'cancel',
				expires: '15m'
			}
		},
		{ key: 'photos', type: 'image', multiple: true }
	]
};
const drafts = fieldDraftsFromSchema(raw);
const wire = schemaFromDrafts(drafts, { unique });
const fields = wire.fields as typeof raw.fields;
assert.deepEqual(fields[0].relation?.claim, claim);
assert.deepEqual(fields[0].relation?.reverse, reverse);
assert.deepEqual(fields[1].lookup, lookup);
assert.deepEqual(fields[2].formula, rollup);
for (let i = 3; i < raw.fields.length; i++) {
	for (const [key, value] of Object.entries(raw.fields[i]))
		assert.deepEqual(Reflect.get(fields[i], key), value);
}
assert.deepEqual(wire.unique, unique);
assert.deepEqual(sourcePath(fields[1] as FormField), 'product.price');
assert.deepEqual(sourcePath(fields[2] as FormField), 'lines.subtotal');
drafts[0].type = 'text';
drafts[1].type = 'text';
const changed = schemaFromDrafts(drafts).fields as Record<string, unknown>[];
assert.ok(!('relation' in changed[0]) && !('lookup' in changed[1]));
const off = commerceCapabilities();
assert.ok(Object.values(off).every((v) => !v));
const doc: FieldTypeDocument = {
	version: 1,
	types: ['image', 'address', 'payment'].map((name) => ({
		name,
		storage: 'json',
		cel_type: null,
		allowed_rules: [],
		normalize_ops: [],
		transform_ops: [],
		outlets: { site_read: 'value' },
		maskable: false
	}))
};
const caps = commerceCapabilities(doc, [
	{
		operations: [
			{ method: 'POST', path: '/api/v1/form-records/{record_id}/transitions/{key}' },
			{ method: 'POST', path: '/api/v1/form-records/{record_id}/fields/{key}/payment/start' }
		]
	}
]);
assert.ok(Object.values(caps).every(Boolean));
assert.ok(
	!commerceCapabilities(doc, [
		{ operations: [{ method: 'GET', path: '/api/v1/form-records/{id}/transitions/{key}' }] }
	]).transitions
);
assert.ok(
	managedInput({ type: 'integer', key: 'stock', extra: { counter: { min: 0 } } }, caps, false)
);
assert.ok(
	!managedInput({ type: 'integer', key: 'stock', extra: { counter: { min: 0 } } }, caps, true)
);
assert.ok(
	managedInput({ type: 'single_select', key: 'state', extra: { transitions: [{}] } }, caps, true)
);
for (const type of ['payment', 'owner', 'computed', 'lookup'] as const)
	assert.ok(managedInput({ key: 'out', type }, off));
const address = { recipient: 'Li', city: '杭州', line1: '学校路 2 号' };
const af: FormField = { key: 'addr', type: 'address' };
assert.deepEqual(recordValueFromDraftValue(af, draftValueFromRecordValue(af, address)), address);
assert.equal(recordValueFromDraftValue(af, {}), undefined);
const shipping: FormField = { ...af, extra: { address: { required: { country: true } } } };
const descriptor = FIELD_TYPES.address;
assert.equal(descriptor.celType, null);
assert.equal(descriptor.storage, 'json');
assert.equal(descriptor.maskable, true);
assert.deepEqual(descriptor.allowedRules, []);
for (const raw of ['street', { city: 'Town' }, { country: 3 }, { country: 'GB', other: 'no' }])
	assert.equal(descriptor.normalize(shipping, raw).ok, false);
assert.deepEqual(descriptor.normalize(shipping, { country: ' GB ', city: ' ' }), {
	ok: true,
	value: { country: 'GB' }
});
assert.equal(isMissingRequiredValue(shipping, undefined), true);
assert.equal(isMissingRequiredValue(shipping, { country: 'GB' }), false);
const id = '12345678-1234-1234-1234-123456789abc';
assert.equal(galleryUrl({ file_id: id, name: '商品.jpeg' }), '/api/v1/uploads/' + id + '.jpg');
assert.equal(galleryUrl({ file_id: '../../secret', name: 'image.png' }), '');
const errorFields: FormField[] = [
	{ key: 'owner', type: 'owner' },
	{ key: 'product', type: 'relation' },
	{ key: 'order', type: 'relation' }
];
assert.deepEqual(
	conflictFields({ error_code: 'unique_conflict' }, errorFields, unique, {})?.map((e) => e.field),
	['owner', 'product']
);
assert.deepEqual(
	conflictFields({ error_code: 'relation_cardinality' }, errorFields, [], {
		order: { add: ['id'] }
	})?.map((e) => e.field),
	['order']
);
assert.equal(conflictFields({ error_code: 'version_conflict' }, errorFields, [], {}), null);
console.log(
	'Commerce schema, capability gates, read-only fields, gallery, address and write refusals passed.'
);

const ship = { key: 'ship', actors: ['owner'], requires: ['tracking', 'private'] };
const owner: FormField = {
	type: 'owner',
	key: 'who',
	extra: { owner_can: { transitions: ['ship'] } }
};
assert.deepEqual(
	transitionAvailability(ship, [owner], {}, 'member', true, (k) => k !== 'private'),
	{ allowed: true, missing: ['tracking'] }
);
assert.equal(transitionAvailability(ship, [owner], {}, 'member', false, () => true).allowed, false);
assert.equal(
	transitionAvailability({ ...ship, key: 'refund' }, [owner], {}, 'member', true, () => true)
		.allowed,
	false
);

const stateField: FormField = {
	type: 'single_select',
	key: 'state',
	extra: { transitions: [ship] }
};
assert.equal(managedInput(stateField, caps, false, true), false);
assert.equal(managedInput(stateField, off, true, true), true);
const stock: FormField = { type: 'integer', key: 'stock', extra: { counter: {} } };
assert.equal(managedInput(stock, off, true), true);
const bound = { error_code: 'counter_bound', details: { record: id, field: stock.key } };
assert.deepEqual(
	conflictFields(bound, [stock], [], {}, id)?.map((e) => e.field),
	['stock']
);
assert.equal(conflictFields(bound, [stock], [], {}, 'other'), null);
assert.equal(transitionAvailability(ship, [], {}, 'member', true, () => true).allowed, false);
assert.deepEqual(
	transitionAvailability(ship, [owner], { tracking: '  ' }, 'member', true, (k) => k === 'tracking')
		.missing,
	['tracking']
);
