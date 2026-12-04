import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { get } from 'svelte/store';
import {
	SUPPORTED_LOCALES,
	getFallbackChain,
	getLocaleMeta,
	isRtlLocale,
	isSupportedLocale,
	normalizeLocale
} from '../../src/lib/i18n/locales';
import { init, locale, register, t, waitLocale } from '../../src/lib/i18n/svelte-i18n';
import { mergeMessages, type Messages } from '../../src/lib/ui/foundations/messages';

const ROOT = new URL('../..', import.meta.url).pathname;
const LIB = join(ROOT, 'src/lib');
const I18N = join(LIB, 'i18n');
const PACKS = join(I18N, 'packs');

const EXPECTED_CODES = [
	'zh',
	'zh-TW',
	'en',
	'ja',
	'ko',
	'es',
	'fr',
	'de',
	'pt-BR',
	'ru',
	'ar',
	'hi',
	'id',
	'vi',
	'th'
] as const;

function collectEnFeatureModules(dir: string, found: string[] = []): string[] {
	for (const entry of readdirSync(dir)) {
		const path = join(dir, entry);
		if (statSync(path).isDirectory()) collectEnFeatureModules(path, found);
		else if (entry === 'locale.en.json') found.push(path);
	}
	return found;
}

function loadMergedEnglish(): Messages {
	const read = (path: string) => JSON.parse(readFileSync(path, 'utf8')) as Messages;
	return mergeMessages(
		read(join(I18N, 'en.json')),
		read(join(I18N, 'ux-guardrails.en.json')),
		read(join(I18N, 'ux-plugins-nav.en.json')),
		read(join(I18N, 'ux-work-surfaces.en.json')),
		read(join(I18N, 'ux-p4-settings.en.json')),
		...collectEnFeatureModules(LIB).sort().map(read)
	);
}

function flattenLeaves(node: unknown, prefix = ''): Array<[string, string]> {
	if (typeof node === 'string') return [[prefix, node]];
	if (!node || typeof node !== 'object' || Array.isArray(node)) return [];
	return Object.entries(node as Record<string, unknown>).flatMap(([key, value]) =>
		flattenLeaves(value, prefix ? `${prefix}.${key}` : key)
	);
}

function extractPlaceholders(text: string): string[] {
	const matches = [...text.matchAll(/\{(\w+)(?:\s*,[^}]*)?\}/g)].map((m) => m[1]);
	return [...new Set(matches)].sort();
}

test('canonical 15-locale registry defines exact codes, native names, RTL and fallbacks', () => {
	assert.equal(SUPPORTED_LOCALES.length, 15);
	assert.deepEqual(
		SUPPORTED_LOCALES.map((entry) => entry.code),
		[...EXPECTED_CODES]
	);

	for (const entry of SUPPORTED_LOCALES) {
		assert.ok(isSupportedLocale(entry.code), `${entry.code} must be supported`);
		assert.ok(entry.nativeName.trim().length > 0, `${entry.code} nativeName`);
		assert.ok(entry.englishName.trim().length > 0, `${entry.code} englishName`);
		assert.equal(getLocaleMeta(entry.code)?.code, entry.code);
		if (entry.code === 'ar') {
			assert.equal(entry.dir, 'rtl');
			assert.equal(isRtlLocale(entry.code), true);
		} else {
			assert.equal(entry.dir, 'ltr');
			assert.equal(isRtlLocale(entry.code), false);
		}
	}

	assert.equal(isRtlLocale('ar-SA'), true);
	assert.equal(isRtlLocale('en-US'), false);
	assert.equal(isSupportedLocale('xx-unknown'), false);
});

test('normalizeLocale and getFallbackChain handle BCP-47 variants and unknown locales', () => {
	assert.deepEqual(getFallbackChain('zh-TW'), ['zh-TW', 'zh', 'en']);
	assert.deepEqual(getFallbackChain('zh'), ['zh', 'en']);
	assert.deepEqual(getFallbackChain('ja'), ['ja', 'en']);
	assert.deepEqual(getFallbackChain('ar'), ['ar', 'en']);
	assert.deepEqual(getFallbackChain('en'), ['en']);
	assert.deepEqual(getFallbackChain('xx-unknown'), ['en']);

	assert.equal(normalizeLocale('zh-Hant'), 'zh-TW');
	assert.equal(normalizeLocale('zh-HK'), 'zh-TW');
	assert.equal(normalizeLocale('zh-CN'), 'zh');
	assert.equal(normalizeLocale('pt-PT'), 'pt-BR');
	assert.equal(normalizeLocale('es-419'), 'es');
	assert.equal(normalizeLocale('ar-EG'), 'ar');
	assert.equal(normalizeLocale('unknown-xx'), 'en');
});

