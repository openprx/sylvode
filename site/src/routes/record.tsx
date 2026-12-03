import { useParams } from "@solidjs/router";
import { ChevronRight, Clock, CreditCard, ExternalLink, Pencil, Trash2 } from "lucide";
import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import { confirmAction } from "../components/confirm";
import { ErrorNotice } from "../components/error-notice";
import { FieldInput } from "../components/field-input";
import { FieldValue } from "../components/field-value";
import { focusFirstInvalid } from "../components/layout/layout-form";
import { EmptyState, ListFailed, PageSkeleton } from "../components/list-state";
import { PageTitle } from "../components/page-title";
import { Badge, Button, Icon, Table, TBody, TD, TH, THead, TR } from "../components/ui";
import { useAppNavigate, withBase } from "../lib/base";
import { createCountdown } from "../lib/countdown";
import { type Failure, failureMessage, failureOf, waitSeconds } from "../lib/errors";
import { actions, fieldText, object, writeValue } from "../lib/fields/commerce";
import { issueMessage, verdictMessage } from "../lib/fields/messages";
import { isEditableType } from "../lib/fields/types";
import { isEmptyValue, validateField } from "../lib/fields/validate";
import {
  bindingLabel,
  humanizeKey,
  paymentStatusLabel,
  statusBadgeTone,
  statusLabel,
  transitionLabel,
} from "../lib/i18n";
import { fieldIssues, issueField } from "../lib/site/client";
import { ManifestGate, useSite } from "../lib/site/store";
import type { Manifest, PaymentIntent, SiteField, SiteRecord } from "../lib/site/types";

const DESTRUCTIVE_TRANSITIONS = new Set([
  "cancel",
  "refund",
  "reject",
  "void",
  "delete",
  "archive",
]);

function formatCountdown(seconds: number): string {
  const clamped = Math.max(0, Math.floor(seconds));
  const mins = Math.floor(clamped / 60);
  const secs = clamped % 60;
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

function parsePayment(value: unknown): PaymentIntent | null {
  const obj = object(value);
  if (typeof obj.status !== "string") return null;
  return {
    intent_id: typeof obj.intent_id === "string" ? obj.intent_id : null,
    status: obj.status,
    amount: obj.amount,
    paid_at: typeof obj.paid_at === "string" ? obj.paid_at : null,
    expires_at: typeof obj.expires_at === "string" ? obj.expires_at : null,
    provider_ref: typeof obj.provider_ref === "string" ? obj.provider_ref : null,
    checkout_url: typeof obj.checkout_url === "string" ? obj.checkout_url : null,
  };
}

function safeCheckoutUrl(url: string | null | undefined): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    return parsed.protocol === "https:" || parsed.protocol === "http:" ? parsed.toString() : null;
  } catch {
    return null;
  }
}

interface GalleryItem {
  key: string;
  src: string;
  alt: string;
}

