import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, For, Show } from "solid-js";
import { useAppNavigate, withBase } from "../../lib/base";
import { createCountdown } from "../../lib/countdown";
import { waitSeconds } from "../../lib/errors";
import { writeValue } from "../../lib/fields/commerce";
import { issueMessage, verdictMessage } from "../../lib/fields/messages";
import { isEditableType } from "../../lib/fields/types";
import { isEmptyValue, validateField } from "../../lib/fields/validate";
import { resolveText, resolveValue } from "../../lib/layout/refs";
import { issueField } from "../../lib/site/client";
import { useSite } from "../../lib/site/store";
import type { SiteField } from "../../lib/site/types";
import { ErrorNotice } from "../error-notice";
import { FieldInput } from "../field-input";
import { FieldValue } from "../field-value";
import { Button, labelClass } from "../ui";
import { useRuntime } from "./context";

interface FormFieldDef extends SiteField {
  read_only?: boolean;
}

interface Sent {
  id?: string | undefined;
  rows: { key: string; label: string; type: string; value: unknown }[];
}

let formCounter = 0;

/** Moves focus to the first invalid control of a form (after the error state has rendered). */
export function focusFirstInvalid(form: HTMLFormElement | undefined, keys: string[]): void {
  if (!form) return;
  requestAnimationFrame(() => {
    for (const key of keys) {
      const control = form.querySelector<HTMLElement>(
        `[data-field="${CSS.escape(key)}"] :is(input, select, textarea)`,
      );
      if (control) {
        control.focus();
        return;
      }
    }
  });
}

