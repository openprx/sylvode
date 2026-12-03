import { ApiError } from "./api";
import type { MessageKey } from "./i18n";

export type Translate = (key: MessageKey, values?: Record<string, string | number>) => string;

/** What a failed request tells the UI: a stable code, plus the server's retry hint when it sent one. */
export interface Failure {
  code: string;
  retryAfter?: number | undefined;
}

/** The typed code of a failed request: the envelope code, `conflict`, `http_<status>` or `request_failed`. */
export function failureCode(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.errorCode) return error.errorCode;
    if (error.status === 409 || error.status === 412) return "conflict";
    return `http_${error.status}`;
  }
  return "request_failed";
}

export function failureOf(error: unknown): Failure {
  return error instanceof ApiError
    ? { code: failureCode(error), retryAfter: error.retryAfter }
    : { code: failureCode(error) };
}

/**
 * The page cannot be shown because a layout source names a binding this site has not published.
 * The API answers `layout_invalid` with `binding_missing` on an error, or `binding_missing` itself.
 */
export function isBindingMissing(failure: {
  code?: string | undefined;
  details?: unknown;
}): boolean {
  if (failure.code === "binding_missing") return true;
  if (failure.code !== "layout_invalid" || !failure.details || typeof failure.details !== "object")
    return false;
  const errors = (failure.details as { errors?: unknown }).errors;
  return (
    Array.isArray(errors) &&
    errors.some(
      (item) =>
        !!item &&
        typeof item === "object" &&
        (item as { code?: unknown }).code === "binding_missing",
    )
  );
}

export function isRateLimited(code: string): boolean {
  return code === "rate_limited" || code === "http_429";
}

/** Seconds to wait before the next try; only a rate limit with a `Retry-After` has one. */
export function waitSeconds(failure: Failure | undefined): number {
  return failure && isRateLimited(failure.code) ? (failure.retryAfter ?? 0) : 0;
}

const KEYS: Record<string, MessageKey> = {
  registration_invalid: "account.invalid",
  conflict: "err.conflict",
  version_conflict: "err.conflict",
  unauthorized: "err.signIn",
  http_401: "err.signIn",
  operator_required: "err.signIn",
  forbidden: "err.forbidden",
  origin_refused: "err.originRefused",
  http_403: "err.forbidden",
  action_not_allowed: "err.forbidden",
  field_not_allowed: "err.forbidden",
  not_found: "err.notFound",
  http_404: "err.notFound",
  record_missing: "err.notFound",
  binding_missing: "err.notFound",
  body_too_large: "err.tooLarge",
  http_413: "err.tooLarge",
  validation_failed: "err.validation",
  http_422: "err.validation",
  constraint_failed: "err.constraint",
  claim_empty: "err.claimEmpty",
  field_not_filterable: "err.filter",
  request_failed: "err.network",
  internal: "err.server",
};

/**
 * A sentence for a failure; never the raw code. `seconds` overrides the server's `Retry-After`
 * (the live countdown); zero means the wait is over.
 */
export function failureMessage(t: Translate, failure: Failure, seconds?: number): string {
  if (isRateLimited(failure.code)) {
    const left = seconds ?? failure.retryAfter;
    if (left === undefined) return t("err.rateLimited");
    return left > 0 ? t("err.rateLimitedIn", { seconds: left }) : t("err.rateLimitedDone");
  }
  const key = KEYS[failure.code];
  if (key) return t(key);
  if (/^http_5\d\d$/.test(failure.code)) return t("err.server");
  return t("err.generic");
}
