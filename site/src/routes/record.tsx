import { useParams } from "@solidjs/router";
import { createSignal, For, onSettled, Show } from "solid-js";
import { confirmAction } from "../components/confirm";
import { FieldInput } from "../components/field-input";
import { FieldValue } from "../components/field-value";
import { PageTitle } from "../components/page-title";
import { Button } from "../components/ui";
import { useAppNavigate, withBase } from "../lib/base";
import { failureMessage, failureOf } from "../lib/errors";
import { actions, fieldText, object, writeValue } from "../lib/fields/commerce";
import { isEditableType } from "../lib/fields/types";
import { ManifestGate, useSite } from "../lib/site/store";
import type { Manifest, SiteField, SiteRecord } from "../lib/site/types";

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
                <For each={columns()}>{(key) => <th>{key}</th>}</For>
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
                      {key} · {fieldText("", value)}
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
  const binding = props.manifest.bindings.find((b) => b.key === props.binding);
  const read = props.manifest.operator
    ? binding?.operator?.read_fields
    : binding?.visitor.read_fields;
  const write = creating
    ? binding?.visitor.submit_fields
    : props.manifest.operator
      ? binding?.operator?.update_fields
      : binding?.visitor.submit_fields;
  const rights = () => actions(row());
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
      await site.client.submit(props.binding, values);
    } else if (row()) {
      await site.client.update(props.binding, props.id, values, row()?.updated_at ?? "");
    }
    navigate(root);
  };
  const title = () => (creating ? site.t("record.create") : row()?.title || props.binding);
  return (
    <section class="mx-auto flex max-w-3xl flex-col gap-4">
      <PageTitle title={title()} />
      <a href={withBase(root)}>{props.binding}</a>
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
                  {(key) => (
                    <Button
                      disabled={busy()}
                      onClick={() =>
                        void act(async () => {
                          await site.client.transition(props.binding, props.id, key);
                          await load();
                        })
                      }
                    >
                      {key}
                    </Button>
                  )}
                </For>
                <For each={rights().payments}>
                  {(key) => (
                    <Button
                      disabled={busy()}
                      onClick={() =>
                        void act(async () => {
                          await site.client.pay(props.binding, props.id, key);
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
