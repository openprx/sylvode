/**
 * Brand, theme default and boot script, account menu.
 *
 * Run standalone: `bun tests/shell-brand-account.test.ts`
 */
import { readFileSync } from 'node:fs';
import { Suite, assert, assertEqual, finish } from './support/harness';
import { installSvelteSsr, renderToHtml } from './support/svelte-ssr';

await installSvelteSsr();
const { default: BrandMark } = await import('../src/lib/shell/brand/BrandMark.svelte');
const { DEFAULT_THEME, resolveTheme } = await import('../src/lib/theme');
const { LOCALE_OPTIONS, THEME_OPTIONS, normalizeAppLocale } =
	await import('../src/lib/shell/account/account-model');
const { default: AccountMenu } = await import('../src/lib/shell/account/AccountMenu.svelte');

const suite = new Suite('shell-brand-account');
const bootSource = readFileSync(new URL('../static/theme-boot.js', import.meta.url), 'utf8');

suite.check('the favicon is a static SVG with both colour schemes and one stroked path', () => {
	const svg = readFileSync(new URL('../static/favicon.svg', import.meta.url), 'utf8');
	assert(svg.includes('prefers-color-scheme:dark'), 'dark rule');
	assert(svg.includes('#161616') && svg.includes('#EBEBEB'), 'ink colours');
	assertEqual((svg.match(/<path /g) ?? []).length, 1, 'one path');
	const layout = readFileSync(new URL('../src/routes/+layout.svelte', import.meta.url), 'utf8');
	assert(layout.includes('href="/favicon.svg"'), 'layout links the favicon');
});

suite.check('the default theme follows the system', () => {
	assertEqual(DEFAULT_THEME, 'system', 'default');
	assertEqual(resolveTheme('system', true), 'dark', 'system dark');
	assertEqual(resolveTheme('system', false), 'light', 'system light');
	assertEqual(resolveTheme('light', true), 'light', 'explicit light');
	assertEqual(resolveTheme('dark', false), 'dark', 'explicit dark');
});

/** Runs the real boot script against a fake document and storage. */
function boot(options: { stored?: string | null; prefersDark: boolean; storageThrows?: boolean }) {
	const classes = new Set<string>();
	const fakeWindow = {
		matchMedia: (query: string) => ({ matches: query.includes('dark') && options.prefersDark })
	};
	const fakeDocument = { documentElement: { classList: { add: (c: string) => classes.add(c) } } };
	const fakeStorage = {
		getItem: () => {
			if (options.storageThrows) throw new Error('blocked');
			return options.stored ?? null;
		}
	};
	new Function('window', 'document', 'localStorage', bootSource)(
		fakeWindow,
		fakeDocument,
		fakeStorage
	);
	return classes.has('dark');
}

suite.check('theme-boot: nothing stored follows the system', () => {
	assertEqual(boot({ prefersDark: true }), true, 'dark system');
	assertEqual(boot({ prefersDark: false }), false, 'light system');
});
suite.check('theme-boot: explicit choices win over the system', () => {
	assertEqual(boot({ stored: 'light', prefersDark: true }), false, 'light');
	assertEqual(boot({ stored: 'dark', prefersDark: false }), true, 'dark');
	assertEqual(boot({ stored: 'system', prefersDark: true }), true, 'system');
});
suite.check('theme-boot: junk or blocked storage falls back to system, never throws', () => {
	assertEqual(boot({ stored: 'purple', prefersDark: true }), true, 'junk');
	assertEqual(
		boot({ prefersDark: true, storageThrows: true }),
		false,
		'blocked storage leaves light'
	);
});

suite.check('account model: options and locale normalisation', () => {
	assertEqual(THEME_OPTIONS.map((o) => o.value).join(','), 'light,dark,system', 'themes');
	assertEqual(LOCALE_OPTIONS.length, 15, '15 supported languages');
	assertEqual(LOCALE_OPTIONS[0].label, '简体中文', 'zh native name');
	assertEqual(LOCALE_OPTIONS[2].label, 'English', 'en native name');
	assertEqual(LOCALE_OPTIONS.find((o) => o.value === 'ar')?.dir, 'rtl', 'arabic is rtl');
	assertEqual(normalizeAppLocale('en'), 'en', 'en');
	assertEqual(normalizeAppLocale('fr'), 'fr', 'fr supported');
	assertEqual(normalizeAppLocale('zh-Hant'), 'zh-TW', 'zh-Hant -> zh-TW');
	assertEqual(normalizeAppLocale('xx-unknown'), 'zh', 'unknown falls back');
	assertEqual(normalizeAppLocale(null), 'zh', 'null');
});

await suite.checkAsync('BrandMark: named image, or hidden when decorative', async () => {
	const named = await renderToHtml(BrandMark, {});
	assert(named.includes('role="img"') && named.includes('aria-label="Sylvode"'), named);
	assert(named.includes('stroke="currentColor"') && named.includes('width="28"'), 'mono, 28');
	const decorative = await renderToHtml(BrandMark, { decorative: true, size: 24 });
	assert(
		decorative.includes('aria-hidden="true"') && !decorative.includes('role="img"'),
		decorative
	);
});

await suite.checkAsync(
	'AccountMenu: header, radio groups, settings link and sign out',
	async () => {
		const html = await renderToHtml(AccountMenu, {
			open: true,
			anchor: null,
			onclose: () => {},
			user: { name: 'Ada Lovelace', email: 'ada@example.test' },
			theme: 'dark',
			locale: 'en',
			ontheme: () => {},
			onlocale: () => {},
			onsignout: () => {}
		});
		assert(html.includes('data-shell="account-menu"'), 'marker');
		assert(html.includes('Ada Lovelace') && html.includes('ada@example.test'), 'header');
		const dark = /<[^>]*data-theme-option="dark"[^>]*>/.exec(html)?.[0] ?? '';
		const light = /<[^>]*data-theme-option="light"[^>]*>/.exec(html)?.[0] ?? '';
		assert(dark.includes('role="menuitemradio"') && dark.includes('aria-checked="true"'), dark);
		assert(light.includes('aria-checked="false"'), light);
		const en = /<[^>]*data-locale-option="en"[^>]*>/.exec(html)?.[0] ?? '';
		assert(en.includes('aria-checked="true"'), en);
		assertEqual((html.match(/data-theme-option=/g) ?? []).length, 3, 'three themes');
		assertEqual((html.match(/data-locale-option=/g) ?? []).length, 15, 'fifteen languages');
		assert(html.includes('RTL'), 'rtl badge for arabic');
		const settings = /<a[^>]*data-shell="account-settings"[^>]*>/.exec(html)?.[0] ?? '';
		assert(settings.includes('href="/settings"'), settings);
		assert(html.includes('data-shell="account-signout"'), 'sign out');
	}
);

finish(suite.result());
