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
const MAX_DECIMAL_PRECISION = 8;

const COMPACT_CURRENCY_SYMBOLS: Readonly<Record<string, string>> = Object.freeze({
  CNY: "¥",
  JPY: "¥",
  USD: "$",
  EUR: "€",
  GBP: "£",
  HKD: "HK$",
});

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

function significantFractionDigits(amount: number | string): number {
  if (typeof amount !== "string") return 0;
  const match = amount.trim().match(/^[+-]?\d*\.(\d+)$/);
  if (!match?.[1]) return 0;
  const trimmed = match[1].replace(/0+$/, "");
  return Math.min(trimmed.length, MAX_DECIMAL_PRECISION);
}

/**
 * Formats an integer minor-unit amount using native ISO-4217 decimal precision.
 * Examples:
 * - `formatSiteMoney(1500, "JPY", "en")` -> `"¥1,500"` (0 decimals)
 * - `formatSiteMoney(10050, "USD", "en")` -> `"$100.50"` (2 decimals)
 * - `formatSiteMoney(12345, "KWD", "en")` -> `"12.345 KWD"` (3 decimals)
 */
export function formatSiteMoney(minorUnits: number, currency: string, locale = "en"): string {
  const code = normalizeCurrencyCode(currency);
  const decimals = getCurrencyMinorUnits(code);
  const major = minorUnits / 10 ** decimals;
  return formatSiteDecimalAmount(major, code, locale);
}

/**
 * Formats a major-unit decimal value (number or numeric string) using native ISO-4217 precision.
 * Preserves extra significant fractional digits on decimal string inputs (e.g. `"0.004"` USD -> `"$0.004"`).
 */
export function formatSiteDecimalAmount(
  amount: number | string,
  currency: string,
  locale = "en",
): string {
  const code = normalizeCurrencyCode(currency);
  const decimals = getCurrencyMinorUnits(code);
  const maxDecimals = Math.max(decimals, significantFractionDigits(amount));
  const numeric = typeof amount === "number" ? amount : Number(amount);
  if (!Number.isFinite(numeric)) {
    return [String(amount), code].filter(Boolean).join(" ");
  }
  const numberLocale = resolveNumberLocale(locale);
  const formatOptions: Intl.NumberFormatOptions = {
    minimumFractionDigits: decimals,
    maximumFractionDigits: maxDecimals,
  };
  if (!code) {
    return numeric.toLocaleString(numberLocale, formatOptions);
  }
  const symbol = COMPACT_CURRENCY_SYMBOLS[code];
  if (symbol) {
    const sign = numeric < 0 ? "-" : "";
    const formattedAbs = Math.abs(numeric).toLocaleString(numberLocale, formatOptions);
    return `${sign}${symbol}${formattedAbs}`;
  }
  const formatted = numeric.toLocaleString(numberLocale, formatOptions);
  return `${formatted} ${code}`;
}