function Reverse(props: { value: unknown; page: (offset: number) => Promise<unknown> }) {
  const site = useSite();
  const [paged, setPaged] = createSignal<unknown>();
  const [offset, setOffset] = createSignal(0);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const load = async (next: number) => {
    setBusy(true);
    try {
      setPaged(await props.page(next));
      setOffset(next);
      setError("");
    } catch (e) {
      setError(failureMessage(site.t, failureOf(e)));
    } finally {
      setBusy(false);
    }
  };
  const data = () => object(paged() ?? props.value);
  const items = () => (Array.isArray(data().items) ? (data().items as unknown[]) : []);
  const columns = () => [
    ...new Set(items().flatMap((item) => Object.keys(object(object(item).values)))),
  ];
  const renderCellValue = (key: string, value: unknown) => {
    const raw = fieldText("", value);
    if (typeof value === "string") {
      const tone = statusBadgeTone(value);
      if (tone && /(^|_)(status|state|event)$/.test(key.toLowerCase())) {
        return <Badge tone={tone}>{statusLabel(value, site.locale)}</Badge>;
      }
    }
    const isAmountOrNum = typeof object(value).currency === "string" || typeof value === "number";
    return (
      <span class={isAmountOrNum ? "tabular-nums font-medium text-text" : "break-words"}>
        {raw || "–"}
      </span>
    );
  };

  return (
    <div class="flex flex-col gap-3">
      <Show when={items().length > 0} fallback={<EmptyState message={site.t("layout.noRows")} />}>
        <Show
          when={data().display !== "table"}
          fallback={
            <Table density="compact">
              <THead>
                <tr>
                  <TH>{site.t("record.title")}</TH>
                  <For each={columns()}>{(key) => <TH>{humanizeKey(key)}</TH>}</For>
                </tr>
              </THead>
              <TBody>
                <For each={items()}>
                  {(item) => (
                    <TR>
                      <TD class="font-medium text-text">{fieldText("relation", item)}</TD>
                      <For each={columns()}>
                        {(key) => <TD>{renderCellValue(key, object(object(item).values)[key])}</TD>}
                      </For>
                    </TR>
                  )}
                </For>
              </TBody>
            </Table>
          }
        >
          <Show
            when={data().display === "timeline"}
            fallback={
              <ol class="m-0 grid list-none gap-3 p-0">
                <For each={items()}>
                  {(item) => (
                    <li class="rounded-xl border border-line bg-nav/40 p-3.5">
                      <div class="font-semibold text-text">{fieldText("relation", item)}</div>
                      <dl class="mt-2 grid gap-1.5 text-small sm:grid-cols-2">
                        <For each={Object.entries(object(object(item).values))}>
                          {([key, value]) => (
                            <div class="flex items-baseline justify-between gap-2 sm:flex-col sm:gap-0.5">
                              <dt class="text-meta text-secondary">{humanizeKey(key)}</dt>
                              <dd class="m-0 text-text">{renderCellValue(key, value)}</dd>
                            </div>
                          )}
                        </For>
                      </dl>
                    </li>
                  )}
                </For>
              </ol>
            }
          >
            <ol class="relative m-0 ml-2.5 list-none space-y-5 border-l-2 border-line pl-6 pt-1">
              <For each={items()}>
                {(item, index) => {
                  const entries = () => Object.entries(object(object(item).values));
                  return (
                    <li class="relative">
                      <span
                        aria-hidden="true"
                        class={`absolute -left-[31px] top-1 size-3.5 rounded-full border-2 border-surface-white ${
                          index() === 0 ? "bg-primary ring-4 ring-primary/15" : "bg-line-strong"
                        }`}
                      />
                      <div class="rounded-xl border border-line bg-surface-white p-3.5 shadow-card">
                        <div class="flex flex-wrap items-center justify-between gap-2">
                          <strong class="text-body font-semibold text-text">
                            {fieldText("relation", item)}
                          </strong>
                        </div>
                        <Show when={entries().length > 0}>
                          <dl class="mt-2 grid gap-1.5 text-small">
                            <For each={entries()}>
                              {([key, value]) => (
                                <div class="flex flex-wrap items-baseline justify-between gap-2">
                                  <dt class="text-meta text-secondary">{humanizeKey(key)}</dt>
                                  <dd class="m-0 text-text">{renderCellValue(key, value)}</dd>
                                </div>
                              )}
                            </For>
                          </dl>
                        </Show>
                      </div>
                    </li>
                  );
                }}
              </For>
            </ol>
          </Show>
        </Show>
      </Show>
      <Show when={offset() || typeof data().next_reverse_offset === "number"}>
        <div class="flex items-center gap-2">
          <Button
            variant="secondary"
            size="sm"
            disabled={busy() || offset() === 0}
            onClick={() => void load(Math.max(0, offset() - 200))}
          >
            {site.t("op.prev")}
          </Button>
          <Button
            variant="secondary"
            size="sm"
            disabled={busy() || typeof data().next_reverse_offset !== "number"}
            onClick={() => void load(Number(data().next_reverse_offset))}
          >
            {site.t("op.next")}
          </Button>
        </div>
      </Show>
      <Show when={error()}>
        <ListFailed message={error()} />
      </Show>
    </div>
  );
}

