import { useParams } from "@solidjs/router";
import type { JSX } from "@solidjs/web";
import { createSignal, For, onSettled, Show } from "solid-js";
import { FieldInput } from "../components/field-input";
import { FieldValue } from "../components/field-value";
import type { ListStatus } from "../components/list-state";
import { PageTitle } from "../components/page-title";
import { RecordTable } from "../components/record-table";
import { Button, Input, NativeSelect } from "../components/ui";
import { useAppNavigate, withBase } from "../lib/base";
import { failureMessage, failureOf } from "../lib/errors";
import { changeFilter } from "../lib/fields/commerce";
import { ManifestGate, useSite } from "../lib/site/store";
import type { ListQuery, Manifest, Paginated, SiteField, SiteRecord } from "../lib/site/types";

const PER_PAGE = 20;

function Mine(props: { binding: string; manifest: Manifest; mine: boolean }): JSX.Element {
  const site = useSite();
  const navigate = useAppNavigate();
  const title = () => (props.mine ? site.t("mine.title") : props.binding);
  const info = props.manifest.bindings.find((item) => item.key === props.binding);
  const audience = props.manifest.operator ? info?.operator : info?.visitor;
  const [fields, setFields] = createSignal<SiteField[]>([]);
  const [result, setResult] = createSignal<Paginated<SiteRecord> | null>(null);
  const [page, setPage] = createSignal(1);
  const [status, setStatus] = createSignal<ListStatus>("loading");
  const [message, setMessage] = createSignal("");

  const [cards, setCards] = createSignal(false);
  const [filters, setFilters] = createSignal<ListQuery>({});
  let pending = 0;
  const filter = (bucket: "filter" | "min" | "max", key: string, value: unknown) => {
    setFilters((prev) => changeFilter(prev, bucket, key, value));
  };
  const loadFields = async () => {
    if (fields().length > 0) return;
    const response = await site.client.fields(props.binding);
    const keep = new Set(audience?.read_fields ?? []);
    setFields(() => response.fields.filter((field) => keep.has(field.key)));
  };

  const fetchPage = async (next: number) => {
    return site.client.listRecords(props.binding, {
      ...filters(),
      mine: props.mine,
      page: next,
      per_page: PER_PAGE,
    });
  };

  /** Fields and one page of records; the list is `ready` only when both arrived. */
  const load = async (next: number) => {
    const generation = ++pending;
    if (!result()) setStatus("loading");
    try {
      await loadFields();
      const data = await fetchPage(next);
      if (generation !== pending) return;
      setResult(() => data);
      setPage(next);
      setStatus("ready");
    } catch (error) {
      if (generation !== pending) return;
      setMessage(failureMessage(site.t, failureOf(error)));
      setStatus("failed");
    }
  };

  onSettled(() => {
    if (!audience?.read_fields.length) return;
    void load(1);
  });

  const retry = () => {
    setResult(() => null);
    void load(page());
  };

  const pages = () => Math.max(Math.ceil((result()?.total ?? 0) / PER_PAGE), 1);

  return (
    <section class="flex flex-col gap-4" data-view={props.mine ? "mine" : "list"}>
      <PageTitle title={title()} />
      <h1 class="text-page font-semibold m-0">{title()}</h1>
      <Show when={info?.visitor.can_submit ?? info?.visitor.submit_fields.length}>
        <a href={withBase(`/records/${props.binding}/new`)}>{site.t("record.create")}</a>
      </Show>
      <Show
        when={audience?.read_fields.length}
        fallback={<p class="text-secondary m-0">{site.t("mine.none")}</p>}
      >
        <form
          class="flex flex-wrap items-end gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void load(1);
          }}
        >
          <For each={fields().filter((f) => audience?.filter_fields?.includes(f.key))}>
            {(f) =>
              ["number", "amount", "integer", "date"].includes(f.type) ? (
                <For each={["min", "max"] as const}>
                  {(bound) => (
                    <Input
                      label={site.t(bound === "min" ? "record.min" : "record.max", {
                        field: f.label,
                      })}
                      type={f.type === "date" ? "date" : "number"}
                      step="any"
                      value={filters()[bound]?.[f.key] ?? ""}
                      onChange={(v) => filter(bound, f.key, v)}
                    />
                  )}
                </For>
              ) : f.type === "boolean" ? (
                <NativeSelect
                  label={f.label}
                  emptyLabel={site.t("form.noneOption")}
                  options={[
                    { value: "true", label: site.t("common.yes") },
                    { value: "false", label: site.t("common.no") },
                  ]}
                  value={filters().filter?.[f.key] ?? ""}
                  onChange={(v) => filter("filter", f.key, v)}
                />
              ) : (
                <FieldInput
                  field={{
                    ...f,
                    type: f.type === "multi_select" ? "single_select" : f.type,
                    required: false,
                    cardinality: "one",
                  }}
                  value={filters().filter?.[f.key]}
                  onChange={(v) => filter("filter", f.key, v)}
                />
              )
            }
          </For>
          <Show when={audience?.filter_fields?.length}>
            <Button type="submit">{site.t("record.filter")}</Button>
          </Show>
          <Button type="button" variant="secondary" onClick={() => setCards(!cards())}>
            {site.t(cards() ? "record.table" : "record.cards")}
          </Button>
        </form>
        <Show
          when={cards() && status() === "ready" && result()?.items.length}
          fallback={
            <RecordTable
              fields={fields()}
              rows={result()?.items ?? []}
              locale={site.locale}
              empty={site.t(props.mine ? "mine.empty" : "layout.noRows")}
              status={status()}
              failedMessage={message()}
              onRetry={retry}
              onRowClick={(r) => navigate(`/records/${props.binding}/${r.id}`)}
              actionLabel={site.t("record.open")}
            />
          }
        >
          <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            <For each={result()?.items}>
              {(r) => (
                <article class="rounded-card border border-line bg-surface-white p-4">
                  <a href={withBase(`/records/${props.binding}/${r.id}`)}>{r.title || r.id}</a>
                  <dl>
                    <For each={fields()}>
                      {(f) => (
                        <>
                          <dt class="text-secondary">{f.label}</dt>
                          <dd class="m-0">
                            <FieldValue
                              type={f.type}
                              targetBindings={f.target_bindings}
                              value={r.values[f.key]}
                              locale={site.locale}
                            />
                          </dd>
                        </>
                      )}
                    </For>
                  </dl>
                </article>
              )}
            </For>
          </div>
        </Show>
        <Show when={pages() > 1}>
          <div class="flex items-center gap-3">
            <Button
              variant="secondary"
              size="sm"
              disabled={page() <= 1}
              onClick={() => void load(page() - 1)}
            >
              {site.t("op.prev")}
            </Button>
            <span class="text-secondary text-small">
              {site.t("op.page", { page: page(), pages: pages() })}
            </span>
            <Button
              variant="secondary"
              size="sm"
              disabled={page() >= pages()}
              onClick={() => void load(page() + 1)}
            >
              {site.t("op.next")}
            </Button>
          </div>
        </Show>
      </Show>
    </section>
  );
}

/** The visitor's own records of one binding (`scope: own`; the server filters by the cookie). */
export function BindingList(props: { mine: boolean }): JSX.Element {
  const params = useParams();
  return (
    <ManifestGate>
      {(manifest) => (
        <Show when={params.binding} keyed>
          {(binding) => <Mine binding={binding} manifest={manifest} mine={props.mine} />}
        </Show>
      )}
    </ManifestGate>
  );
}

export default function MineRoute() {
  return <BindingList mine={true} />;
}
export function ListRoute() {
  return <BindingList mine={false} />;
}
