import type { FieldTypeDocument, FormField, FormFieldErrorItem } from '#lib/api/forms.js';
function isRecord(value: unknown): value is Config {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export type Config = Record<string, unknown>;
export const addressParts = [
	'recipient',
	'phone',
	'line1',
	'line2',
	'city',
	'region',
	'postcode',
	'country'
] as const;
export function config(value: unknown): Config {
	return isRecord(value) ? value : {};
}
export function rows(value: unknown): Config[] {
	return Array.isArray(value) ? value.filter(isRecord) : [];
}
export function strings(value: unknown): string[] {
	return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
}
export function withOption(object: Config, key: string, value: unknown): Config {
	const next = { ...object };
	if (value === '' || value === undefined) delete next[key];
	else next[key] = value;
	return next;
}

type Operation = { method: string; path: string };
export function commerceCapabilities(
	types?: FieldTypeDocument | null,
	catalogue?: { operations: Operation[] }[]
) {
	const entry = (name: string) => types?.types.find((type) => type.name === name);
	const post = (path: RegExp) =>
		catalogue?.some((cap) =>
			cap.operations.some((op) => op.method === 'POST' && path.test(op.path))
		) ?? false;
	return {
		// Transitions and counter effects are installed by the same server batch.
		transitions: post(/^\/api\/v1\/form-records\/\{[^/]+\}\/transitions\/\{[^/]+\}$/),
		payment: !!entry('payment'),
		paymentStart: post(/^\/api\/v1\/form-records\/\{[^/]+\}\/fields\/\{[^/]+\}\/start$/)
			? ('field' as const)
			: post(/^\/api\/v1\/form-records\/\{[^/]+\}\/fields\/payment\/start$/)
				? ('payment' as const)
				: null,
		gallery: entry('image')?.outlets.site_read === 'value',
		address: entry('address')?.storage === 'json'
	};
}
export type CommerceCapabilities = ReturnType<typeof commerceCapabilities>;

/** Missing unreadable requirements are decided on the server against the stored record. */
export function transitionAvailability(
	row: Config,
	fields: FormField[],
	values: Config,
	role: string | undefined,
	owned: boolean,
	canRead: (key: string) => boolean
) {
	const ownerField = fields.find((f) => f.type === 'owner');
	const permitted = strings(config(ownerField?.extra?.owner_can).transitions);
	const allowed = strings(row.actors).some((a) =>
		a === 'owner'
			? owned && (!ownerField || permitted.includes(String(row.key)))
			: a !== 'system' && a === role
	);
	const missing = strings(row.requires).filter(
		(key) =>
			canRead(key) &&
			(values[key] == null ||
				values[key] === '' ||
				(Array.isArray(values[key]) && values[key].length === 0))
	);
	return { allowed, missing };
}

export function serverManaged(field: FormField) {
	return (
		['owner', 'computed', 'lookup', 'payment'].includes(field.type ?? '') ||
		!!field.formula?.op?.startsWith('rollup_')
	);
}
export function managedInput(field: FormField, caps: CommerceCapabilities, role?: string) {
	if (serverManaged(field)) return true;
	if (
		(field.type === 'address' && isRecord(field.extra?.address) && !caps.address) ||
		(field.type === 'image' && field.extra?.multiple === true && !caps.gallery)
	)
		return true;
	return (
		(field.type === 'single_select' && rows(field.extra?.transitions).length > 0) ||
		(field.type === 'integer' &&
			isRecord(field.extra?.counter) &&
			role !== 'admin' &&
			role !== 'owner')
	);
}
export function sourcePath(field: FormField) {
	if (field.type === 'lookup' && field.lookup)
		return [field.lookup.via, field.lookup.field].join('.');
	if (field.formula?.op?.startsWith('rollup_'))
		return [field.formula.reverse, field.formula.field].filter(Boolean).join('.');
	return '';
}

/** B1/B2 can refuse without naming a field. Mark the participating inputs without disclosing the conflicting row. */
export function conflictFields(
	response: { error_code?: string; details?: unknown },
	fields: FormField[],
	unique: unknown,
	values: Config
): FormFieldErrorItem[] | null {
	const code = response.error_code;
	if (code !== 'unique_conflict' && code !== 'relation_cardinality') return null;
	const named = config(response.details).field;
	const keys = rows(unique).flatMap((row) => strings(row.fields));
	const matches = fields.filter((f) =>
		typeof named === 'string'
			? f.key === named
			: code === 'unique_conflict'
				? keys.includes(f.key)
				: f.type === 'relation' && Object.hasOwn(values, f.key)
	);
	return matches.map((f) => ({
		field: f.key,
		field_id: f.field_id ?? '',
		stage: 'write',
		code,
		rule: null,
		params: null
	}));
}
