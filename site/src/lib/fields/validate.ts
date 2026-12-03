import { type BuiltinRule, checkBuiltin, type Operand, parseRule, ruleParams } from "../rules";
import type { SiteField } from "../site/types";
import type { FieldVerdict } from "./messages";
import { inputKind } from "./types";

/** `YYYY-MM-DD` of a `datetime-local` or RFC 3339 value is not derived here; the server decides. */
function operand(field: SiteField, value: unknown): Operand | null {
  const kind = inputKind(field.type);
  if (kind === "multi_select")
    return Array.isArray(value) ? { kind: "count", value: value.length } : null;
  if (kind === "number") {
    const n = typeof value === "number" ? value : Number(value);
    if (!Number.isFinite(n)) return null;
    if (field.type === "integer" || field.type === "rating" || field.type === "progress") {
      return Number.isInteger(n) ? { kind: "int", value: BigInt(n) } : null;
    }
    return { kind: "decimal", value: String(n) };
  }
  if (kind === "date") return typeof value === "string" ? { kind: "date", value } : null;
  if (kind === "text" || kind === "textarea" || kind === "single_select") {
    return typeof value === "string" ? { kind: "str", value } : null;
  }
  return null;
}

export function isEmptyValue(value: unknown): boolean {
  return (
    value === undefined ||
    value === null ||
    value === "" ||
    (Array.isArray(value) && value.length === 0)
  );
}

/**
 * Client-side hints only (required and the built-in rules of `rules_client`); the C2 error report of
 * the server is the verdict. Returns the refused rule with its parameters, or null. Rules the
 * mirror cannot evaluate here (CEL, plugin) are skipped.
 */
export function validateField(field: SiteField, value: unknown): FieldVerdict | null {
  if (field.type === "address") {
    const obj =
      value && typeof value === "object" && !Array.isArray(value)
        ? (value as Record<string, unknown>)
        : null;
    const filled =
      obj &&
      typeof obj.recipient === "string" &&
      obj.recipient.trim() &&
      typeof obj.line1 === "string" &&
      obj.line1.trim() &&
      typeof obj.city === "string" &&
      obj.city.trim();
    if (!filled) return field.required ? { code: "required" } : null;
    return null;
  }
  if (isEmptyValue(value)) return field.required ? { code: "required" } : null;
  const op = operand(field, value);
  if (!op) return null;
  for (const raw of field.rules_client ?? []) {
    const parsed = parseRule(raw);
    if (!parsed.ok || parsed.rule.spec.type !== "builtin") continue;
    const rule: BuiltinRule = parsed.rule.spec.rule;
    const verdict = checkBuiltin(rule, op);
    if (verdict === null) continue;
    // A multi select counts options, not characters: say "choose", not "use N characters".
    const code =
      op.kind === "count" && verdict.endsWith("_length")
        ? verdict.replace("_length", "_count")
        : verdict;
    return { code, params: ruleParams(rule), message: parsed.rule.message };
  }
  return null;
}
