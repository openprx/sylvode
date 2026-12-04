import { derived, get, writable, type Readable } from 'svelte/store';

type Dictionary = Record<string, unknown>;
type Loader = () => Promise<unknown>;

const loaders = new Map<string, Loader>();
const dictionaries = writable<Record<string, Dictionary>>({});
const currentLocale = writable('zh');
let fallbackLocale = 'zh';

function isObject(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null;
}

function getValue(dict: Dictionary, path: string): unknown {
	return path.split('.').reduce<unknown>((acc, key) => {
		if (isObject(acc) && key in acc) {
			return acc[key];
		}
		return undefined;
	}, dict);
}

function selectPluralBranch(casesSource: string, count: number): string | null {
	const branches = new Map<string, string>();
	let i = 0;
	const len = casesSource.length;

	while (i < len) {
		while (i < len && /\s/.test(casesSource[i])) i += 1;
		if (i >= len) break;

		const selectorStart = i;
		while (i < len && !/\s|\{/.test(casesSource[i])) i += 1;
		const selector = casesSource.slice(selectorStart, i);

		while (i < len && /\s/.test(casesSource[i])) i += 1;
		if (casesSource[i] !== '{') break;

		i += 1;
		const bodyStart = i;
		let depth = 1;
		while (i < len && depth > 0) {
			if (casesSource[i] === '{') depth += 1;
			else if (casesSource[i] === '}') depth -= 1;
			i += 1;
		}
		if (depth !== 0) break;
		const body = casesSource.slice(bodyStart, i - 1);
		if (selector) {
			branches.set(selector, body);
		}
	}

	if (branches.size === 0) return null;

	const exactKey = `=${count}`;
	if (branches.has(exactKey)) return branches.get(exactKey) ?? null;
	if (count === 0 && branches.has('zero')) return branches.get('zero') ?? null;
	if (count === 1 && branches.has('one')) return branches.get('one') ?? null;
	return branches.get('other') ?? branches.get('one') ?? null;
}

function resolvePlurals(template: string, values: Record<string, unknown>): string {
	let result = '';
	let i = 0;
	const len = template.length;

	while (i < len) {
		const openIndex = template.indexOf('{', i);
		if (openIndex === -1) {
			result += template.slice(i);
			break;
		}
		result += template.slice(i, openIndex);

		const headerMatch = /^\{(\w+)\s*,\s*plural\s*,/.exec(template.slice(openIndex));
		if (!headerMatch) {
			result += '{';
			i = openIndex + 1;
			continue;
		}

		let cursor = openIndex + 1;
		let depth = 1;
		while (cursor < len && depth > 0) {
			if (template[cursor] === '{') depth += 1;
			else if (template[cursor] === '}') depth -= 1;
			cursor += 1;
		}

		if (depth !== 0) {
			result += template.slice(openIndex);
			break;
		}

		const key = headerMatch[1];
		const casesSource = template.slice(openIndex + headerMatch[0].length, cursor - 1);
		const rawVal = values[key];
		const numericVal = Number(rawVal);
		const formattedVal = rawVal === undefined || rawVal === null ? '' : String(rawVal);

		const branch = selectPluralBranch(casesSource, numericVal);
		if (branch === null) {
			result += template.slice(openIndex, cursor);
		} else {
			result += branch.replace(/#/g, formattedVal);
		}
		i = cursor;
	}

	return result;
}

export function interpolate(template: string, values?: Record<string, unknown>): string {
	if (!values) {
		return template;
	}

	const withPlurals = template.includes('plural') ? resolvePlurals(template, values) : template;

	return withPlurals.replace(/\{(\w+)\}/g, (_match, key: string) => {
		const value = values[key];
		return value === undefined || value === null ? '' : String(value);
	});
}

async function loadLocale(lang: string): Promise<void> {
	const existing = get(dictionaries)[lang];
	if (existing) {
		return;
	}

	const loader = loaders.get(lang);
	if (!loader) {
		return;
	}

	const module = await loader();
	const dict =
		isObject(module) && 'default' in module && isObject(module.default)
			? (module.default as Dictionary)
			: ((module as Dictionary) ?? {});

	dictionaries.update((prev) => ({ ...prev, [lang]: dict }));
}

export function register(lang: string, loader: Loader): void {
	loaders.set(lang, loader);
}

export function getLocaleFromNavigator(): string {
	if (typeof navigator === 'undefined' || typeof navigator.language !== 'string') {
		return fallbackLocale;
	}
	return navigator.language.toLowerCase().startsWith('en') ? 'en' : 'zh';
}

export function init(options: { fallbackLocale?: string; initialLocale?: string }): void {
	fallbackLocale = options.fallbackLocale ?? 'zh';
	const initialLocale = options.initialLocale ?? fallbackLocale;
	void loadLocale(fallbackLocale);
	void loadLocale(initialLocale);
	currentLocale.set(initialLocale);
}

export const locale = {
	subscribe: currentLocale.subscribe,
	set(lang: string) {
		void loadLocale(lang);
		currentLocale.set(lang);
	},
	update: currentLocale.update
};

export const t: Readable<(key: string, options?: { values?: Record<string, unknown> }) => string> =
	derived([currentLocale, dictionaries], ([$locale, $dicts]) => {
		return (key: string, options?: { values?: Record<string, unknown> }) => {
			const primary = $dicts[$locale] ?? {};
			const fallback = $dicts[fallbackLocale] ?? {};
			const raw = getValue(primary, key) ?? getValue(fallback, key) ?? key;
			return interpolate(String(raw), options?.values);
		};
	});
