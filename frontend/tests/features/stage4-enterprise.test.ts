import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
	ALL_CURATED_TIMEZONES,
	ISO_4217_MINOR_UNITS,
	SUPPORTED_CURRENCIES,
	TIMEZONE_GROUPS,
	buildGdprExportFilename,
	convertMinorWithRate,
	formatDecimalCurrency,
	formatMinorCurrency,
	formatTimeInTimezone,
	gdprStatusTone,
	getCurrencyMinorUnits,
	isValidIanaTimezone,
	parseAllowedDomains,
	serializeGdprExportPayload,
	triggerJsonDownload,
	validateHttpsSsoUrl,
	validateSsoSlug
} from '../../src/lib/enterprise/global';
import { kvRowsToObject } from '../../src/lib/market/settings-kv';
import { installRuneModules } from '../shell-rune-loader';
import {
	formatSiteDecimalAmount,
	formatSiteMoney,
	getCurrencyMinorUnits as getSiteCurrencyMinorUnits
} from '../../../site/src/lib/currency';
import { fieldText } from '../../../site/src/lib/fields/commerce';

// ---------------------------------------------------------------------------
// 1. ISO-4217 Minor-Unit Precision & Formatting (Console + Front-Site)
// ---------------------------------------------------------------------------

test('ISO-4217 minor-unit map matches 0, 2, and 3 decimal precision currencies', () => {
	for (const code of ['JPY', 'KRW', 'VND', 'CLP', 'ISK']) {
		assert.equal(getCurrencyMinorUnits(code), 0, `${code} must use 0 decimals`);
		assert.equal(getSiteCurrencyMinorUnits(code), 0, `site ${code} must use 0 decimals`);
	}
	for (const code of ['KWD', 'BHD', 'OMR', 'JOD', 'TND']) {
		assert.equal(getCurrencyMinorUnits(code), 3, `${code} must use 3 decimals`);
		assert.equal(getSiteCurrencyMinorUnits(code), 3, `site ${code} must use 3 decimals`);
	}
	for (const code of ['USD', 'CNY', 'EUR', 'GBP', 'SGD', 'AED']) {
		assert.equal(getCurrencyMinorUnits(code), 2, `${code} must use 2 decimals`);
		assert.equal(getSiteCurrencyMinorUnits(code), 2, `site ${code} must use 2 decimals`);
	}
	assert.equal(getCurrencyMinorUnits('jpy'), 0);
	assert.equal(getCurrencyMinorUnits(' kwd '), 3);
	assert.equal(getCurrencyMinorUnits('ZZZ'), 2);
	assert.ok(SUPPORTED_CURRENCIES.length >= 20);
	assert.equal(ISO_4217_MINOR_UNITS.JPY, 0);
});

test('formatMinorCurrency renders exact native decimals for JPY (0), USD (2), and KWD (3)', () => {
	const jpy = formatMinorCurrency(1500, 'JPY', 'en-US');
	assert.match(jpy, /1,500/);
	assert.doesNotMatch(jpy, /\./);

	const usd = formatMinorCurrency(10050, 'USD', 'en-US');
	assert.match(usd, /100\.50/);

	const kwd = formatMinorCurrency(12345, 'KWD', 'en-US');
	assert.match(kwd, /12\.345/);

	const cny = formatDecimalCurrency('99.5', 'CNY', 'zh-CN');
	assert.match(cny, /99\.50/);
});

test('convertMinorWithRate handles cross-precision FX conversion accurately', () => {
	// $100.00 (10000 minor) * 150 = ¥15,000 (15000 minor, 0 decimals)
	assert.equal(convertMinorWithRate(10000, 'USD', 'JPY', '150'), 15000);
	// $100.00 (10000 minor) * 0.307 = KWD 30.700 (30700 minor, 3 decimals)
	assert.equal(convertMinorWithRate(10000, 'USD', 'KWD', '0.307'), 30700);
	// ¥15,000 (15000 minor) * 0.0067 = $100.50 (10050 minor, 2 decimals)
	assert.equal(convertMinorWithRate(15000, 'JPY', 'USD', 0.0067), 10050);
	// Invalid rates return null
	assert.equal(convertMinorWithRate(10000, 'USD', 'JPY', 0), null);
	assert.equal(convertMinorWithRate(10000, 'USD', 'JPY', -1.5), null);
	assert.equal(convertMinorWithRate(10000, 'USD', 'JPY', 'abc'), null);
});