function View(props: { binding: string; id: string; edit: boolean; manifest: Manifest }) {
  const site = useSite();
  const navigate = useAppNavigate();
  const creating = props.id === "new";
  const root = `/records/${encodeURIComponent(props.binding)}`;
  const [fields, setFields] = createSignal<SiteField[]>([]);
  const [row, setRow] = createSignal<SiteRecord>();
  const [edits, setEdits] = createSignal<Record<string, unknown>>({});
  const [issues, setIssues] = createSignal<Record<string, string>>({});
  const [generalIssues, setGeneralIssues] = createSignal<string[]>([]);
  const [formFailure, setFormFailure] = createSignal<Failure | null>(null);
  const [checked, setChecked] = createSignal(false);
  const [error, setError] = createSignal("");
  const [ready, setReady] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [activeImage, setActiveImage] = createSignal(0);
  const [startedPayments, setStartedPayments] = createSignal<Record<string, PaymentIntent>>({});
  const [pendingTransition, setPendingTransition] = createSignal<{
    key: string;
    required: string[];
  } | null>(null);
  const [transitionDraft, setTransitionDraft] = createSignal<Record<string, unknown>>({});
  const [transitionIssues, setTransitionIssues] = createSignal<Record<string, string>>({});
  const [nowMs, setNowMs] = createSignal(Date.now());
  const countdown = createCountdown();
  let editFormRef: HTMLFormElement | undefined;
  let transitionFormRef: HTMLFormElement | undefined;

  const binding = props.manifest.bindings.find((b) => b.key === props.binding);
  const bindingTitle = () => bindingLabel(binding, props.binding, site.locale);
  const read = props.manifest.operator
    ? binding?.operator?.read_fields
    : binding?.visitor.read_fields;
  const write = creating
    ? binding?.visitor.submit_fields
    : props.manifest.operator
      ? binding?.operator?.update_fields
      : binding?.visitor.submit_fields;
  const rights = () => actions(row());
  const editableFields = createMemo(() =>
    fields().filter((f) => write?.includes(f.key) && isEditableType(f.type)),
  );
  const readableFields = createMemo(() => fields().filter((f) => read?.includes(f.key)));
  const galleryImages = createMemo<GalleryItem[]>(() => {
    const rec = row();
    if (!rec) return [];
    const list: GalleryItem[] = [];
    for (const field of readableFields()) {
      if (field.type !== "image") continue;
      const val = rec.values[field.key];
      if (!Array.isArray(val)) continue;
      for (const item of val) {
        const obj = object(item);
        if (typeof obj.file_id === "string") {
          list.push({
            key: `${field.key}:${obj.file_id}`,
            src: site.client.file(props.binding, props.id, field.key, obj.file_id),
            alt: String(obj.name ?? field.label),
          });
        }
      }
    }
    return list;
  });
  const detailFields = createMemo(() =>
    readableFields().filter(
      (f) => f.type !== "image" && f.type !== "reverse" && f.type !== "payment",
    ),
  );
  const reverseFields = createMemo(() => readableFields().filter((f) => f.type === "reverse"));
  const recordStatusBadge = createMemo(() => {
    const rec = row();
    if (!rec) return null;
    for (const key of ["status", "order_status", "state", "fulfilment_status"]) {
      const val = rec.values[key];
      if (typeof val === "string" && val.trim()) {
        const tone = statusBadgeTone(val);
        if (tone) return { tone, label: statusLabel(val, site.locale) };
      }
    }
    return null;
  });
  const activePayments = () => {
    const rec = row();
    if (!rec) return [];
    const started = startedPayments();
    return fields()
      .filter((f) => f.type === "payment" && read?.includes(f.key))
      .map((field) => ({
        field,
        payment: parsePayment(rec.values[field.key]) ?? started[field.key] ?? null,
      }))
      .filter(
        (entry): entry is { field: SiteField; payment: PaymentIntent } =>
          entry.payment !== null && entry.payment.status !== "none",
      );
  };
  const pendingExpiryIso = () => {
    for (const entry of activePayments()) {
      if (entry.payment.status === "pending" && entry.payment.expires_at) {
        return entry.payment.expires_at;
      }
    }
    const raw = row()?.values.expires_at;
    return typeof raw === "string" && raw ? raw : null;
  };
  const load = async () => {
    setError("");
    try {
      const [defs, record] = await Promise.all([
        site.client.fields(props.binding),
        creating ? undefined : site.client.getRecord(props.binding, props.id),
      ]);
      setFields(defs.fields);
      setRow(record);
      setActiveImage(0);
      setReady(true);
    } catch (e) {
      setError(failureMessage(site.t, failureOf(e)));
    }
  };
  onSettled(() => {
    void load();
  });
  let refreshedExpiry: string | null = null;
  createEffect(pendingExpiryIso, (expiryIso) => {
    if (!expiryIso) return;
    const deadline = Date.parse(expiryIso);
    if (Number.isNaN(deadline)) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => {
      const current = Date.now();
      setNowMs(current);
      if (current >= deadline && refreshedExpiry !== expiryIso) {
        refreshedExpiry = expiryIso;
        window.clearInterval(timer);
        void load();
      }
    }, 1000);
    onCleanup(() => window.clearInterval(timer));
  });
  const act = async (run: () => Promise<void>) => {
    if (busy()) return;
    setBusy(true);
    setError("");
    try {
      await run();
    } catch (e) {
      setError(failureMessage(site.t, failureOf(e)));
    } finally {
      setBusy(false);
    }
  };
  const currentFieldValue = (key: string) => (key in edits() ? edits()[key] : row()?.values[key]);

  const handleSave = async (event: SubmitEvent) => {
    event.preventDefault();
    if (busy()) return;
    setChecked(true);
    setFormFailure(null);
    setGeneralIssues([]);

    const hints: Record<string, string> = {};
    for (const field of editableFields()) {
      const val = currentFieldValue(field.key);
      if (!creating && !(field.key in edits()) && !field.required) continue;
      const verdict = validateField(field, val);
      if (verdict) hints[field.key] = verdictMessage(site.t, site.locale, verdict);
    }
    setIssues(() => hints);
    const invalidKeys = editableFields()
      .map((f) => f.key)
      .filter((key) => Boolean(hints[key]));
    if (invalidKeys.length > 0) {
      focusFirstInvalid(editFormRef, invalidKeys);
      return;
    }

    setBusy(true);
    setError("");
    try {
      const values = Object.fromEntries(
        editableFields()
          .filter((f) => (creating ? !isEmptyValue(currentFieldValue(f.key)) : f.key in edits()))
          .map((f) => [
            f.key,
            writeValue(f, currentFieldValue(f.key), row()?.values[f.key], !creating),
          ]),
      );
      if (creating) {
        const created = await site.client.submit(props.binding, values);
        navigate(`${root}/${encodeURIComponent(created.id)}`);
        return;
      }
      if (row()) {
        await site.client.update(props.binding, props.id, values, row()?.updated_at ?? "");
        navigate(`${root}/${encodeURIComponent(props.id)}`);
        return;
      }
      navigate(root);
    } catch (e) {
      const next: Record<string, string> = {};
      const general: string[] = [];
      for (const issue of fieldIssues(e)) {
        const key = issueField(issue);
        const text = issueMessage(site.t, site.locale, issue);
        if (key && editableFields().some((f) => f.key === key)) {
          next[key] = text;
        } else {
          general.push(text);
        }
      }
      setIssues(() => next);
      setGeneralIssues(() => general);
      const serverInvalid = Object.keys(next);
      if (serverInvalid.length > 0) {
        focusFirstInvalid(editFormRef, serverInvalid);
      } else if (general.length === 0) {
        const failure = failureOf(e);
        setFormFailure(() => failure);
        const wait = waitSeconds(failure);
        if (wait > 0) countdown.start(wait);
      }
    } finally {
      setBusy(false);
    }
  };

  const runTransition = async (key: string, extraValues?: Record<string, unknown>) => {
    const label = transitionLabel(key, site.locale);
    if (
      DESTRUCTIVE_TRANSITIONS.has(key) &&
      !(await confirmAction(site.t("record.confirmTransition", { action: label })))
    ) {
      return;
    }
    if (extraValues && Object.keys(extraValues).length > 0 && row()) {
      await site.client.update(props.binding, props.id, extraValues, row()?.updated_at ?? "");
    }
    await site.client.transition(props.binding, props.id, key);
    setPendingTransition(null);
    setTransitionDraft({});
    setTransitionIssues({});
    await load();
  };

  const title = () => (creating ? site.t("record.create") : row()?.title || bindingTitle());
  const anyRequired = () => editableFields().some((f) => f.required);
  const hasFieldErrors = () => Object.values(issues()).some(Boolean);

  return (
    <section class="mx-auto flex max-w-5xl flex-col gap-6">
      <PageTitle title={title()} />
      <div class="flex flex-col gap-3">
        <nav
          aria-label="Breadcrumb"
          class="flex flex-wrap items-center gap-1.5 text-small text-secondary"
        >
          <a
            href={withBase(root)}
            class="text-secondary no-underline transition-colors hover:text-text hover:underline"
          >
            {bindingTitle()}
          </a>
          <Icon icon={ChevronRight} size={14} class="text-control" />
          <span class="truncate font-medium text-text">{title()}</span>
        </nav>

        <div class="flex flex-wrap items-center justify-between gap-4">
          <div class="flex min-w-0 flex-wrap items-center gap-3">
            <h1 class="m-0 break-words text-page font-semibold tracking-tight text-text">
              {title()}
            </h1>
            <Show when={!creating && !props.edit && recordStatusBadge()}>
              {(badge) => <Badge tone={badge().tone}>{badge().label}</Badge>}
            </Show>
          </div>
          <Show when={ready() && !creating && !props.edit}>
            <div class="flex flex-wrap items-center gap-2">
              <For each={rights().payments}>
                {(key) => (
                  <Button
                    disabled={busy()}
                    onClick={() =>
                      void act(async () => {
                        const intent = await site.client.pay(props.binding, props.id, key);
                        setStartedPayments((old) => ({ ...old, [key]: intent }));
                        await load();
                      })
                    }
                  >
                    <Icon icon={CreditCard} size={16} />
                    {site.t("record.pay")}
                  </Button>
                )}
              </For>
              <For each={rights().transitions}>
                {(key) => {
                  const reqs = () => rights().transitionRequires[key] ?? [];
                  return (
                    <Button
                      variant={DESTRUCTIVE_TRANSITIONS.has(key) ? "secondary" : "primary"}
                      disabled={busy()}
                      onClick={() => {
                        const required = reqs();
                        if (required.length > 0) {
                          setTransitionDraft({});
                          setTransitionIssues({});
                          setPendingTransition({ key, required });
                          return;
                        }
                        void act(() => runTransition(key));
                      }}
                    >
                      {transitionLabel(key, site.locale)}
                    </Button>
                  );
                }}
              </For>
              <Show when={rights().edit}>
                <a
                  href={withBase(`${root}/${props.id}/edit`)}
                  class="inline-flex h-[var(--rf-control-height)] items-center gap-2 rounded-button border border-line-strong bg-surface-white px-4 text-button font-medium text-text no-underline transition-colors hover:bg-hover"
                >
                  <Icon icon={Pencil} size={15} />
                  {site.t("op.edit")}
                </a>
              </Show>
              <Show when={rights().remove}>
                <Button
                  variant="ghost"
                  disabled={busy()}
                  class="text-danger hover:bg-danger-bg"
                  onClick={() =>
                    void act(async () => {
                      if (await confirmAction(site.t("record.delete"))) {
                        await site.client.remove(props.binding, props.id);
                        navigate(root);
                      }
                    })
                  }
                >
                  <Icon icon={Trash2} size={15} />
                  {site.t("record.delete")}
                </Button>
              </Show>
            </div>
          </Show>
        </div>
      </div>

      <Show when={error()}>
        <ListFailed message={error()} onRetry={!ready() ? () => void load() : undefined} />
      </Show>

      <Show when={!ready() && !error()}>
        <PageSkeleton />
      </Show>

      <Show when={ready()}>
        <Show
          when={creating || props.edit}
          fallback={
            <div class="flex flex-col gap-6">
              <Show when={pendingTransition()}>
                {(pending) => {
                  const reqFields = () =>
                    fields().filter((f) => pending().required.includes(f.key));
                  const label = () => transitionLabel(pending().key, site.locale);
                  return (
                    <form
                      novalidate
                      ref={(el) => {
                        transitionFormRef = el;
                      }}
                      class="flex flex-col gap-4 rounded-xl border border-line-strong bg-surface-white p-5 shadow-card"
                      onSubmit={(e) => {
                        e.preventDefault();
                        const nextHints: Record<string, string> = {};
                        for (const f of reqFields()) {
                          const val =
                            f.key in transitionDraft()
                              ? transitionDraft()[f.key]
                              : row()?.values[f.key];
                          const verdict = validateField({ ...f, required: true }, val);
                          if (verdict) {
                            nextHints[f.key] = verdictMessage(site.t, site.locale, verdict);
                          }
                        }
                        setTransitionIssues(() => nextHints);
                        const invalid = Object.keys(nextHints);
                        if (invalid.length > 0) {
                          focusFirstInvalid(transitionFormRef, invalid);
                          return;
                        }
                        const patch = Object.fromEntries(
                          reqFields().map((f) => [
                            f.key,
                            writeValue(
                              f,
                              f.key in transitionDraft()
                                ? transitionDraft()[f.key]
                                : row()?.values[f.key],
                              row()?.values[f.key],
                              true,
                            ),
                          ]),
                        );
                        void act(() => runTransition(pending().key, patch));
                      }}
                    >
                      <p class="m-0 text-body font-semibold text-text">
                        {site.t("record.transitionNeedsFields", { action: label() })}
                      </p>
                      <For each={reqFields()}>
                        {(f) => (
                          <FieldInput
                            field={{ ...f, required: true }}
                            idPrefix="tr"
                            value={
                              f.key in transitionDraft()
                                ? transitionDraft()[f.key]
                                : row()?.values[f.key]
                            }
                            error={transitionIssues()[f.key]}
                            onChange={(v) => {
                              setTransitionDraft((old) => ({ ...old, [f.key]: v }));
                              setTransitionIssues((old) => ({ ...old, [f.key]: "" }));
                            }}
                          />
                        )}
                      </For>
                      <div class="flex flex-wrap gap-2">
                        <Button type="submit" disabled={busy()} busy={busy()}>
                          {label()}
                        </Button>
                        <Button
                          type="button"
                          variant="secondary"
                          disabled={busy()}
                          onClick={() => {
                            setPendingTransition(null);
                            setTransitionDraft({});
                            setTransitionIssues({});
                          }}
                        >
                          {site.t("layout.cancel")}
                        </Button>
                      </div>
                    </form>
                  );
                }}
              </Show>

              <Show when={activePayments().length > 0}>
                <div class="flex flex-col gap-4">
                  <For each={activePayments()}>
                    {({ field, payment }) => {
                      const deadline = () =>
                        payment.expires_at ? Date.parse(payment.expires_at) : Number.NaN;
                      const secondsLeft = () =>
                        Number.isNaN(deadline())
                          ? null
                          : Math.max(0, Math.ceil((deadline() - nowMs()) / 1000));
                      const amountText = () =>
                        payment.amount ? fieldText("amount", payment.amount) : "";
                      const checkoutUrl = () => safeCheckoutUrl(payment.checkout_url);
                      const isMock = () => Boolean(payment.provider_ref?.startsWith("mock_"));
                      const tone = () => statusBadgeTone(payment.status) ?? "neutral";
                      return (
                        <div
                          class="flex flex-col gap-4 rounded-xl border border-line bg-surface-white p-5 shadow-card"
                          data-payment-field={field.key}
                          data-payment-status={payment.status}
                        >
                          <div class="flex flex-wrap items-center justify-between gap-3 border-b border-line pb-3.5">
                            <div class="flex items-center gap-2.5">
                              <span class="grid size-9 place-items-center rounded-lg bg-surface text-text">
                                <Icon icon={CreditCard} size={18} />
                              </span>
                              <strong class="text-subheading font-semibold text-text">
                                {field.label || site.t("record.paymentTitle")}
                              </strong>
                            </div>
                            <Badge tone={tone()}>
                              {paymentStatusLabel(payment.status, site.locale)}
                            </Badge>
                          </div>

                          <div class="flex flex-wrap items-baseline justify-between gap-4">
                            <Show when={amountText()}>
                              <div class="flex flex-col gap-0.5">
                                <span class="text-meta font-medium text-secondary">
                                  {site.t("record.paymentAmount")}
                                </span>
                                <span class="tabular-nums text-page font-semibold tracking-tight text-text">
                                  {amountText()}
                                </span>
                              </div>
                            </Show>
                            <Show when={payment.status === "pending" && secondsLeft() !== null}>
                              <div
                                class={`inline-flex items-center gap-1.5 rounded-full border px-3 py-1 text-small font-medium tabular-nums ${
                                  (secondsLeft() ?? 0) > 0
                                    ? "border-warning/25 bg-warning-bg text-warning"
                                    : "border-danger/25 bg-danger-bg text-danger"
                                }`}
                                role="timer"
                              >
                                <Icon icon={Clock} size={14} />
                                {(secondsLeft() ?? 0) > 0
                                  ? site.t("record.paymentExpires", {
                                      time: formatCountdown(secondsLeft() ?? 0),
                                    })
                                  : site.t("record.paymentExpired")}
                              </div>
                            </Show>
                          </div>

                          <Show when={payment.status === "pending"}>
                            <div class="flex flex-wrap items-center gap-2.5 border-t border-line pt-4">
                              <Show when={checkoutUrl()}>
                                {(url) => (
                                  <a
                                    href={url()}
                                    target="_blank"
                                    rel="noopener noreferrer"
                                    class="inline-flex h-[var(--rf-control-height)] items-center gap-2 rounded-button bg-primary px-4 text-button font-medium text-on-primary no-underline transition-opacity hover:opacity-90"
                                  >
                                    {site.t("record.paymentCheckout")}
                                    <Icon icon={ExternalLink} size={14} />
                                  </a>
                                )}
                              </Show>
                              <Show
                                when={
                                  isMock() && (secondsLeft() === null || (secondsLeft() ?? 0) > 0)
                                }
                              >
                                <Button
                                  disabled={busy()}
                                  busy={busy()}
                                  onClick={() =>
                                    void act(async () => {
                                      await site.client.settleMockPayment(
                                        props.binding,
                                        props.id,
                                        field.key,
                                        "success",
                                      );
                                      await load();
                                    })
                                  }
                                >
                                  {site.t("record.confirmMockPayment")}
                                </Button>
                                <Button
                                  variant="secondary"
                                  disabled={busy()}
                                  onClick={() =>
                                    void act(async () => {
                                      await site.client.settleMockPayment(
                                        props.binding,
                                        props.id,
                                        field.key,
                                        "failure",
                                      );
                                      await load();
                                    })
                                  }
                                >
                                  {site.t("record.failMockPayment")}
                                </Button>
                              </Show>
                            </div>
                          </Show>
                        </div>
                      );
                    }}
                  </For>
                </div>
              </Show>

              <div
                class={
                  galleryImages().length > 0
                    ? "grid grid-cols-1 gap-6 md:grid-cols-12"
                    : "flex flex-col gap-6"
                }
              >
                <Show when={galleryImages().length > 0}>
                  <div class="flex flex-col gap-3 md:col-span-5">
                    <div class="overflow-hidden rounded-xl border border-line bg-nav shadow-card">
                      <Show when={galleryImages()[activeImage()] ?? galleryImages()[0]}>
                        {(current) => (
                          <img
                            class="aspect-[4/3] w-full object-cover"
                            src={current().src}
                            alt={current().alt}
                          />
                        )}
                      </Show>
                    </div>
                    <Show when={galleryImages().length > 1}>
                      <fieldset class="m-0 flex gap-2 overflow-x-auto border-0 p-0 pb-1">
                        <legend class="sr-only">{site.t("record.gallery")}</legend>
                        <For each={galleryImages()}>
                          {(img, idx) => (
                            <button
                              type="button"
                              aria-pressed={activeImage() === idx() ? "true" : "false"}
                              onClick={() => setActiveImage(idx())}
                              class={`relative size-16 shrink-0 cursor-pointer overflow-hidden rounded-lg border-2 bg-nav p-0 transition-all ${
                                activeImage() === idx()
                                  ? "border-primary ring-2 ring-primary/20"
                                  : "border-line opacity-75 hover:opacity-100"
                              }`}
                            >
                              <img
                                class="h-full w-full object-cover"
                                loading="lazy"
                                src={img.src}
                                alt={img.alt}
                              />
                            </button>
                          )}
                        </For>
                      </fieldset>
                    </Show>
                  </div>
                </Show>

                <Show when={detailFields().length > 0}>
                  <div
                    class={`rounded-xl border border-line bg-surface-white p-5 shadow-card ${
                      galleryImages().length > 0 ? "md:col-span-7" : ""
                    }`}
                  >
                    <dl class="m-0 grid grid-cols-1 gap-4 sm:grid-cols-2">
                      <For each={detailFields()}>
                        {(field) => {
                          const value = () => row()?.values[field.key];
                          const wide =
                            field.type === "textarea" ||
                            field.type === "long_text" ||
                            field.type === "markdown";
                          return (
                            <div
                              class={`flex min-w-0 flex-col gap-1 ${wide ? "sm:col-span-2" : ""}`}
                            >
                              <dt class="text-meta font-medium text-secondary">{field.label}</dt>
                              <dd class="m-0 min-w-0 text-body text-text">
                                <FieldValue
                                  type={field.type}
                                  fieldKey={field.key}
                                  targetBindings={field.target_bindings}
                                  value={value()}
                                  locale={site.locale}
                                />
                              </dd>
                            </div>
                          );
                        }}
                      </For>
                    </dl>
                  </div>
                </Show>
              </div>

              <For each={reverseFields()}>
                {(field) => (
                  <section class="flex flex-col gap-3 rounded-xl border border-line bg-surface-white p-5 shadow-card">
                    <h2 class="m-0 text-subheading font-semibold text-text">{field.label}</h2>
                    <Reverse
                      value={row()?.values[field.key]}
                      page={async (offset) =>
                        (await site.client.getRecord(props.binding, props.id, undefined, offset))
                          .values[field.key]
                      }
                    />
                  </section>
                )}
              </For>
            </div>
          }
        >
          <Show
            when={creating ? (binding?.visitor.can_submit ?? write?.length) : rights().edit}
            fallback={
              <div class="rounded-xl border border-line bg-surface-white p-6 text-small text-secondary shadow-card">
                {site.t("err.forbidden")}
              </div>
            }
          >
            <form
              novalidate
              ref={(el) => {
                editFormRef = el;
              }}
              class="mx-auto flex w-full max-w-2xl flex-col gap-4 rounded-xl border border-line bg-surface-white p-6 shadow-card"
              onSubmit={(e) => void handleSave(e)}
            >
              <Show when={anyRequired()}>
                <p class="m-0 text-meta text-secondary">{site.t("form.requiredNote")}</p>
              </Show>
              <For each={editableFields()}>
                {(f) => (
                  <FieldInput
                    field={f}
                    idPrefix="rec"
                    value={currentFieldValue(f.key)}
                    error={issues()[f.key]}
                    onChange={(v) => {
                      setEdits((old) => ({ ...old, [f.key]: v }));
                      setIssues((old) => ({ ...old, [f.key]: "" }));
                    }}
                  />
                )}
              </For>
              <Show when={checked() && hasFieldErrors()}>
                <p class="m-0 text-small text-danger" role="alert" data-form-summary>
                  {site.t("form.fixFields")}
                </p>
              </Show>
              <Show when={generalIssues().length > 0}>
                <p class="m-0 text-small text-danger" role="alert">
                  {generalIssues().join(" ")}
                </p>
              </Show>
              <Show when={formFailure()}>
                {(failure) => (
                  <ErrorNotice
                    failure={failure()}
                    liveSeconds={failure().retryAfter !== undefined ? countdown.left() : undefined}
                  />
                )}
              </Show>
              <div class="flex flex-wrap items-center gap-3 pt-2">
                <Button
                  type="submit"
                  disabled={countdown.left() > 0}
                  busy={busy()}
                  busyLabel={site.t("op.saving")}
                >
                  {site.t("op.save")}
                </Button>
                <a
                  href={withBase(creating ? root : `${root}/${encodeURIComponent(props.id)}`)}
                  class="inline-flex h-[var(--rf-control-height)] items-center rounded-button border border-line-strong bg-surface-white px-4 text-button font-medium text-text no-underline transition-colors hover:bg-hover"
                >
                  {site.t("layout.cancel")}
                </a>
              </div>
            </form>
          </Show>
        </Show>
      </Show>
    </section>
  );
}

function Route(props: { edit: boolean }) {
  const params = useParams();
  return (
    <ManifestGate>
      {(manifest) => (
        <Show when={params.binding && params.id && `${params.binding}/${params.id}`} keyed>
          {(key) => {
            const [binding, id] = key.split("/");
            return (
              <View binding={binding ?? ""} id={id ?? ""} edit={props.edit} manifest={manifest} />
            );
          }}
        </Show>
      )}
    </ManifestGate>
  );
}
export function EditRoute() {
  return <Route edit={true} />;
}
export default function RecordRoute() {
  return <Route edit={false} />;
}
