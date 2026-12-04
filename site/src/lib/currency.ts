/**
 * Authoritative ISO-4217 minor-unit precision table and dynamic currency formatter for Front-Site.
 * Ensures zero-decimal currencies (JPY, KRW, VND) and three-decimal currencies (KWD, BHD, OMR, JOD)
 * render with exact native decimal precision across every locale.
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
  NZD: 2,
});

const DEFAULT_MINOR_UNITS = 2;

export function normalizeCurrencyCode(currency: string): string {
  return currency.trim().toUpperCase();
}

export function getCurrencyMinorUnits(currency: string): number {
  const code = normalizeCurrencyCode(currency);
  const precision = ISO_4217_MINOR_UNITS[code];
  return typeof precision === "number" ? precision : DEFAULT_MINOR_UNITS;
}

function resolveNumberLocale(locale?: string): string {
  if (!locale) return "en-US";
  if (locale === "en") return "en-US";
  if (locale === "zh") return "zh-CN";
  return locale;
}

/**
 * Formats an integer minor-unit amount using native ISO-4217 decimal precision.
 * Examples:
 * - `formatSiteMoney(1500, "JPY", "en")` -> `"¥1,500"` (0 decimals)
 * - `formatSiteMoney(10050, "USD", "en")` -> `"$100.50"` (2 decimals)
 * - `formatSiteMoney(12345, "KWD", "en")` -> `"KWD 12.345"` (3 decimals)
 */
export function formatSiteMoney(minorUnits: number, currency: string, locale = "en"): string {
  const code = normalizeCurrencyCode(currency);
  const decimals = getCurrencyMinorUnits(code);
  const major = minorUnits / 10 ** decimals;
  return formatSiteDecimalAmount(major, code, locale);
}

/**
 * Formats a major-unit decimal value (number or numeric string) using native ISO-4217 precision.
 */
export function formatSiteDecimalAmount(
  amount: number | string,
  currency: string,
  locale = "en",
): string {
  const code = normalizeCurrencyCode(currency);
  const decimals = getCurrencyMinorUnits(code);
  const numeric = typeof amount === "number" ? amount : Number(amount);
  if (!Number.isFinite(numeric)) {
    return [String(amount), code].filter(Boolean).join(" ");
  }
  if (!code) {
    return numeric.toLocaleString(resolveNumberLocale(locale), {
      minimumFractionDigits: decimals,
      maximumFractionDigits: decimals,
    });
  }
  try {
    return new Intl.NumberFormat(resolveNumberLocale(locale), {
      style: "currency",
      currency: code,
      minimumFractionDigits: decimals,
      maximumFractionDigits: decimals,
    }).format(numeric);
  } catch {
    return `${code} ${numeric.toFixed(decimals)}`;
  }
}
