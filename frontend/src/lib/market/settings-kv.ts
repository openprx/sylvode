/**
 * Safe key/value conversion helpers for external plugin installation settings.
 * Guards against prototype-polluting keys (`__proto__`, `constructor`, `prototype`).
 */

export interface SettingsKvRow {
	id: number;
	key: string;
	value: string;
}

const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype']);

export function isForbiddenSettingsKey(key: string): boolean {
	return FORBIDDEN_KEYS.has(key);
}

export function parseScalarOrJson(raw: string): unknown {
	const trimmed = raw.trim();
	if (trimmed === 'true') return true;
	if (trimmed === 'false') return false;
	if (trimmed === 'null') return null;
	if (/^-?\d+(?:\.\d+)?$/.test(trimmed)) {
		const num = Number(trimmed);
		if (Number.isFinite(num)) return num;
	}
	if (
		(trimmed.startsWith('{') && trimmed.endsWith('}')) ||
		(trimmed.startsWith('[') && trimmed.endsWith(']'))
	) {
		try {
			return JSON.parse(trimmed) as unknown;
		} catch {
			return raw;
		}
	}
	return raw;
}

/**
 * Converts KV editor rows into a plain settings object without allowing prototype mutation.
 * Any row whose trimmed key is `__proto__`, `constructor`, or `prototype` is ignored.
 */
export function kvRowsToObject(rows: readonly SettingsKvRow[]): Record<string, unknown> {
	const out: Record<string, unknown> = {};
	for (const row of rows) {
		const key = row.key.trim();
		if (!key || isForbiddenSettingsKey(key)) continue;
		Object.defineProperty(out, key, {
			value: parseScalarOrJson(row.value),
			enumerable: true,
			configurable: true,
			writable: true
		});
	}
	return out;
}
