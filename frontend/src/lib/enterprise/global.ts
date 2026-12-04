/**
 * Pure Stage 4 Global Enterprise helpers:
 * - Authoritative ISO-4217 minor-unit precision map & currency formatting
 * - Curated IANA timezone catalog grouped by region
 * - SSO HTTPS URL & domain/slug validation helpers
 * - GDPR JSON export & download helpers
 */

export type CurrencyMode = 'fixed' | 'dynamic';

export interface CurrencyMeta {
	code: string;
	minorUnits: number;
	symbol: string;
}

/**
 * Authoritative ISO-4217 minor-unit decimal precision map matching the backend
 * `apps/api/src/enterprise/currency.rs` table.
 */
export const ISO_4217_MINOR_UNITS: Readonly<Record<string, number>> = Object.freeze({
	// 0-decimal currencies
	JPY: 0,
	KRW: 0,
	VND: 0,
	CLP: 0,
	ISK: 0,
	// 3-decimal currencies
	KWD: 3,
	BHD: 3,
	OMR: 3,
	JOD: 3,
	TND: 3,
	// 2-decimal currencies
	USD: 2,
	CNY: 2,
	EUR: 2,
	GBP: 2,
	SGD: 2,
	AED: 2,
	INR: 2,
	THB: 2,
	IDR: 2,
	BRL: 2,
	RUB: 2,
	CAD: 2,
	AUD: 2,
	CHF: 2,
	HKD: 2,
	TWD: 2,
	MXN: 2,
	SAR: 2,
	TRY: 2,
	PLN: 2,
	ZAR: 2,
	PHP: 2,
	MYR: 2,
	NZD: 2
});

export const SUPPORTED_CURRENCIES: readonly CurrencyMeta[] = Object.freeze([
	{ code: 'USD', minorUnits: 2, symbol: '$' },
	{ code: 'CNY', minorUnits: 2, symbol: '¥' },
	{ code: 'EUR', minorUnits: 2, symbol: '€' },
	{ code: 'GBP', minorUnits: 2, symbol: '£' },
	{ code: 'JPY', minorUnits: 0, symbol: '¥' },
	{ code: 'KRW', minorUnits: 0, symbol: '₩' },
	{ code: 'VND', minorUnits: 0, symbol: '₫' },
	{ code: 'SGD', minorUnits: 2, symbol: 'S$' },
	{ code: 'HKD', minorUnits: 2, symbol: 'HK$' },
	{ code: 'TWD', minorUnits: 2, symbol: 'NT$' },
	{ code: 'AED', minorUnits: 2, symbol: 'AED' },
	{ code: 'SAR', minorUnits: 2, symbol: 'SAR' },
	{ code: 'KWD', minorUnits: 3, symbol: 'KWD' },
	{ code: 'BHD', minorUnits: 3, symbol: 'BHD' },
	{ code: 'OMR', minorUnits: 3, symbol: 'OMR' },
	{ code: 'JOD', minorUnits: 3, symbol: 'JOD' },
	{ code: 'TND', minorUnits: 3, symbol: 'TND' },
	{ code: 'AUD', minorUnits: 2, symbol: 'A$' },
	{ code: 'CAD', minorUnits: 2, symbol: 'C$' },
	{ code: 'CHF', minorUnits: 2, symbol: 'CHF' },
	{ code: 'INR', minorUnits: 2, symbol: '₹' },
	{ code: 'THB', minorUnits: 2, symbol: '฿' },
	{ code: 'IDR', minorUnits: 2, symbol: 'Rp' },
	{ code: 'MYR', minorUnits: 2, symbol: 'RM' },
	{ code: 'PHP', minorUnits: 2, symbol: '₱' },
	{ code: 'BRL', minorUnits: 2, symbol: 'R$' },
	{ code: 'MXN', minorUnits: 2, symbol: 'MX$' },
	{ code: 'RUB', minorUnits: 2, symbol: '₽' },
	{ code: 'TRY', minorUnits: 2, symbol: '₺' },
	{ code: 'PLN', minorUnits: 2, symbol: 'zł' },
	{ code: 'ZAR', minorUnits: 2, symbol: 'R' },
	{ code: 'NZD', minorUnits: 2, symbol: 'NZ$' },
	{ code: 'CLP', minorUnits: 0, symbol: 'CLP' },
	{ code: 'ISK', minorUnits: 0, symbol: 'ISK' }
]);