test('front-site formatSiteMoney & fieldText preserve ISO-4217 precision', () => {
	const siteJpy = formatSiteMoney(2500, 'JPY', 'en');
	assert.match(siteJpy, /2,500/);
	assert.doesNotMatch(siteJpy, /\./);

	const siteKwd = formatSiteMoney(5250, 'KWD', 'en');
	assert.match(siteKwd, /5\.250/);

	const siteUsd = formatSiteMoney(1999, 'USD', 'en');
	assert.match(siteUsd, /19\.99/);

	const siteEur = formatSiteDecimalAmount('42', 'EUR', 'en');
	assert.match(siteEur, /42\.00/);

	assert.match(fieldText('amount', { minor: 1200, currency: 'JPY' }, 'en'), /1,200/);
	assert.doesNotMatch(fieldText('amount', { minor: 1200, currency: 'JPY' }, 'en'), /\./);
	assert.match(fieldText('amount', { decimal: '12.345', currency: 'KWD' }, 'en'), /12\.345/);
	assert.match(fieldText('amount', { amount_minor: 8850, currency: 'CNY' }, 'zh'), /88\.50/);
});

// ---------------------------------------------------------------------------
// 2. Curated Global IANA Timezone Catalog & Validation
// ---------------------------------------------------------------------------

test('IANA timezone catalog covers global regions and validates canonical zones', () => {
	assert.equal(TIMEZONE_GROUPS.length, 4);
	for (const required of [
		'UTC',
		'Asia/Shanghai',
		'Asia/Tokyo',
		'Asia/Singapore',
		'Asia/Dubai',
		'Europe/London',
		'Europe/Berlin',
		'America/New_York',
		'America/Los_Angeles',
		'America/Sao_Paulo',
		'Australia/Sydney'
	]) {
		assert.ok(ALL_CURATED_TIMEZONES.includes(required), `missing curated timezone ${required}`);
		assert.equal(isValidIanaTimezone(required), true);
	}

	assert.equal(isValidIanaTimezone('Mars/Olympus'), false);
	assert.equal(isValidIanaTimezone(''), false);
	assert.equal(isValidIanaTimezone('Not A Zone'), false);

	const formatted = formatTimeInTimezone(
		'Asia/Tokyo',
		'en-US',
		new Date('2026-06-15T12:00:00.000Z')
	);
	assert.ok(formatted.length > 0);
});

// ---------------------------------------------------------------------------
// 3. Enterprise SSO URL, Slug & Domain Validation Helpers
// ---------------------------------------------------------------------------

test('validateHttpsSsoUrl accepts public HTTPS URLs (incl. fc*/fd* domains) and rejects bypasses', () => {
	assert.deepEqual(validateHttpsSsoUrl('https://idp.acme.com/oauth2/authorize'), {
		ok: true,
		url: 'https://idp.acme.com/oauth2/authorize'
	});
	// Regression: public domains starting with fc/fd must NOT be falsely rejected as IPv6 ULA
	assert.deepEqual(validateHttpsSsoUrl('https://fdic.gov/sso'), {
		ok: true,
		url: 'https://fdic.gov/sso'
	});
	assert.deepEqual(validateHttpsSsoUrl('https://fc-idp.example.com/oauth2'), {
		ok: true,
		url: 'https://fc-idp.example.com/oauth2'
	});
	assert.deepEqual(validateHttpsSsoUrl(''), { ok: false, reason: 'empty' });
	assert.deepEqual(validateHttpsSsoUrl('not-a-url'), { ok: false, reason: 'invalid_url' });
	assert.deepEqual(validateHttpsSsoUrl('http://idp.acme.com'), {
		ok: false,
		reason: 'https_required'
	});
	assert.deepEqual(validateHttpsSsoUrl('javascript:alert(1)'), {
		ok: false,
		reason: 'https_required'
	});
	for (const blocked of [
		'https://localhost/sso',
		'https://localhost./sso',
		'https://sub.localhost./sso',
		'https://127.0.0.1/sso',
		'https://[::1]/sso',
		'https://[::ffff:127.0.0.1]/sso',
		'https://[0:0:0:0:0:ffff:127.0.0.1]/sso',
		'https://[::ffff:169.254.169.254]/latest',
		'https://[fc00::1]/sso',
		'https://[fd12:3456::1]/sso',
		'https://[fe80::1]/sso',
		'https://user:pass@idp.acme.com/sso',
		'https://user@idp.acme.com/sso',
		'https://169.254.169.254/latest/meta-data',
		'https://10.0.0.5/sso',
		'https://192.168.1.10/sso',
		'https://172.16.0.1/sso',
		'https://idp.internal/sso',
		'https://idp.internal./sso',
		'https://idp.local/sso',
		'https://intranet/sso'
	]) {
		assert.deepEqual(
			validateHttpsSsoUrl(blocked),
			{ ok: false, reason: 'disallowed_host' },
			`expected ${blocked} to be rejected`
		);
	}
});

