import type { Translate } from "../errors";
import type { MessageKey } from "../i18n";
import { pickText } from "../i18n";
import { type BuiltinRule, parseRule, ruleParams } from "../rules";
import type { FieldIssue, SiteField } from "../site/types";

/** Why a value was refused: a rule code (`max_length`, `required`, ...) with the rule's parameters. */
export interface FieldVerdict {
  code: string;
  params?: Record<string, unknown> | null | undefined;
  /** The rule author's own message (per-locale map), which wins over the built-in sentence. */
  message?: Record<string, string> | null | undefined;
}

const RULE_KEYS: Record<string, MessageKey> = {
  required: "form.required",
  min: "rule.min",
  max: "rule.max",
  min_length: "rule.min_length",
  max_length: "rule.max_length",
  min_count: "rule.min_count",
  max_count: "rule.max_count",
  pattern: "rule.pattern",
  enum: "rule.enum",
  email: "rule.email",
  url: "rule.url",
};

function boundText(params: FieldVerdict["params"]): string {
  const bound = params?.bound;
  return typeof bound === "string" || typeof bound === "number" ? String(bound) : "";
}

/** A human sentence for a rule verdict, in the visitor's language, with the rule's parameters. */
export function verdictMessage(t: Translate, locale: string, verdict: FieldVerdict): string {
  if (verdict.message) {
    const own = pickText(verdict.message, locale);
    if (own) return own;
  }
  const key = RULE_KEYS[verdict.code] ?? "rule.invalid";
  return t(key, { bound: boundText(verdict.params) });
}

/** The same sentence for an issue the server reported (`validation_failed` report entry). */
export function issueMessage(t: Translate, locale: string, issue: FieldIssue): string {
  return verdictMessage(t, locale, { code: issue.code, params: issue.params });
}

/**
 * Constraint lines shown before the visitor fails them ("Up to 80 characters."), from the
 * built-in rules of `rules_client`. Rules with their own message state nothing here.
 */
export function ruleHints(t: Translate, field: SiteField): string[] {
  const out: string[] = [];
  const count = field.type === "multi_select";
  for (const raw of field.rules_client ?? []) {
    const parsed = parseRule(raw);
    if (!parsed.ok || parsed.rule.spec.type !== "builtin") continue;
    const rule: BuiltinRule = parsed.rule.spec.rule;
    const params = ruleParams(rule);
    if (!params) continue;
    const kind =
      count && rule.kind.endsWith("_length") ? rule.kind.replace("_length", "_count") : rule.kind;
    out.push(t(`hint.${kind}` as MessageKey, { bound: boundText(params) }));
  }
  return out;
}

/** Help text, then the constraint lines; the visible description of a field. */
export function fieldDescription(t: Translate, locale: string, field: SiteField): string {
  const text = pickText(field.description, locale).trim();
  return [text, ...ruleHints(t, field)].filter(Boolean).join(" ");
}