export function normalizeCurrencyCode(currency: string): string {
	return currency.trim().toUpperCase();
}

export function getCurrencyMinorUnits(currency: string): number {
	const code = normalizeCurrencyCode(currency);
	const known = ISO_4217_MINOR_UNITS[code];
	return typeof known === 'number' ? known : 2;
}

export function minorToMajor(minorUnits: number, currency: string): number {
	const decimals = getCurrencyMinorUnits(currency);
	return minorUnits / 10 ** decimals;
}

/**
 * Formats an integer minor-unit amount with exact ISO-4217 fractional digits.
 * Examples:
 * - `formatMinorCurrency(1500, 'JPY', 'en-US')` -> `"¥1,500"` (0 decimals)
 * - `formatMinorCurrency(10050, 'USD', 'en-US')` -> `"$100.50"` (2 decimals)
 * - `formatMinorCurrency(12345, 'KWD', 'en-US')` -> `"KWD 12.345"` (3 decimals)
 */
export function formatMinorCurrency(
	minorUnits: number,
	currency: string,
	locale = 'en-US'
): string {
	const code = normalizeCurrencyCode(currency);
	const decimals = getCurrencyMinorUnits(code);
	const major = minorUnits / 10 ** decimals;
	return formatDecimalCurrency(major, code, locale);
}

/**
 * Formats a major-unit decimal amount with exact ISO-4217 fractional digits.
 */
export function formatDecimalCurrency(
	majorAmount: number | string,
	currency: string,
	locale = 'en-US'
): string {
	const code = normalizeCurrencyCode(currency);
	const decimals = getCurrencyMinorUnits(code);
	const value = typeof majorAmount === 'number' ? majorAmount : Number(majorAmount);
	if (!Number.isFinite(value)) return `${String(majorAmount)} ${code}`.trim();

	try {
		return new Intl.NumberFormat(locale, {
			style: 'currency',
			currency: code,
			minimumFractionDigits: decimals,
			maximumFractionDigits: decimals
		}).format(value);
	} catch {
		const fixed = value.toFixed(decimals);
		return code ? `${code} ${fixed}` : fixed;
	}
}

/**
 * Converts a minor-unit amount in `baseCurrency` into minor units of `quoteCurrency`
 * using a major-unit FX rate (`1 base = rate quote`).
 */
export function convertMinorWithRate(
	minorUnits: number,
	baseCurrency: string,
	quoteCurrency: string,
	rate: number | string
): number | null {
	const parsedRate = typeof rate === 'number' ? rate : Number(rate);
	if (!Number.isFinite(minorUnits) || !Number.isFinite(parsedRate) || parsedRate <= 0) {
		return null;
	}
	const baseMajor = minorToMajor(minorUnits, baseCurrency);
	const quoteDecimals = getCurrencyMinorUnits(quoteCurrency);
	const quoteMajor = baseMajor * parsedRate;
	return Math.round(quoteMajor * 10 ** quoteDecimals);
}

// ---------------------------------------------------------------------------
// Curated IANA Timezone Catalog
// ---------------------------------------------------------------------------

export interface TimezoneGroup {
	regionKey: 'universal' | 'asiaPacific' | 'europeMiddleEast' | 'americas';
	zones: readonly string[];
}