/** The `form` node: a `form` data source as editors, one `submit` action (contract section 1.4). */
export function LayoutForm(props: { props: Record<string, unknown> }): JSX.Element {
  const runtime = useRuntime();
  const site = useSite();
  const navigate = useAppNavigate();
  const idPrefix = `lf${++formCounter}`;
  const sourceName = () =>
    typeof props.props.data === "string" ? props.props.data.replace(/^\$data\./, "") : "";
  const submitName = () => (typeof props.props.submit === "string" ? props.props.submit : "");
  const action = () => runtime.spec.actions?.[submitName()];
  const mode = (): "create" | "update" => {
    const a = action();
    return a && a.kind === "submit" ? a.mode : "create";
  };
  const bindingKey = () => {
    const spec = runtime.spec.data?.[sourceName()];
    const form = spec && spec.source === "form" ? spec.form : undefined;
    const match = typeof form === "string" ? /^binding:(.+)$/.exec(form) : null;
    return match?.[1] ?? "";
  };

  const fields = createMemo<FormFieldDef[]>(() => {
    const source = runtime.data()[sourceName()] as { fields?: FormFieldDef[] } | undefined;
    const all = source?.fields ?? [];
    const subset = Array.isArray(props.props.fields) ? (props.props.fields as string[]) : null;
    const editable = new Set(runtime.editableFields(bindingKey(), mode()));
    return all.filter(
      (field) =>
        !field.read_only &&
        isEditableType(field.type) &&
        editable.has(field.key) &&
        (!subset || subset.includes(field.key)),
    );
  });

  // Update mode starts from the stored record; create mode honours optional layout `defaults`.
  const stored = createMemo<Record<string, unknown>>(() => {
    const a = action();
    if (a?.kind === "submit" && a.mode === "update") {
      const id = resolveValue(a.record, runtime.scope());
      for (const value of Object.values(runtime.data())) {
        const row = value as { id?: unknown; values?: Record<string, unknown> } | undefined;
        if (row && row.id === id && row.values) return row.values;
      }
      return {};
    }
    const rawDefaults = props.props.defaults;
    if (!rawDefaults || typeof rawDefaults !== "object" || Array.isArray(rawDefaults)) return {};
    const scope = runtime.scope();
    const resolved: Record<string, unknown> = {};
    for (const [k, expr] of Object.entries(rawDefaults as Record<string, unknown>)) {
      const val = resolveValue(expr, scope);
      if (val !== undefined && val !== null) resolved[k] = val;
    }
    return resolved;
  });

  const [edits, setEdits] = createSignal<Record<string, unknown>>({});
  const [hints, setHints] = createSignal<Record<string, string>>({});
  const [checked, setChecked] = createSignal(false);
  const [sent, setSent] = createSignal<Sent | null>(null);
  const countdown = createCountdown();
  let form: HTMLFormElement | undefined;
  let resultHeading: HTMLHeadingElement | undefined;
  const currentValue = (key: string) => (key in edits() ? edits()[key] : stored()[key]);

  const state = () => runtime.actions()[submitName()];
  const unavailable = () => runtime.unavailable(submitName());
  const busy = () => state()?.status === "running";
  const reasonId = `${idPrefix}-reason`;
  const issues = createMemo(() => {
    const map: Record<string, string> = {};
    const general: string[] = [];
    for (const issue of state()?.issues ?? []) {
      const key = issueField(issue);
      const text = issueMessage(site.t, site.locale, issue);
      if (key && fields().some((field) => field.key === key)) map[key] = text;
      else general.push(text);
    }
    return { map, general };
  });
  const hasFieldErrors = () =>
    fields().some((field) => Boolean(hints()[field.key] ?? issues().map[field.key]));
  const anyRequired = () => fields().some((field) => field.required);
  const canViewMine = () =>
    mode() === "create" &&
    (site.manifest()?.bindings ?? []).some(
      (binding) => binding.key === bindingKey() && binding.visitor.read_fields.length > 0,
    );

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    setChecked(true);
    const nextHints: Record<string, string> = {};
    for (const field of fields()) {
      const verdict = validateField(field, currentValue(field.key));
      if (verdict) nextHints[field.key] = verdictMessage(site.t, site.locale, verdict);
    }
    setHints(() => nextHints);
    const invalid = fields()
      .map((field) => field.key)
      .filter((key) => nextHints[key]);
    if (invalid.length > 0) return focusFirstInvalid(form, invalid);
    const values: Record<string, unknown> = {};
    for (const field of fields()) {
      const value = currentValue(field.key);
      if (mode() === "update" ? field.key in edits() : !isEmptyValue(value))
        values[field.key] = writeValue(field, value, stored()[field.key], mode() === "update");
    }
    const snapshot: Sent = {
      rows: fields()
        .filter((field) => !isEmptyValue(values[field.key]))
        .map((field) => ({
          key: field.key,
          label: field.label,
          type: field.type,
          value: values[field.key],
        })),
    };
    const ok = await runtime.run(submitName(), values);
    if (ok) {
      const outcome = runtime.outcome(submitName());
      const created =
        outcome?.output && typeof outcome.output === "object"
          ? (outcome.output as {
              id?: unknown;
              values?: Record<string, unknown>;
              capabilities?: { payment_fields?: unknown[] };
            })
          : undefined;
      const createdId = typeof created?.id === "string" && created.id ? created.id : undefined;
      setEdits(() => ({}));
      setChecked(false);
      if (mode() === "create") {
        const hasPayment =
          (Array.isArray(created?.capabilities?.payment_fields) &&
            created.capabilities.payment_fields.length > 0) ||
          Object.values(created?.values ?? {}).some(
            (v) => v !== null && typeof v === "object" && "intent_id" in v && "status" in v,
          ) ||
          (site
            .manifest()
            ?.bindings.find((b) => b.key === bindingKey())
            ?.visitor.read_fields.includes("payment") ??
            false);
        if (createdId && canViewMine() && (hasPayment || props.props.open_created === true)) {
          navigate(`/records/${encodeURIComponent(bindingKey())}/${encodeURIComponent(createdId)}`);
          return;
        }
        setSent(() => ({ ...snapshot, id: createdId }));
        requestAnimationFrame(() => resultHeading?.focus());
      }
      return;
    }
    const outcome = runtime.outcome(submitName());
    const wait = waitSeconds(
      outcome?.error ? { code: outcome.error, retryAfter: outcome.retryAfter } : undefined,
    );
    if (wait > 0) countdown.start(wait);
    const serverInvalid = (outcome?.issues ?? [])
      .map(issueField)
      .filter((key): key is string => Boolean(key));
    if (serverInvalid.length > 0) focusFirstInvalid(form, serverInvalid);
  };

  const failure = () => {
    const current = state();
    if (current?.status !== "error") return null;
    // Field issues are shown at their fields (and in `general` when none can be named).
    if (current.error === "validation_failed" && (current.issues?.length ?? 0) > 0) return null;
    return { code: current.error ?? "request_failed", retryAfter: current.retryAfter };
  };
  const waiting = () => countdown.left() > 0;

  const buttonLabel = () =>
    props.props.submit_label
      ? resolveText(props.props.submit_label, runtime.scope(), runtime.locale)
      : site.t("layout.submit");

  return (
    <>
      <Show when={sent()}>
        {(result) => (
          <section
            class="flex min-w-0 flex-col gap-3 rounded-card border border-success bg-success-bg p-4"
            role="status"
            data-layout-node="form-result"
          >
            <h2
              class="m-0 text-subheading font-semibold text-text outline-none"
              tabindex="-1"
              ref={(element) => {
                resultHeading = element;
              }}
            >
              {site.t("form.sentTitle")}
            </h2>
            <p class="m-0 text-small text-secondary">{site.t("form.sentBody")}</p>
            <dl class="m-0 flex min-w-0 flex-col gap-2">
              <For each={result().rows}>
                {(row) => (
                  <div class="flex min-w-0 flex-col" data-result-field={row.key}>
                    <dt class={labelClass}>{row.label}</dt>
                    <dd class="m-0 min-w-0 break-words text-small text-text">
                      <FieldValue type={row.type} value={row.value} locale={site.locale} />
                    </dd>
                  </div>
                )}
              </For>
            </dl>
            <div class="flex flex-wrap items-center gap-3">
              <Show when={result().id && canViewMine()}>
                <a
                  class="inline-flex h-[var(--rf-control-height-sm)] items-center justify-center rounded-button bg-primary px-4 text-small font-medium text-on-primary no-underline transition-opacity hover:opacity-90"
                  href={withBase(
                    `/records/${encodeURIComponent(bindingKey())}/${encodeURIComponent(result().id ?? "")}`,
                  )}
                >
                  {site.t("record.viewCreated")}
                </a>
              </Show>
              <Show when={canViewMine()}>
                <a
                  class="text-primary underline underline-offset-2"
                  href={withBase(`/mine/${bindingKey()}`)}
                >
                  {site.t("form.viewMine")}
                </a>
              </Show>
              <Button variant="secondary" onClick={() => setSent(() => null)}>
                {site.t("form.sendAnother")}
              </Button>
            </div>
          </section>
        )}
      </Show>
      <Show when={!sent()}>
        <form
          class="flex min-w-0 flex-col gap-3"
          data-layout-node="form"
          onSubmit={submit}
          novalidate
          ref={(element) => {
            form = element;
          }}
        >
          <Show when={anyRequired()}>
            <p class="m-0 text-meta text-secondary">{site.t("form.requiredNote")}</p>
          </Show>
          <For each={fields()}>
            {(field) => (
              <FieldInput
                field={field}
                idPrefix={idPrefix}
                value={currentValue(field.key)}
                error={hints()[field.key] ?? issues().map[field.key]}
                onChange={(value) => {
                  setEdits((current) => ({ ...current, [field.key]: value }));
                  setHints((current) => ({ ...current, [field.key]: "" }));
                }}
              />
            )}
          </For>
          <Show when={(checked() || state()?.status === "error") && hasFieldErrors()}>
            <p class="m-0 text-small text-danger" role="alert" data-form-summary>
              {site.t("form.fixFields")}
            </p>
          </Show>
          <Show when={issues().general.length > 0 && state()?.status === "error"}>
            <p class="m-0 text-small text-danger" role="alert">
              {issues().general.join(" ")}
            </p>
          </Show>
          <Show when={failure()}>
            {(current) => (
              <ErrorNotice
                failure={current()}
                liveSeconds={current().retryAfter !== undefined ? countdown.left() : undefined}
              />
            )}
          </Show>
          <div class="flex flex-col items-start gap-1">
            <Button
              type="submit"
              disabled={unavailable() !== null || waiting()}
              busy={busy()}
              busyLabel={site.t("form.sending")}
              aria-describedby={unavailable() !== null ? reasonId : undefined}
            >
              {buttonLabel()}
            </Button>
            <Show when={unavailable() !== null}>
              <p id={reasonId} class="m-0 text-meta text-secondary">
                {site.t("layout.notAvailable")}
              </p>
            </Show>
          </div>
        </form>
      </Show>
    </>
  );
}
