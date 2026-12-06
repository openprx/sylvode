import { derived, get, writable, type Readable } from 'svelte/store';
import { getFallbackChain, isRtlLocale, normalizeLocale } from './locales';

type Dictionary = Record<string, unknown>;
type Loader = () => Promise<unknown>;

const loaders = new Map<string, Loader>();
const inFlight = new Map<string, Promise<void>>();
const dictionaries = writable<Record<string, Dictionary>>({});
const currentLocale = writable('zh');
let fallbackLocale = 'en';

function isObject(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null;
}

function getValue(dict: Dictionary, path: string): unknown {
	return path.split('.').reduce<unknown>((acc, key) => {
		if (isObject(acc) && Object.hasOwn(acc, key)) {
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
		const rawVal = Object.hasOwn(values, key) ? values[key] : undefined;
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
		const value = Object.hasOwn(values, key) ? values[key] : undefined;
		return value === undefined || value === null ? '' : String(value);
	});
}

function resolveFallbackChain(lang: string): string[] {
	const out: string[] = [];
	const push = (code: string) => {
		if (code && !out.includes(code)) out.push(code);
	};
	push(lang);
	for (const code of getFallbackChain(lang)) {
		push(code);
	}
	push(fallbackLocale);
	push('en');
	return out;
}

function syncDocumentDirection(lang: string): void {
	if (typeof document === 'undefined' || !document.documentElement) {
		return;
	}
	document.documentElement.lang = lang;
	document.documentElement.dir = isRtlLocale(lang) ? 'rtl' : 'ltr';
}

async function loadSingleLocale(lang: string): Promise<void> {
	const current = get(dictionaries);
	const existing = Object.hasOwn(current, lang) ? current[lang] : undefined;
	if (existing) {
		return;
	}

	const pending = inFlight.get(lang);
	if (pending) {
		return pending;
	}

	const loader = loaders.get(lang);
	if (!loader) {
		return;
	}

	const promise = (async () => {
		try {
			const module = await loader();
			const dict =
				isObject(module) && 'default' in module && isObject(module.default)
					? (module.default as Dictionary)
					: ((module as Dictionary) ?? {});

			dictionaries.update((prev) => ({ ...prev, [lang]: dict }));
		} finally {
			inFlight.delete(lang);
		}
	})();

	inFlight.set(lang, promise);
	return promise;
}

// Complete shipped locales have 100% key parity (verified by i18n-parity & locale-modules tests),
// so booting in `zh` or `en` only needs that single locale rather than eagerly fetching both.
const COMPLETE_LOCALES = new Set(['zh', 'en']);

async function loadLocale(lang: string): Promise<void> {
	if (COMPLETE_LOCALES.has(lang)) {
		await loadSingleLocale(lang);
		return;
	}
	const chain = resolveFallbackChain(lang);
	await Promise.all(chain.map((code) => loadSingleLocale(code)));
}

export function register(lang: string, loader: Loader): void {
	loaders.set(lang, loader);
}

export function getRegisteredLocales(): string[] {
	return [...loaders.keys()];
}

export async function waitLocale(lang?: string): Promise<void> {
	await loadLocale(lang ?? get(currentLocale));
}

export function getLocaleFromNavigator(): string {
	if (typeof navigator === 'undefined' || typeof navigator.language !== 'string') {
		return fallbackLocale;
	}
	return normalizeLocale(navigator.language, normalizeLocale(fallbackLocale));
}

export function init(options: { fallbackLocale?: string; initialLocale?: string }): void {
	fallbackLocale = options.fallbackLocale ?? 'en';
	const initialLocale = options.initialLocale ?? fallbackLocale;
	void loadLocale(initialLocale);
	currentLocale.set(initialLocale);
	syncDocumentDirection(initialLocale);
}

export const locale = {
	subscribe: currentLocale.subscribe,
	set(lang: string) {
		void loadLocale(lang);
		currentLocale.set(lang);
		syncDocumentDirection(lang);
	},
	update: currentLocale.update
};

export const t: Readable<(key: string, options?: { values?: Record<string, unknown> }) => string> =
	derived([currentLocale, dictionaries], ([$locale, $dicts]) => {
		const chain = resolveFallbackChain($locale);
		return (key: string, options?: { values?: Record<string, unknown> }) => {
			let raw: unknown;
			let missingFallback: string | null = null;
			for (const code of chain) {
				const dict = Object.hasOwn($dicts, code) ? $dicts[code] : undefined;
				if (!dict) {
					if (missingFallback === null && code !== $locale && loaders.has(code)) {
						missingFallback = code;
					}
					continue;
				}
				const value = getValue(dict, key);
				if (value !== undefined) {
					raw = value;
					break;
				}
			}
			// If the active locale is loaded but lacked a key, lazily load the fallback locale.
			if (raw === undefined && Object.hasOwn($dicts, $locale) && missingFallback !== null) {
				void loadSingleLocale(missingFallback);
			}
			return interpolate(String(raw ?? key), options?.values);
		};
	});