export const TIMEZONE_GROUPS: readonly TimezoneGroup[] = Object.freeze([
	{
		regionKey: 'universal',
		zones: ['UTC']
	},
	{
		regionKey: 'asiaPacific',
		zones: [
			'Asia/Shanghai',
			'Asia/Hong_Kong',
			'Asia/Taipei',
			'Asia/Tokyo',
			'Asia/Seoul',
			'Asia/Singapore',
			'Asia/Bangkok',
			'Asia/Jakarta',
			'Asia/Ho_Chi_Minh',
			'Asia/Kolkata',
			'Asia/Dubai',
			'Asia/Riyadh',
			'Australia/Sydney',
			'Pacific/Auckland'
		]
	},
	{
		regionKey: 'europeMiddleEast',
		zones: [
			'Europe/London',
			'Europe/Dublin',
			'Europe/Paris',
			'Europe/Berlin',
			'Europe/Zurich',
			'Europe/Amsterdam',
			'Europe/Madrid',
			'Europe/Warsaw',
			'Europe/Istanbul',
			'Europe/Moscow',
			'Africa/Johannesburg'
		]
	},
	{
		regionKey: 'americas',
		zones: [
			'America/New_York',
			'America/Chicago',
			'America/Denver',
			'America/Los_Angeles',
			'America/Toronto',
			'America/Mexico_City',
			'America/Sao_Paulo',
			'America/Argentina/Buenos_Aires'
		]
	}
]);

export const ALL_CURATED_TIMEZONES: readonly string[] = Object.freeze(
	TIMEZONE_GROUPS.flatMap((group) => [...group.zones])
);

const IANA_PATTERN = /^(UTC|Etc\/UTC|[A-Za-z][A-Za-z0-9_+-]+(?:\/[A-Za-z0-9_+-]+){1,2})$/;

export function isValidIanaTimezone(timezone: string): boolean {
	const trimmed = timezone.trim();
	if (!trimmed || !IANA_PATTERN.test(trimmed)) return false;
	if (ALL_CURATED_TIMEZONES.includes(trimmed)) return true;
	try {
		new Intl.DateTimeFormat('en-US', { timeZone: trimmed });
		return true;
	} catch {
		return false;
	}
}

export function detectBrowserTimezone(): string {
	try {
		const detected = Intl.DateTimeFormat().resolvedOptions().timeZone;
		if (detected && isValidIanaTimezone(detected)) return detected;
	} catch {
		// Fall through to UTC.
	}
	return 'UTC';
}

export function formatTimeInTimezone(timezone: string, locale = 'en-US', now = new Date()): string {
	const zone = isValidIanaTimezone(timezone) ? timezone : 'UTC';
	try {
		return new Intl.DateTimeFormat(locale, {
			timeZone: zone,
			dateStyle: 'medium',
			timeStyle: 'short'
		}).format(now);
	} catch {
		return now.toISOString();
	}
}

// ---------------------------------------------------------------------------
// SSO URL, Slug & Domain Validation Helpers
// ---------------------------------------------------------------------------

export type SsoUrlValidationResult =
	| { ok: true; url: string }
	| { ok: false; reason: 'empty' | 'invalid_url' | 'https_required' | 'disallowed_host' };

const IPV4_RE = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;
const IPV4_MAPPED_IPV6_RE = /^(?:(?:0{1,4}:){5}|::)ffff:/i;
const IPV6_LINK_LOCAL_RE = /^fe[89ab][0-9a-f]:/i;

function isPrivateOrLoopbackHost(hostname: string): boolean {
	const lower = hostname
		.toLowerCase()
		.replace(/^\[|\]$/g, '')
		.replace(/\.+$/, '');
	if (!lower) return true;

	if (lower.includes(':')) {
		if (
			lower === '::1' ||
			lower === '::' ||
			IPV6_LINK_LOCAL_RE.test(lower) ||
			lower.startsWith('fc') ||
			lower.startsWith('fd') ||
			IPV4_MAPPED_IPV6_RE.test(lower)
		) {
			return true;
		}
		return false;
	}

	if (
		lower === 'localhost' ||
		lower.endsWith('.localhost') ||
		lower.endsWith('.local') ||
		lower.endsWith('.internal') ||
		!lower.includes('.')
	) {
		return true;
	}
	const ipv4 = IPV4_RE.exec(lower);
	if (ipv4) {
		const a = Number(ipv4[1]);
		const b = Number(ipv4[2]);
		if (a === 127 || a === 10 || a === 0) return true;
		if (a === 169 && b === 254) return true;
		if (a === 192 && b === 168) return true;
		if (a === 172 && b >= 16 && b <= 31) return true;
		if (a === 100 && b >= 64 && b <= 127) return true;
	}
	return false;
}

