import { formatSiteDecimalAmount, formatSiteMoney } from "../currency";
import { displayValue } from "./refs";

export type ValueFormat = "number" | "amount" | "percent" | "date" | "datetime";

const FORMATS = new Set<string>(["number", "amount", "percent", "date", "datetime"]);

export function isValueFormat(value: unknown): value is ValueFormat {
  return typeof value === "string" && FORMATS.has(value);
}

function tag(locale: string): string {
  if (locale === "en") return "en-US";
  if (locale === "zh") return "zh-CN";
  return locale;
}

/** Formats a resolved value for display; a value that does not fit the format is shown as is. */
export function formatValue(
  value: unknown,
  format: unknown,
  locale: string,
  currency?: string,
): string {
  if (!isValueFormat(format) || value === null || value === undefined || value === "") {
    return displayValue(value);
  }
  if (format === "amount" && typeof value === "object" && !Array.isArray(value)) {
    const obj = value as Record<string, unknown>;
    const code = typeof obj.currency === "string" ? obj.currency : (currency ?? "");
    if (typeof obj.minor === "number" && Number.isFinite(obj.minor)) {
      return formatSiteMoney(obj.minor, code, locale);
    }
    if (typeof obj.amount_minor === "number" && Number.isFinite(obj.amount_minor)) {
      return formatSiteMoney(obj.amount_minor, code, locale);
    }
    if (typeof obj.decimal === "string" || typeof obj.decimal === "number") {
      return formatSiteDecimalAmount(obj.decimal, code, locale);
    }
  }
  if (format === "date" || format === "datetime") {
    const date = new Date(String(value));
    if (Number.isNaN(date.getTime())) return displayValue(value);
    return format === "date"
      ? date.toLocaleDateString(
          tag(locale),
          /^\d{4}-\d{2}-\d{2}$/.test(String(value)) ? { timeZone: "UTC" } : undefined,
        )
      : date.toLocaleString(tag(locale));
  }
  const number = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(number)) return displayValue(value);
  if (format === "amount") {
    return formatSiteDecimalAmount(number, currency ?? "", locale);
  }
  if (format === "percent") return `${number.toLocaleString(tag(locale))}%`;
  return number.toLocaleString(tag(locale));
}
