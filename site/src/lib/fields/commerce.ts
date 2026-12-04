import { formatSiteDecimalAmount, formatSiteMoney } from "../currency";
import type { ListQuery, SiteField, SiteRecord } from "../site/types";

export function object(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

export function relationIds(value: unknown): string[] {
  const ids = (Array.isArray(value) ? value : [value]).map((v) =>
    typeof v === "string" ? v : object(v).id,
  );
  return [...new Set(ids.filter((id): id is string => typeof id === "string" && !!id))];
}

/** Many-member updates change only the visible, edited members. */
export function writeValue(
  field: SiteField,
  value: unknown,
  previous: unknown,
  updating: boolean,
): unknown {
  if (field.type !== "relation") return updating && value === undefined ? null : value;
  const next = relationIds(value);
  if (field.cardinality !== "many") return next[0] ?? null;
  if (!updating) return next;
  const old = relationIds(previous);
  return {
    add: next.filter((id) => !old.includes(id)),
    remove: old.filter((id) => !next.includes(id)),
  };
}

export function scalar(value: unknown): unknown {
  const obj = object(value);
  return obj.decimal ?? obj.value ?? value;
}

export function fieldText(type: string, value: unknown, locale = "en"): string {
  if (Array.isArray(value))
    return value
      .map((v) => fieldText(type, v, locale))
      .filter(Boolean)
      .join(", ");
  const obj = object(value);
  const currency = typeof obj.currency === "string" ? obj.currency.trim().toUpperCase() : "";
  if (
    typeof obj.minor === "number" &&
    Number.isFinite(obj.minor) &&
    (type === "amount" || Boolean(currency))
  ) {
    return formatSiteMoney(obj.minor, currency, locale);
  }
  if (
    typeof obj.amount_minor === "number" &&
    Number.isFinite(obj.amount_minor) &&
    (type === "amount" || Boolean(currency))
  ) {
    return formatSiteMoney(obj.amount_minor, currency, locale);
  }
  if (
    (typeof obj.decimal === "string" || typeof obj.decimal === "number") &&
    (type === "amount" || Boolean(currency))
  ) {
    return formatSiteDecimalAmount(obj.decimal, currency, locale);
  }
  if (type === "address" && typeof value === "object")
    return ["recipient", "phone", "line1", "line2", "city", "region", "postcode", "country"]
      .map((part) => obj[part])
      .filter((part) => typeof part === "string" && part)
      .join(", ");
  if (type === "relation")
    return String(obj.title ?? obj.id ?? (typeof value === "string" ? value : ""));
  if (type === "owner") return String(obj.id ?? "");
  if (type === "payment") return String(obj.status ?? "");
  if (type === "image") return String(obj.name ?? "");
  if (type === "reverse") return fieldText("relation", obj.items ?? [], locale);
  const raw = scalar(value);
  return typeof raw === "object" ? "" : String(raw ?? "");
}

export function actions(record: SiteRecord | undefined) {
  return {
    transitions: record?.capabilities?.transitions ?? [],
    transitionRequires: record?.capabilities?.transition_requires ?? {},
    payments: record?.capabilities?.payment_fields ?? [],
    edit: record?.capabilities?.update === true,
    remove: record?.capabilities?.delete === true,
  };
}

export function changeFilter(
  query: ListQuery,
  bucket: "filter" | "min" | "max",
  key: string,
  value: unknown,
): ListQuery {
  const terms = { ...query[bucket] };
  if (value === null || value === undefined || value === "") delete terms[key];
  else terms[key] = String(value);
  return { ...query, [bucket]: terms };
}