/**
 * Validates that an Enterprise SSO endpoint URL uses HTTPS, embeds no credentials, and points to a
 * non-loopback, non-private, non-metadata host.
 */
export function validateHttpsSsoUrl(raw: string): SsoUrlValidationResult {
	const trimmed = raw.trim();
	if (!trimmed) return { ok: false, reason: 'empty' };
	let parsed: URL;
	try {
		parsed = new URL(trimmed);
	} catch {
		return { ok: false, reason: 'invalid_url' };
	}
	if (parsed.protocol !== 'https:') {
		return { ok: false, reason: 'https_required' };
	}
	if (parsed.username || parsed.password) {
		return { ok: false, reason: 'disallowed_host' };
	}
	if (!parsed.hostname || isPrivateOrLoopbackHost(parsed.hostname)) {
		return { ok: false, reason: 'disallowed_host' };
	}
	return { ok: true, url: parsed.toString() };
}

const SSO_SLUG_RE = /^[a-z0-9][a-z0-9_-]{1,63}$/;

export function validateSsoSlug(raw: string): boolean {
	return SSO_SLUG_RE.test(raw.trim());
}

export function parseAllowedDomains(raw: string): string[] {
	const seen = new Set<string>();
	const result: string[] = [];
	for (const part of raw.split(/[\s,;]+/)) {
		const cleaned = part.trim().replace(/^@+/, '').toLowerCase();
		if (!cleaned || seen.has(cleaned)) continue;
		seen.add(cleaned);
		result.push(cleaned);
	}
	return result;
}

// ---------------------------------------------------------------------------
// GDPR Export & Download Helpers
// ---------------------------------------------------------------------------

export type GdprRequestStatus = 'pending' | 'processing' | 'completed' | 'failed';
export type GdprStatusChipTone = 'neutral' | 'success' | 'warning' | 'danger';

export function gdprStatusTone(status: string): GdprStatusChipTone {
	switch (status) {
		case 'completed':
			return 'success';
		case 'failed':
			return 'danger';
		case 'pending':
		case 'processing':
			return 'warning';
		default:
			return 'neutral';
	}
}

export function buildGdprExportFilename(request: {
	id: string;
	subject_user_id: string;
	created_at?: string;
}): string {
	const safeId = request.id.replace(/[^a-zA-Z0-9_-]/g, '').slice(0, 12) || 'export';
	const datePrefix = request.created_at
		? request.created_at.slice(0, 10).replace(/[^0-9-]/g, '')
		: new Date().toISOString().slice(0, 10);
	return `sylvode-gdpr-export-${datePrefix}-${safeId}.json`;
}

export function serializeGdprExportPayload(payload: unknown): string {
	return `${JSON.stringify(payload ?? {}, null, 2)}\n`;
}

export function triggerJsonDownload(filename: string, payload: unknown): boolean {
	if (
		typeof document === 'undefined' ||
		typeof URL === 'undefined' ||
		typeof URL.createObjectURL !== 'function'
	) {
		return false;
	}
	const content = serializeGdprExportPayload(payload);
	const blob = new Blob([content], { type: 'application/json;charset=utf-8' });
	const objectUrl = URL.createObjectURL(blob);
	try {
		const anchor = document.createElement('a');
		anchor.href = objectUrl;
		anchor.download = filename;
		anchor.style.display = 'none';
		document.body.appendChild(anchor);
		anchor.click();
		document.body.removeChild(anchor);
		return true;
	} finally {
		setTimeout(() => URL.revokeObjectURL(objectUrl), 1000);
	}
}
