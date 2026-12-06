import { browser } from '$app/env';
import { init, locale, register } from 'svelte-i18n';
import { mergeMessages, type Messages } from '../ui/foundations/messages';
import {
	DEFAULT_LOCALE,
	SUPPORTED_LOCALES,
	getFallbackChain,
	getLocaleMeta,
	isRtlLocale,
	isSupportedLocale,
	normalizeLocale,
	type LocaleMeta,
	type SupportedLocale
} from './locales';

export {
	DEFAULT_LOCALE,
	SUPPORTED_LOCALES,
	getFallbackChain,
	getLocaleMeta,
	isRtlLocale,
	isSupportedLocale,
	normalizeLocale,
	type LocaleMeta,
	type SupportedLocale
};

// Each `lib/ui` component and each feature folder under `lib/` (`shell`, `surface`, `project`, `oauth`,
// `milestones`, `notifications`, `governance`, `admin`, `setup`, `flow`, `webhooks`, `people`, `nav`, `forms`, `market`, `spaces`) keeps its own
// messages in `locale.<lang>.json` next to the code; they are merged into the app dictionary here, so
// adding a feature never edits the shared locale files. A new feature folder is added to both globs and to
// the list in `tests/features/locale-modules.test.ts`.
const uiZh = import.meta.glob<Messages>(
	'../{ui,shell,surface,project,oauth,milestones,notifications,governance,admin,setup,flow,webhooks,people,nav,forms,market,spaces,payments,enterprise}/**/locale.zh.json',
	{
		eager: false,
		import: 'default'
	}
);
const uiEn = import.meta.glob<Messages>(
	'../{ui,shell,surface,project,oauth,milestones,notifications,governance,admin,setup,flow,webhooks,people,nav,forms,market,spaces,payments,enterprise}/**/locale.en.json',
	{
		eager: false,
		import: 'default'
	}
);

register('zh', async () => {
	const [base, guardrails, pluginsNav, workSurfaces, p4Settings, ...modules] = await Promise.all([
		import('./zh.json').then((m) => m.default as Messages),
		import('./ux-guardrails.zh.json').then((m) => m.default as Messages),
		import('./ux-plugins-nav.zh.json').then((m) => m.default as Messages),
		import('./ux-work-surfaces.zh.json').then((m) => m.default as Messages),
		import('./ux-p4-settings.zh.json').then((m) => m.default as Messages),
		...Object.values(uiZh).map((load) => load())
	]);
	return mergeMessages(base, guardrails, pluginsNav, workSurfaces, p4Settings, ...modules);
});
register('en', async () => {
	const [base, guardrails, pluginsNav, workSurfaces, p4Settings, ...modules] = await Promise.all([
		import('./en.json').then((m) => m.default as Messages),
		import('./ux-guardrails.en.json').then((m) => m.default as Messages),
		import('./ux-plugins-nav.en.json').then((m) => m.default as Messages),
		import('./ux-work-surfaces.en.json').then((m) => m.default as Messages),
		import('./ux-p4-settings.en.json').then((m) => m.default as Messages),
		...Object.values(uiEn).map((load) => load())
	]);
	return mergeMessages(base, guardrails, pluginsNav, workSurfaces, p4Settings, ...modules);
});

type LazyPackLocale = Exclude<SupportedLocale, 'zh' | 'en'>;

const LAZY_PACK_LOADERS: Record<LazyPackLocale, () => Promise<Messages>> = {
	'zh-TW': async () => (await import('./packs/zh-TW.json')).default as Messages,
	ja: async () => (await import('./packs/ja.json')).default as Messages,
	ko: async () => (await import('./packs/ko.json')).default as Messages,
	es: async () => (await import('./packs/es.json')).default as Messages,
	fr: async () => (await import('./packs/fr.json')).default as Messages,
	de: async () => (await import('./packs/de.json')).default as Messages,
	'pt-BR': async () => (await import('./packs/pt-BR.json')).default as Messages,
	ru: async () => (await import('./packs/ru.json')).default as Messages,
	ar: async () => (await import('./packs/ar.json')).default as Messages,
	hi: async () => (await import('./packs/hi.json')).default as Messages,
	id: async () => (await import('./packs/id.json')).default as Messages,
	vi: async () => (await import('./packs/vi.json')).default as Messages,
	th: async () => (await import('./packs/th.json')).default as Messages
};

for (const [code, loader] of Object.entries(LAZY_PACK_LOADERS)) {
	register(code, loader);
}

function syncDocumentLang(lang: string): void {
	if (browser) {
		const next = normalizeLocale(lang, DEFAULT_LOCALE);
		document.documentElement.lang = next;
		document.documentElement.dir = isRtlLocale(next) ? 'rtl' : 'ltr';
	}
}

const storedLocale = browser ? localStorage.getItem('locale') : null;
const savedLocale: SupportedLocale = storedLocale
	? normalizeLocale(storedLocale, DEFAULT_LOCALE)
	: DEFAULT_LOCALE;

init({
	fallbackLocale: 'en',
	initialLocale: savedLocale
});

export function setLocale(lang: string): void {
	const next = normalizeLocale(lang, DEFAULT_LOCALE);
	locale.set(next);
	syncDocumentLang(next);
	if (browser) {
		localStorage.setItem('locale', next);
	}
}

syncDocumentLang(savedLocale);