// ---------------------------------------------------------------------------
// 5. Prototype Collision & Pollution Hardening (SpacesStore & Settings KV)
// ---------------------------------------------------------------------------

test('kvRowsToObject ignores __proto__, constructor, and prototype keys without mutating prototype', () => {
	const obj = kvRowsToObject([
		{ id: 1, key: '__proto__', value: '{"polluted":true}' },
		{ id: 2, key: 'constructor', value: '{"x":1}' },
		{ id: 3, key: 'prototype', value: 'bad' },
		{ id: 4, key: 'timeout_ms', value: '5000' },
		{ id: 5, key: 'enabled', value: 'true' }
	]);
	assert.equal(Object.getPrototypeOf(obj), Object.prototype);
	assert.equal(Object.hasOwn(obj, '__proto__'), false);
	assert.equal(Object.hasOwn(obj, 'constructor'), false);
	assert.equal(Object.hasOwn(obj, 'prototype'), false);
	assert.equal((obj as Record<string, unknown>).polluted, undefined);
	assert.equal(({} as Record<string, unknown>).polluted, undefined);
	assert.deepEqual(obj, { timeout_ms: 5000, enabled: true });
});

test('SpacesStore uses Map storage so prototype keys like toString resolve to IDLE_SPACES_STATE', async () => {
	await installRuneModules();
	const { SpacesStore, IDLE_SPACES_STATE } = await import('../../src/lib/spaces/store.svelte');
	const store = new SpacesStore(async () => ({
		code: 0,
		message: 'ok',
		data: { spaces: [], mounts: [] }
	}));

	for (const key of ['toString', 'constructor', '__proto__', 'valueOf', 'hasOwnProperty']) {
		assert.equal(
			store.state(key),
			IDLE_SPACES_STATE,
			`state(${key}) must return IDLE_SPACES_STATE`
		);
	}

	const loaded = await store.load('toString');
	assert.equal(loaded.status, 'ready');
	assert.equal(store.state('toString').status, 'ready');
	store.invalidate('toString');
	assert.equal(store.state('toString'), IDLE_SPACES_STATE);
});

test('validateSsoSlug and parseAllowedDomains normalize enterprise SSO metadata', () => {
	assert.equal(validateSsoSlug('okta-corp'), true);
	assert.equal(validateSsoSlug('azure_ad_01'), true);
	assert.equal(validateSsoSlug('A'), false);
	assert.equal(validateSsoSlug('Okta-Corp'), false);
	assert.equal(validateSsoSlug('-bad'), false);

	assert.deepEqual(parseAllowedDomains(' @Acme.COM, acme.co.jp; acme.com  '), [
		'acme.com',
		'acme.co.jp'
	]);
	assert.deepEqual(parseAllowedDomains('   '), []);
});

// ---------------------------------------------------------------------------
// 4. GDPR Export Filename, Serialization & Download Helpers
// ---------------------------------------------------------------------------

test('GDPR helpers format export filenames, serialize JSON cleanly, and map status tones', () => {
	const filename = buildGdprExportFilename({
		id: '8f14e45f-ea9b-4a8e-9e65-2205e0a81c11',
		subject_user_id: 'user-1',
		created_at: '2026-12-05T01:00:00Z'
	});
	assert.equal(filename, 'sylvode-gdpr-export-2026-12-05-8f14e45f-ea9.json');

	const serialized = serializeGdprExportPayload({
		profile: { email: 'alice@example.com' },
		secrets_stripped: true
	});
	assert.ok(serialized.endsWith('\n'));
	assert.deepEqual(JSON.parse(serialized), {
		profile: { email: 'alice@example.com' },
		secrets_stripped: true
	});

	assert.equal(gdprStatusTone('completed'), 'success');
	assert.equal(gdprStatusTone('pending'), 'warning');
	assert.equal(gdprStatusTone('processing'), 'warning');
	assert.equal(gdprStatusTone('failed'), 'danger');
	assert.equal(gdprStatusTone('unknown'), 'neutral');

	// Safe no-op in non-DOM runtimes
	assert.equal(triggerJsonDownload(filename, { ok: true }), false);
});
