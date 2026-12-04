export type SupportedLocale =
	| 'zh'
	| 'zh-TW'
	| 'en'
	| 'ja'
	| 'ko'
	| 'es'
	| 'fr'
	| 'de'
	| 'pt-BR'
	| 'ru'
	| 'ar'
	| 'hi'
	| 'id'
	| 'vi'
	| 'th';

export type LocaleDirection = 'ltr' | 'rtl';

export interface LocaleMeta {
	readonly code: SupportedLocale;
	readonly nativeName: string;
	readonly englishName: string;
	readonly dir: LocaleDirection;
	readonly fallback: readonly SupportedLocale[];
}

export const SUPPORTED_LOCALES: readonly LocaleMeta[] = [
	{
		code: 'zh',
		nativeName: '简体中文',
		englishName: 'Chinese (Simplified)',
		dir: 'ltr',
		fallback: ['zh', 'en']
	},
	{
		code: 'zh-TW',
		nativeName: '繁體中文',
		englishName: 'Chinese (Traditional)',
		dir: 'ltr',
		fallback: ['zh-TW', 'zh', 'en']
	},
	{
		code: 'en',
		nativeName: 'English',
		englishName: 'English',
		dir: 'ltr',
		fallback: ['en']
	},
	{
		code: 'ja',
		nativeName: '日本語',
		englishName: 'Japanese',
		dir: 'ltr',
		fallback: ['ja', 'en']
	},
	{
		code: 'ko',
		nativeName: '한국어',
		englishName: 'Korean',
		dir: 'ltr',
		fallback: ['ko', 'en']
	},
	{
		code: 'es',
		nativeName: 'Español',
		englishName: 'Spanish',
		dir: 'ltr',
		fallback: ['es', 'en']
	},
	{
		code: 'fr',
		nativeName: 'Français',
		englishName: 'French',
		dir: 'ltr',
		fallback: ['fr', 'en']
	},
	{
		code: 'de',
		nativeName: 'Deutsch',
		englishName: 'German',
		dir: 'ltr',
		fallback: ['de', 'en']
	},
	{
		code: 'pt-BR',
		nativeName: 'Português (Brasil)',
		englishName: 'Portuguese (Brazil)',
		dir: 'ltr',
		fallback: ['pt-BR', 'en']
	},
	{
		code: 'ru',
		nativeName: 'Русский',
		englishName: 'Russian',
		dir: 'ltr',
		fallback: ['ru', 'en']
	},
	{
		code: 'ar',
		nativeName: 'العربية',
		englishName: 'Arabic',
		dir: 'rtl',
		fallback: ['ar', 'en']
	},
	{
		code: 'hi',
		nativeName: 'हिन्दी',
		englishName: 'Hindi',
		dir: 'ltr',
		fallback: ['hi', 'en']
	},
	{
		code: 'id',
		nativeName: 'Bahasa Indonesia',
		englishName: 'Indonesian',
		dir: 'ltr',
		fallback: ['id', 'en']
	},
	{
		code: 'vi',
		nativeName: 'Tiếng Việt',
		englishName: 'Vietnamese',
		dir: 'ltr',
		fallback: ['vi', 'en']
	},
	{
		code: 'th',
		nativeName: 'ภาษาไทย',
		englishName: 'Thai',
		dir: 'ltr',
		fallback: ['th', 'en']
	}
] as const;

export const DEFAULT_LOCALE: SupportedLocale = 'zh';

const LOCALE_BY_CODE = new Map<string, LocaleMeta>(
	SUPPORTED_LOCALES.map((entry) => [entry.code, entry])
);

const LOCALE_BY_LOWER = new Map<string, SupportedLocale>(
	SUPPORTED_LOCALES.map((entry) => [entry.code.toLowerCase(), entry.code])
);

const TRADITIONAL_CHINESE_TAGS = new Set([
	'zh-tw',
	'zh-hk',
	'zh-mo',
	'zh-hant',
	'zh-hant-tw',
	'zh-hant-hk',
	'zh-hant-mo'
]);

export function isSupportedLocale(lang: string | null | undefined): lang is SupportedLocale {
	return typeof lang === 'string' && LOCALE_BY_CODE.has(lang);
}

export function normalizeLocale(
	lang: string | null | undefined,
	fallback: SupportedLocale = 'en'
): SupportedLocale {
	if (!lang) return fallback;
	const cleaned = lang.trim().replace(/_/g, '-');
	if (!cleaned) return fallback;

	const lower = cleaned.toLowerCase();
	const exact = LOCALE_BY_LOWER.get(lower);
	if (exact) return exact;

	if (TRADITIONAL_CHINESE_TAGS.has(lower)) return 'zh-TW';
	if (lower === 'pt' || lower.startsWith('pt-')) return 'pt-BR';

	const primary = lower.split('-')[0];
	const primaryMatch = LOCALE_BY_LOWER.get(primary);
	if (primaryMatch) return primaryMatch;

	return fallback;
}

export function getLocaleMeta(lang: string | null | undefined): LocaleMeta | undefined {
	if (!lang) return undefined;
	const exact = LOCALE_BY_CODE.get(lang);
	if (exact) return exact;
	const lower = lang.trim().replace(/_/g, '-').toLowerCase();
	if (TRADITIONAL_CHINESE_TAGS.has(lower)) return LOCALE_BY_CODE.get('zh-TW');
	const matched = LOCALE_BY_LOWER.get(lower) ?? LOCALE_BY_LOWER.get(lower.split('-')[0]);
	return matched ? LOCALE_BY_CODE.get(matched) : undefined;
}

export function isRtlLocale(lang: string | null | undefined): boolean {
	return getLocaleMeta(lang)?.dir === 'rtl';
}

export function getFallbackChain(lang: string | null | undefined): readonly SupportedLocale[] {
	const meta = getLocaleMeta(lang);
	if (meta) return meta.fallback;
	return ['en'];
}
