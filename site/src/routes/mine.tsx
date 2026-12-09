import { useParams } from "@solidjs/router";
import type { JSX } from "@solidjs/web";
import { LayoutGrid, Plus, Table as TableIcon } from "lucide";
import { createSignal, For, onSettled, Show } from "solid-js";
import { FieldInput } from "../components/field-input";
import { EmptyState, type ListStatus } from "../components/list-state";
import { PageTitle } from "../components/page-title";
import { RecordTable } from "../components/record-table";
import { Badge, Button, Icon, Input, NativeSelect } from "../components/ui";
import { routeHref, useAppNavigate, withBase } from "../lib/base";
import { failureMessage, failureOf } from "../lib/errors";
import { changeFilter } from "../lib/fields/commerce";
import { bindingLabel } from "../lib/i18n";
import { ManifestGate, useSite } from "../lib/site/store";
import type { ListQuery, Manifest, Paginated, SiteField, SiteRecord } from "../lib/site/types";

const PER_PAGE = 20;

function Mine(props: {
  binding: string;
  manifest: Manifest;
  mine: boolean;
  grouped?: boolean;
}): JSX.Element {
  const site = useSite();
  const navigate = useAppNavigate();
  const info = props.manifest.bindings.find((item) => item.key === props.binding);
  const bindingName = () => bindingLabel(info, props.binding, site.locale);
  const title = () => (props.mine && !props.grouped ? site.t("mine.title") : bindingName());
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
  const filterableFields = () => fields().filter((f) => audience?.filter_fields?.includes(f.key));
  const showViewToggle = () => !fields().some((field) => field.type === "image");

  return (
    <section class="flex flex-col gap-5" data-view={props.mine ? "mine" : "list"}>
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex min-w-0 flex-wrap items-center gap-3">
          <Show
            when={props.grouped}
            fallback={
              <>
                <PageTitle title={title()} />
                <h1 class="m-0 text-page font-semibold tracking-tight text-text">{title()}</h1>
              </>
            }
          >
            <h2 class="m-0 text-title font-semibold tracking-tight text-text">{title()}</h2>
          </Show>
          <Show when={status() === "ready" && result() !== null}>
            <Badge tone="neutral" class="tabular-nums">
              {site.t("record.count", { count: result()?.total ?? 0 })}
            </Badge>
          </Show>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <Show when={showViewToggle() && audience?.read_fields.length}>
            <div class="inline-flex rounded-lg border border-line bg-surface p-0.5">
              <button
                type="button"
                aria-pressed={!cards() ? "true" : "false"}
                onClick={() => setCards(false)}
                class={`inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-md border-0 px-2.5 text-meta font-medium transition-colors ${
                  !cards()
                    ? "bg-surface-white text-text shadow-card"
                    : "bg-transparent text-secondary hover:text-text"
                }`}
              >
                <Icon icon={TableIcon} size={14} />
                {site.t("record.table")}
              </button>
              <button
                type="button"
                aria-pressed={cards() ? "true" : "false"}
                onClick={() => setCards(true)}
                class={`inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-md border-0 px-2.5 text-meta font-medium transition-colors ${
                  cards()
                    ? "bg-surface-white text-text shadow-card"
                    : "bg-transparent text-secondary hover:text-text"
                }`}
              >
                <Icon icon={LayoutGrid} size={14} />
                {site.t("record.cards")}
              </button>
            </div>
          </Show>
          <Show when={info?.visitor.can_submit ?? info?.visitor.submit_fields.length}>
            <a
              href={withBase(`/records/${props.binding}/new`)}
              class="inline-flex h-[var(--rf-control-height)] items-center gap-1.5 rounded-button bg-primary px-4 text-button font-medium text-on-primary no-underline transition-opacity hover:opacity-90"
            >
              <Icon icon={Plus} size={16} />
              {site.t("record.create")}
            </a>
          </Show>
        </div>
      </div>

      <Show
        when={audience?.read_fields.length}
        fallback={<EmptyState message={site.t("mine.none")} />}
      >
        <Show when={filterableFields().length > 0}>
          <form
            class="grid grid-cols-1 gap-3 rounded-xl border border-line bg-surface-white p-4 shadow-card sm:flex sm:flex-wrap sm:items-end"
            onSubmit={(e) => {
              e.preventDefault();
              void load(1);
            }}
          >
            <For each={filterableFields()}>
              {(f) =>
                ["number", "amount", "integer", "date"].includes(f.type) ? (
                  <For each={["min", "max"] as const}>
                    {(bound) => (
                      <Input
                        class="sm:w-44"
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
                    class="sm:w-44"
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
                  <div class="sm:min-w-44">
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
                  </div>
                )
              }
            </For>
            <Button type="submit" class="sm:self-end">
              {site.t("record.filter")}
            </Button>
          </form>
        </Show>
        <RecordTable
          cards={cards()}
          binding={props.binding}
          fields={fields()}
          rows={result()?.items ?? []}
          locale={site.locale}
          empty={site.t(props.mine ? "mine.empty" : "layout.noRows")}
          status={status()}
          failedMessage={message()}
          onRetry={retry}
          onRowClick={(r) => navigate(`/records/${props.binding}/${r.id}`)}
          recordHref={(r) => routeHref(`/records/${props.binding}/${r.id}`)}
          actionLabel={site.t("record.open")}
        />
        <Show when={pages() > 1}>
          <div class="flex items-center justify-between gap-3 pt-1">
            <span class="tabular-nums text-small text-secondary">
              {site.t("op.page", { page: page(), pages: pages() })}
            </span>
            <div class="flex items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                disabled={page() <= 1}
                onClick={() => void load(page() - 1)}
              >
                {site.t("op.prev")}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={page() >= pages()}
                onClick={() => void load(page() + 1)}
              >
                {site.t("op.next")}
              </Button>
            </div>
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

/** One account destination, with independently paged, ownership-filtered records per binding. */
export function AllMineRoute() {
  const site = useSite();
  return (
    <ManifestGate>
      {(manifest) => (
        <section class="flex flex-col gap-6">
          <PageTitle title={site.t("nav.mine")} />
          <h1 class="m-0 text-page font-semibold">{site.t("nav.mine")}</h1>
          <For
            each={manifest.bindings.filter((binding) => binding.visitor.read_fields.length)}
            fallback={<p>{site.t("mine.none")}</p>}
          >
            {(binding) => <Mine binding={binding.key} manifest={manifest} mine grouped />}
          </For>
        </section>
      )}
    </ManifestGate>
  );
}