test('all 13 lazy translation packs parse cleanly, map to valid EN keys, and preserve ICU placeholders', () => {
	const mergedEn = loadMergedEnglish();
	const enMap = new Map(flattenLeaves(mergedEn));
	const indexSource = readFileSync(join(I18N, 'index.ts'), 'utf8');

	const packLocales = EXPECTED_CODES.filter((code) => code !== 'zh' && code !== 'en');
	assert.equal(packLocales.length, 13);

	for (const code of packLocales) {
		assert.ok(
			indexSource.includes(`./packs/${code}.json`),
			`src/lib/i18n/index.ts must lazy-import ./packs/${code}.json`
		);
		const raw = readFileSync(join(PACKS, `${code}.json`), 'utf8');
		const parsed = JSON.parse(raw) as Record<string, unknown>;
		const leaves = flattenLeaves(parsed);
		assert.ok(
			leaves.length >= 200,
			`${code}.json should cover core UI domains (got ${leaves.length})`
		);

		for (const [key, value] of leaves) {
			assert.ok(value.trim().length > 0, `${code}.json key ${key} must not be empty`);
			const enValue = enMap.get(key);
			assert.ok(
				enValue !== undefined,
				`${code}.json key ${key} does not exist in English catalogue`
			);
			assert.deepEqual(
				extractPlaceholders(value),
				extractPlaceholders(enValue),
				`${code}.json key ${key} placeholder mismatch vs English`
			);
		}
	}
});

test('lazy loader resolves fallback chains (zh-TW -> zh -> en, ja -> en) and syncs RTL document dir', async () => {
	const enDict = JSON.parse(readFileSync(join(I18N, 'en.json'), 'utf8')) as Record<string, unknown>;
	const zhDict = JSON.parse(readFileSync(join(I18N, 'zh.json'), 'utf8')) as Record<string, unknown>;
	register('en', async () => enDict);
	register('zh', async () => zhDict);
	for (const code of EXPECTED_CODES) {
		if (code === 'zh' || code === 'en') continue;
		register(code, async () => JSON.parse(readFileSync(join(PACKS, `${code}.json`), 'utf8')));
	}

	// Stub document.documentElement for RTL direction verification in Node test env.
	const fakeDoc = { documentElement: { lang: '', dir: '' } };
	const prevDoc = globalThis.document;
	Object.defineProperty(globalThis, 'document', {
		value: fakeDoc,
		configurable: true,
		writable: true
	});

	try {
		init({ fallbackLocale: 'en', initialLocale: 'ja' });
		await waitLocale('ja');
		assert.equal(fakeDoc.documentElement.lang, 'ja');
		assert.equal(fakeDoc.documentElement.dir, 'ltr');
		assert.equal(get(t)('auth.login'), 'ログイン');
		// Niche key absent from ja.json falls back cleanly to English, never raw key path.
		const fallbackEn = get(t)('members.title');
		assert.equal(fallbackEn, (enDict.members as Record<string, string>).title);

		// zh-TW resolves its own keys, and falls back to zh before en for keys absent in zh-TW.json.
		locale.set('zh-TW');
		await waitLocale('zh-TW');
		assert.equal(fakeDoc.documentElement.lang, 'zh-TW');
		assert.equal(fakeDoc.documentElement.dir, 'ltr');
		assert.equal(get(t)('auth.login'), '登入');
		const zhOnly = get(t)('members.title');
		assert.equal(zhOnly, (zhDict.members as Record<string, string>).title);

		// Arabic sets dir="rtl".
		locale.set('ar');
		await waitLocale('ar');
		assert.equal(fakeDoc.documentElement.lang, 'ar');
		assert.equal(fakeDoc.documentElement.dir, 'rtl');
		assert.equal(get(t)('auth.login'), 'تسجيل الدخول');

		// Switching back to English restores dir="ltr".
		locale.set('en');
		await waitLocale('en');
		assert.equal(fakeDoc.documentElement.lang, 'en');
		assert.equal(fakeDoc.documentElement.dir, 'ltr');
		assert.equal(get(t)('auth.login'), 'Login');
	} finally {
		Object.defineProperty(globalThis, 'document', {
			value: prevDoc,
			configurable: true,
			writable: true
		});
	}
});
