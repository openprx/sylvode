import { useParams } from "@solidjs/router";
import { createEffect, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import { confirmAction } from "../components/confirm";
import { FieldInput } from "../components/field-input";
import { FieldValue } from "../components/field-value";
import { PageTitle } from "../components/page-title";
import { Button } from "../components/ui";
import { useAppNavigate, withBase } from "../lib/base";
import { failureMessage, failureOf } from "../lib/errors";
import { actions, fieldText, object, writeValue } from "../lib/fields/commerce";
import { isEditableType } from "../lib/fields/types";
import { bindingLabel, humanizeKey, paymentStatusLabel, transitionLabel } from "../lib/i18n";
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
  return (
    <>
      <Show
        when={data().display !== "table"}
        fallback={
          <table>
            <thead>
              <tr>
                <th>{site.t("record.title")}</th>
                <For each={columns()}>{(key) => <th>{humanizeKey(key)}</th>}</For>
              </tr>
            </thead>
            <tbody>
              <For each={items()}>
                {(item) => (
                  <tr>
                    <td>{fieldText("relation", item)}</td>
                    <For each={columns()}>
                      {(key) => <td>{fieldText("", object(object(item).values)[key])}</td>}
                    </For>
                  </tr>
                )}
              </For>
            </tbody>
          </table>
        }
      >
        <ol class={data().display === "timeline" ? "border-l border-line pl-5 space-y-4" : "pl-5"}>
          <For each={items()}>
            {(item) => (
              <li>
                <strong>{fieldText("relation", item)}</strong>
                <For each={Object.entries(object(object(item).values))}>
                  {([key, value]) => (
                    <div>
                      {humanizeKey(key)} · {fieldText("", value)}
                    </div>
                  )}
                </For>
              </li>
            )}
          </For>
        </ol>
      </Show>
      <Show when={offset() || typeof data().next_reverse_offset === "number"}>
        <div class="flex gap-2">
          <Button
            disabled={busy() || offset() === 0}
            onClick={() => void load(Math.max(0, offset() - 200))}
          >
            {site.t("op.prev")}
          </Button>
          <Button
            disabled={busy() || typeof data().next_reverse_offset !== "number"}
            onClick={() => void load(Number(data().next_reverse_offset))}
          >
            {site.t("op.next")}
          </Button>
        </div>
      </Show>
      <Show when={error()}>
        <p role="alert">{error()}</p>
      </Show>
    </>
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
  const [error, setError] = createSignal("");
  const [ready, setReady] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [startedPayments, setStartedPayments] = createSignal<Record<string, PaymentIntent>>({});
  const [pendingTransition, setPendingTransition] = createSignal<{
    key: string;
    required: string[];
  } | null>(null);
  const [transitionDraft, setTransitionDraft] = createSignal<Record<string, unknown>>({});
  const [nowMs, setNowMs] = createSignal(Date.now());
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
  const save = async () => {
    const values = Object.fromEntries(
      fields()
        .filter((f) => write?.includes(f.key) && f.key in edits())
        .map((f) => [f.key, writeValue(f, edits()[f.key], row()?.values[f.key], !creating)]),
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
    await load();
  };
  const title = () => (creating ? site.t("record.create") : row()?.title || bindingTitle());
  return (
    <section class="mx-auto flex max-w-3xl flex-col gap-4">
      <PageTitle title={title()} />
      <a href={withBase(root)}>{bindingTitle()}</a>
      <h1 class="m-0 text-page font-semibold">{title()}</h1>
      <Show when={error()}>
        <p role="alert" class="text-danger">
          {error()}
        </p>
      </Show>
      <Show when={ready()}>
        <Show
          when={creating || props.edit}
          fallback={
            <>
              <dl class="grid gap-4 rounded-card border border-line p-5">
                <For each={fields().filter((f) => read?.includes(f.key))}>
                  {(field) => {
                    const value = () => row()?.values[field.key];
                    return (
                      <div>
                        <dt class="text-small text-secondary">{field.label}</dt>
                        <dd class="m-0">
                          <Show
                            when={field.type === "image"}
                            fallback={
                              <Show
                                when={field.type === "reverse"}
                                fallback={
                                  <FieldValue
                                    type={field.type}
                                    targetBindings={field.target_bindings}
                                    value={value()}
                                    locale={site.locale}
                                  />
                                }
                              >
                                <Reverse
                                  value={value()}
                                  page={async (offset) =>
                                    (
                                      await site.client.getRecord(
                                        props.binding,
                                        props.id,
                                        undefined,
                                        offset,
                                      )
                                    ).values[field.key]
                                  }
                                />
                              </Show>
                            }
                          >
                            <div class="flex flex-wrap gap-3">
                              <For each={Array.isArray(value()) ? (value() as unknown[]) : []}>
                                {(item) => (
                                  <Show when={typeof object(item).file_id === "string"}>
                                    <img
                                      class="max-h-64 max-w-full rounded-card object-contain"
                                      loading="lazy"
                                      src={site.client.file(
                                        props.binding,
                                        props.id,
                                        field.key,
                                        String(object(item).file_id),
                                      )}
                                      alt={String(object(item).name ?? field.label)}
                                    />
                                  </Show>
                                )}
                              </For>
                            </div>
                          </Show>
                        </dd>
                      </div>
                    );
                  }}
                </For>
              </dl>
              <Show when={activePayments().length > 0}>
                <div class="flex flex-col gap-3">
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
                      const isMock = () =>
                        Boolean(payment.provider_ref && payment.provider_ref.startsWith("mock_"));
                      return (
                        <div
                          class="flex flex-col gap-2 rounded-card border border-line bg-surface p-4"
                          data-payment-field={field.key}
                          data-payment-status={payment.status}
                        >
                          <div class="flex flex-wrap items-center justify-between gap-2">
                            <strong class="text-body">
                              {field.label || site.t("record.paymentTitle")}
                            </strong>
                            <span class="rounded-chip border border-line px-2 py-0.5 text-small">
                              {paymentStatusLabel(payment.status, site.locale)}
                            </span>
                          </div>
                          <Show when={amountText()}>
                            <div class="text-small text-secondary">
                              {site.t("record.paymentAmount")}:{" "}
                              <strong class="text-text">{amountText()}</strong>
                            </div>
                          </Show>
                          <Show when={payment.status === "pending" && secondsLeft() !== null}>
                            <div class="text-small text-warning tabular" role="timer">
                              {(secondsLeft() ?? 0) > 0
                                ? site.t("record.paymentExpires", {
                                    time: formatCountdown(secondsLeft() ?? 0),
                                  })
                                : site.t("record.paymentExpired")}
                            </div>
                          </Show>
                          <Show when={payment.status === "pending"}>
                            <div class="flex flex-wrap gap-2 pt-1">
                              <Show when={checkoutUrl()}>
                                {(url) => (
                                  <a
                                    href={url()}
                                    target="_blank"
                                    rel="noopener noreferrer"
                                    class="inline-flex items-center rounded-button bg-primary px-3 py-1.5 text-small font-medium text-white no-underline"
                                  >
                                    {site.t("record.paymentCheckout")}
                                  </a>
                                )}
                              </Show>
                              <Show when={isMock() && (secondsLeft() === null || (secondsLeft() ?? 0) > 0)}>
                                <Button
                                  disabled={busy()}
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
              <Show when={pendingTransition()}>
                {(pending) => {
                  const reqFields = () =>
                    fields().filter((f) => pending().required.includes(f.key));
                  const label = () => transitionLabel(pending().key, site.locale);
                  return (
                    <form
                      class="flex flex-col gap-3 rounded-card border border-line bg-surface p-4"
                      onSubmit={(e) => {
                        e.preventDefault();
                        const patch = Object.fromEntries(
                          reqFields().map((f) => [
                            f.key,
                            writeValue(
                              f,
                              transitionDraft()[f.key],
                              row()?.values[f.key],
                              true,
                            ),
                          ]),
                        );
                        void act(() => runTransition(pending().key, patch));
                      }}
                    >
                      <p class="m-0 text-small font-medium">
                        {site.t("record.transitionNeedsFields", { action: label() })}
                      </p>
                      <For each={reqFields()}>
                        {(f) => (
                          <FieldInput
                            field={{ ...f, required: true }}
                            value={
                              f.key in transitionDraft()
                                ? transitionDraft()[f.key]
                                : row()?.values[f.key]
                            }
                            onChange={(v) =>
                              setTransitionDraft((old) => ({ ...old, [f.key]: v }))
                            }
                          />
                        )}
                      </For>
                      <div class="flex gap-2">
                        <Button type="submit" disabled={busy()}>
                          {label()}
                        </Button>
                        <Button
                          type="button"
                          variant="secondary"
                          disabled={busy()}
                          onClick={() => {
                            setPendingTransition(null);
                            setTransitionDraft({});
                          }}
                        >
                          {site.t("layout.cancel")}
                        </Button>
                      </div>
                    </form>
                  );
                }}
              </Show>
              <div class="flex gap-2 flex-wrap">
                <Show when={rights().edit}>
                  <a href={withBase(`${root}/${props.id}/edit`)}>{site.t("op.edit")}</a>
                </Show>
                <Show when={rights().remove}>
                  <Button
                    disabled={busy()}
                    onClick={() =>
                      void act(async () => {
                        if (await confirmAction(site.t("record.delete"))) {
                          await site.client.remove(props.binding, props.id);
                          navigate(root);
                        }
                      })
                    }
                  >
                    {site.t("record.delete")}
                  </Button>
                </Show>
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
                      {site.t("record.pay")}
                    </Button>
                  )}
                </For>
              </div>
            </>
          }
        >
          <Show
            when={creating ? (binding?.visitor.can_submit ?? write?.length) : rights().edit}
            fallback={<p>{site.t("err.forbidden")}</p>}
          >
            <form
              class="grid gap-4 rounded-card border border-line p-5"
              onSubmit={(e) => {
                e.preventDefault();
                void act(save);
              }}
            >
              <For each={fields().filter((f) => write?.includes(f.key) && isEditableType(f.type))}>
                {(f) => (
                  <FieldInput
                    field={f}
                    value={f.key in edits() ? edits()[f.key] : row()?.values[f.key]}
                    onChange={(v) => setEdits((old) => ({ ...old, [f.key]: v }))}
                  />
                )}
              </For>
              <Button type="submit" disabled={busy()}>
                {site.t("op.save")}
              </Button>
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
