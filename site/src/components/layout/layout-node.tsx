import { Tabs } from "@kobalte/core/tabs";
import type { JSX } from "@solidjs/web";
import {
  createContext,
  createMemo,
  createSignal,
  Errored,
  For,
  Loading,
  lazy,
  Match,
  Show,
  Switch,
  useContext,
} from "solid-js";
import { routeHref, useAppNavigate, withBase } from "../../lib/base";
import { statusBadgeTone, statusLabel } from "../../lib/i18n";
import { formatValue } from "../../lib/layout/format";
import { renderMarkdown } from "../../lib/layout/markdown";
import { dataSource, displayValue, resolveText, resolveValue } from "../../lib/layout/refs";
import type { QueryPreview } from "../../lib/layout/runtime";
import type { LayoutNode as NodeSpec } from "../../lib/layout/types";
import { evaluateWhen } from "../../lib/layout/when";
import { useSite } from "../../lib/site/store";
import type { SiteField } from "../../lib/site/types";
import { FieldValue } from "../field-value";
import { EmptyState, ListFailed, ListSkeleton } from "../list-state";
import { RecordCards } from "../record-cards";
import { Button, FieldLabel, Table, TBody, TD, TH, THead, TR } from "../ui";
import { useRuntime } from "./context";

/** The form pulls in field validation and the CEL engine; pages without a form never fetch them. */
const LayoutForm = lazy(() =>
  import("./layout-form").then((module) => ({ default: module.LayoutForm })),
);

let buttonCounter = 0;

const GAP: Record<string, string> = {
  none: "gap-0",
  xs: "gap-1",
  sm: "gap-2",
  md: "gap-3",
  lg: "gap-4",
};
const ALIGN: Record<string, string> = {
  start: "items-start",
  center: "items-center",
  end: "items-end",
  stretch: "items-stretch",
};
/**
 * Grid breakpoints follow the grid's own width (container queries), not the viewport, so a grid in
 * a narrow card collapses like a grid on a phone: one column, two from `@xl`, the full count from `@3xl`.
 */
const COLUMNS: Record<number, string> = {
  1: "grid-cols-1",
  2: "grid-cols-1 @xl:grid-cols-2",
  3: "grid-cols-1 @xl:grid-cols-2 @3xl:grid-cols-3",
  4: "grid-cols-1 @xl:grid-cols-2 @3xl:grid-cols-4",
};
/** Static class names so Tailwind sees them; the 2-column breakpoint clamps a wider span to 2. */
const COL_SPAN: Record<number, string> = {
  2: "@xl:col-span-2",
  3: "@xl:col-span-2 @3xl:col-span-3",
  4: "@xl:col-span-2 @3xl:col-span-4",
};
const TEXT_STYLE: Record<string, string> = {
  body: "text-body leading-relaxed text-text max-w-prose",
  muted: "text-body leading-relaxed text-secondary max-w-prose",
  heading: "text-title font-semibold leading-snug text-text text-balance",
  page: "text-page font-semibold leading-snug text-text text-balance",
  display: "text-display font-semibold tracking-tight text-text text-balance",
  caption: "text-small text-secondary",
};
const TONE_CLASS: Record<string, string> = {
  neutral: "bg-surface text-text border border-line",
  info: "bg-info-bg text-info border border-info/20",
  success: "bg-success-bg text-success border border-success/20",
  warning: "bg-warning-bg text-warning border border-warning/20",
  danger: "bg-danger-bg text-danger border border-danger/20",
};
const BUTTON_VARIANT = new Set(["primary", "secondary", "danger", "ghost"]);

/** Nesting depth of cards: a top-level card title is an `h2` (the page `h1` is the layout title). */
const CardDepth = createContext<number>(0);

/** Last-resort column header: the field key as words (`created_at` -> `Created at`). */
function humanize(key: string): string {
  const words = key.replaceAll("_", " ").trim();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** Developer-facing placeholders are for operators and previews, never for a public visitor. */
function showDiagnostics(role: string): boolean {
  return role !== "site_visitor";
}

/** Stable tab id: the author's key, else the position (also used to keep keys unique). */
function tabKey(tab: { key?: string } | undefined, index: number): string {
  return `${tab?.key ?? "tab"}-${index}`;
}

/** Whether a node or any descendant is a form (its draft must survive being hidden). */
function holdsForm(node: NodeSpec): boolean {
  return node.type === "form" || (node.children ?? []).some(holdsForm);
}

export const KNOWN_TYPES = new Set([
  "stack",
  "grid",
  "card",
  "tabs",
  "text",
  "markdown",
  "stat",
  "badge",
  "table",
  "field-display",
  "form",
  "button",
]);

/** Grid children: a child with `col_span` above 1 sits in a wrapper that spans that many columns. */
function GridChildren(props: { nodes: NodeSpec[] | undefined }): JSX.Element {
  return (
    <For each={props.nodes ?? []}>
      {(child) => {
        const span = COL_SPAN[Number(child.col_span)];
        return span ? (
          <div class={`min-w-0 empty:hidden ${span}`} data-layout-span={child.col_span}>
            <LayoutNode node={child} />
          </div>
        ) : (
          <LayoutNode node={child} />
        );
      }}
    </For>
  );
}

function Children(props: { nodes: NodeSpec[] | undefined }): JSX.Element {
  return <For each={props.nodes ?? []}>{(child) => <LayoutNode node={child} />}</For>;
}

/** Group authored links to binding lists within their stack. Conditional actions stay in place. */
function StackChildren(props: { nodes: NodeSpec[] | undefined }): JSX.Element {
  const runtime = useRuntime();
  const site = useSite();
  const links = createMemo(() => {
    const targets = new Map<NodeSpec, string>();
    for (const node of props.nodes ?? []) {
      const action = node.on_click && runtime.spec.actions?.[node.on_click];
      if (node.type !== "button" || node.when || !action || action.kind !== "navigate") continue;
      const route = action.to.route;
      if (
        typeof route === "string" &&
        site.manifest()?.bindings.some((binding) => route === `/records/${binding.key}`)
      ) {
        targets.set(node, route);
      }
    }
    return targets;
  });
  return (
    <>
      <Show when={links().size}>
        <nav
          aria-label={site.t("nav.browse")}
          class="flex flex-wrap items-baseline gap-x-5 gap-y-1 border-y border-line py-2 text-button"
        >
          <span class="font-medium text-secondary">{site.t("nav.browse")}</span>
          <For each={[...links()]}>
            {([node, route]) => (
              <a
                class="py-1 font-semibold text-text underline decoration-line-strong underline-offset-4 hover:decoration-primary"
                href={routeHref(route)}
              >
                {resolveText(node.props?.label, runtime.scope(), runtime.locale)}
              </a>
            )}
          </For>
        </nav>
      </Show>
      <Children nodes={props.nodes?.filter((node) => !links().has(node))} />
    </>
  );
}

/** One node with its own error boundary: a failing node never takes the page down. */
export function LayoutNode(props: { node: NodeSpec }): JSX.Element {
  const site = useSite();
  const runtime = useRuntime();
  return (
    <Errored
      fallback={
        <Show when={showDiagnostics(runtime.viewer.role)}>
          <div
            class="rounded-input border border-dashed border-line px-3 py-2 text-meta text-secondary"
            data-layout-error={props.node.type}
          >
            {site.t("layout.nodeError")}
          </div>
        </Show>
      }
    >
      <NodeView node={props.node} />
    </Errored>
  );
}

function NodeView(props: { node: NodeSpec }): JSX.Element {
  const runtime = useRuntime();
  const site = useSite();
  const node = props.node;
  const cfg = node.props ?? {};
  const text = (value: unknown) => resolveText(value, runtime.scope(), runtime.locale);
  const value = (raw: unknown) => resolveValue(raw, runtime.scope());
  const loc = runtime.locale;
  const gap = GAP[String(cfg.gap)] ?? GAP.md ?? "";
  const depth = useContext(CardDepth);
  const navigate = useAppNavigate();
  const [collapsed, setCollapsed] = createSignal(false);
  const [activeTab, setActiveTab] = createSignal<string | null>(null);

  const tabs = () =>
    Array.isArray(cfg.tabs) ? (cfg.tabs as { key?: string; label?: unknown }[]) : [];
  /** The selected tab key; the first tab until the visitor picks another. */
  const activeTabKey = () => activeTab() ?? (tabs()[0] ? tabKey(tabs()[0], 0) : "");
  const rows = () => {
    const resolved = value(cfg.rows);
    return Array.isArray(resolved) ? (resolved as Record<string, unknown>[]) : [];
  };
  const columns = () =>
    Array.isArray(cfg.columns)
      ? (cfg.columns as { field: string; label?: unknown; format?: unknown }[]).slice(0, 12)
      : [];
  const cell = (row: Record<string, unknown>, field: string): unknown => {
    const values = row.values;
    if (values && typeof values === "object" && field in (values as object)) {
      return (values as Record<string, unknown>)[field];
    }
    return row[field];
  };
  const badgeTone = () => {
    const shown = displayValue(value(cfg.value));
    const tone = cfg.tone;
    const picked =
      tone && typeof tone === "object" && "map" in tone
        ? (tone as { map: Record<string, string> }).map[shown]
        : tone;
    if (typeof picked === "string" && picked in TONE_CLASS) return picked;
    return statusBadgeTone(shown) ?? "neutral";
  };
  const badgeText = () => {
    const shown = displayValue(value(cfg.value));
    return statusBadgeTone(shown) ? statusLabel(shown, site.locale) : shown;
  };
  const fieldRecord = () => value(cfg.record) as Record<string, unknown> | undefined;
  const fieldKey = typeof cfg.field === "string" ? cfg.field : "";
  const sourceField = (source: unknown, key: string) =>
    (source as { fields?: SiteField[] } | undefined)?.fields?.find((field) => field.key === key);
  const recordField = () => sourceField(fieldRecord(), fieldKey);
  /** Where a node's data stands: its own source is loading, failed, or its value is usable. */
  const sourceState = (raw: unknown): "loading" | "failed" | "ready" => {
    const name = dataSource(raw);
    if (name === null) return "ready";
    if (runtime.loading()) return "loading";
    return name in runtime.errors() ? "failed" : "ready";
  };
  const retry = () => void runtime.retry();
  const sourceFailure = (raw: unknown): JSX.Element => {
    const name = dataSource(raw);
    const queryNotAllowed = () =>
      name !== null && runtime.errors()[name] === "field_not_filterable";
    return (
      <ListFailed
        message={site.t(queryNotAllowed() ? "layout.queryNotAllowed" : "layout.sourceError")}
        onRetry={queryNotAllowed() ? undefined : retry}
      />
    );
  };
  const columnField = (key: string) => sourceField(runtime.data()[dataSource(cfg.rows) ?? ""], key);
  const columnLabel = (column: { field: string; label?: unknown }) =>
    column.label
      ? text(column.label)
      : (columnField(column.field)?.label ?? humanize(column.field));
  const queryPreview = () => {
    const name = dataSource(cfg.rows);
    if (!name || cfg.rows !== `$data.${name}.items`) return undefined;
    return (runtime.data()[name] as { preview?: QueryPreview } | undefined)?.preview;
  };
  const textColumns = () =>
    columns().filter((column) => !queryPreview()?.imageKeys.includes(column.field));
  const columnValue = (
    row: Record<string, unknown>,
    column: ReturnType<typeof columns>[number],
  ) => (
    <FieldValue
      type={columnField(column.field)?.type ?? "text"}
      fieldKey={column.field}
      targetBindings={columnField(column.field)?.target_bindings}
      value={cell(row, column.field)}
      format={column.format}
      locale={loc}
    />
  );
  const buttonId = `lb${++buttonCounter}`;
  const unavailable = () => runtime.unavailable(node.on_click);
  const running = () =>
    node.on_click ? runtime.actions()[node.on_click]?.status === "running" : false;
  const rowClick = typeof cfg.row_click === "string" ? cfg.row_click : null;

  return (
    <Show when={evaluateWhen(node.when, runtime.scope())}>
      <Switch
        fallback={
          <Show when={showDiagnostics(runtime.viewer.role)}>
            <div
              class="rounded-input border border-dashed border-line px-3 py-2 text-meta text-secondary"
              data-layout-placeholder={node.type}
            >
              {site.t("layout.unknownNode", { type: node.type })}
            </div>
          </Show>
        }
      >
        <Match when={node.type === "stack"}>
          <div
            class={`flex min-w-0 ${cfg.direction === "horizontal" ? "flex-row flex-wrap" : "flex-col"} ${gap} ${ALIGN[String(cfg.align)] ?? ""}`}
            data-layout-node="stack"
          >
            <StackChildren nodes={node.children} />
          </div>
        </Match>
        <Match when={node.type === "grid"}>
          <div class="min-w-0 @container">
            <div
              class={`grid min-w-0 ${COLUMNS[Number(cfg.columns)] ?? COLUMNS[2]} ${gap}`}
              data-layout-node="grid"
            >
              <GridChildren nodes={node.children} />
            </div>
          </div>
        </Match>
        <Match when={node.type === "card"}>
          <section
            class="rounded-xl border border-line bg-surface-white p-5 shadow-card"
            data-layout-node="card"
          >
            <Show when={cfg.title || cfg.subtitle}>
              <header class="mb-3 flex items-start justify-between gap-2">
                <div class="min-w-0">
                  <Show when={cfg.title}>
                    <Show
                      when={depth === 0}
                      fallback={
                        <h3 class="m-0 break-words text-subheading font-semibold text-text">
                          {text(cfg.title)}
                        </h3>
                      }
                    >
                      <h2 class="m-0 break-words text-subheading font-semibold text-text">
                        {text(cfg.title)}
                      </h2>
                    </Show>
                  </Show>
                  <Show when={cfg.subtitle}>
                    <p class="m-0 text-small text-secondary">{text(cfg.subtitle)}</p>
                  </Show>
                </div>
                <Show when={cfg.collapsible === true}>
                  <button
                    type="button"
                    class="text-small text-secondary hover:text-text cursor-pointer bg-transparent border-0 pointer-coarse:min-h-[44px]"
                    aria-expanded={collapsed() ? "false" : "true"}
                    onClick={() => setCollapsed((current) => !current)}
                  >
                    {collapsed() ? site.t("layout.expand") : site.t("layout.collapse")}
                  </button>
                </Show>
              </header>
            </Show>
            <Show when={!collapsed()}>
              <CardDepth value={depth + 1}>
                <div class="flex min-w-0 flex-col gap-3">
                  <Children nodes={node.children} />
                </div>
              </CardDepth>
            </Show>
          </section>
        </Match>
        <Match when={node.type === "tabs"}>
          <Tabs
            class="min-w-0"
            data-layout-node="tabs"
            value={activeTabKey()}
            onChange={(next: string) => setActiveTab(() => next)}
          >
            <Tabs.List class="mb-3 flex gap-1 overflow-x-auto border-b border-line">
              <For each={tabs()}>
                {(tab, index) => (
                  <Tabs.Trigger
                    value={tabKey(tab, index())}
                    class="min-h-9 cursor-pointer border-0 border-b-2 border-transparent bg-transparent px-3 py-2 text-body text-secondary hover:text-text data-[selected]:border-primary data-[selected]:font-medium data-[selected]:text-text pointer-coarse:min-h-[44px]"
                  >
                    {text(tab.label) || tab.key}
                  </Tabs.Trigger>
                )}
              </For>
            </Tabs.List>
            <For each={tabs()}>
              {(tab, index) => (
                <Show when={node.children?.[index()]}>
                  {(child) => (
                    // A panel that holds a form stays mounted while hidden, so a draft survives a tab switch.
                    <Tabs.Content
                      value={tabKey(tab, index())}
                      forceMount={holdsForm(child())}
                      hidden={activeTabKey() !== tabKey(tab, index())}
                    >
                      <LayoutNode node={child()} />
                    </Tabs.Content>
                  )}
                </Show>
              )}
            </For>
          </Tabs>
        </Match>
        <Match when={node.type === "text"}>
          <p
            class={`m-0 min-w-0 break-words ${TEXT_STYLE[String(cfg.style)] ?? TEXT_STYLE.body}`}
            data-layout-node="text"
          >
            {text(cfg.value)}
          </p>
        </Match>
        <Match when={node.type === "markdown"}>
          <div
            class="min-w-0 break-words text-text sv-markdown"
            data-layout-node="markdown"
            innerHTML={renderMarkdown(text(cfg.value), site.t("md.newTab"), withBase)}
            ref={(element) => {
              // Delegated on the container: keyboard activation of a link also fires `click`.
              element.addEventListener("click", (event) => {
                const link = (event.target as Element).closest("a[data-app-route]");
                const route = link?.getAttribute("data-app-route");
                if (!route || event.defaultPrevented || event.button !== 0) return;
                if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
                event.preventDefault();
                navigate(route);
              });
            }}
          />
        </Match>
        <Match when={node.type === "stat"}>
          <div class="flex flex-col gap-1" data-layout-node="stat">
            <span class="text-small font-medium text-secondary">{text(cfg.label)}</span>
            <Show
              when={sourceState(cfg.value) === "ready"}
              fallback={
                <Show
                  when={sourceState(cfg.value) === "loading"}
                  fallback={
                    <span class="flex flex-col items-start gap-1">
                      <span class="text-page font-semibold text-secondary" aria-hidden="true">
                        –
                      </span>
                      {sourceFailure(cfg.value)}
                    </span>
                  }
                >
                  <span
                    class="h-8 w-20 rounded-md site-skeleton"
                    role="status"
                    aria-label={site.t("app.loading")}
                  />
                </Show>
              }
            >
              <span class="tabular-nums text-page font-semibold tracking-tight text-text">
                {formatValue(value(cfg.value), cfg.format, loc)}
              </span>
            </Show>
            <Show when={cfg.trend !== undefined && sourceState(cfg.value) === "ready"}>
              <span class="tabular-nums text-small text-secondary">
                {displayValue(value(cfg.trend))}
              </span>
            </Show>
          </div>
        </Match>
        <Match when={node.type === "badge"}>
          <span
            class={`inline-flex w-fit items-center rounded-full px-2.5 py-0.5 text-meta font-medium leading-tight ${TONE_CLASS[badgeTone()]}`}
            data-layout-node="badge"
          >
            {badgeText()}
          </span>
        </Match>
        <Match when={node.type === "table"}>
          <div class="min-w-0" data-layout-node="table">
            <Show
              when={sourceState(cfg.rows) === "ready"}
              fallback={
                <Show when={sourceState(cfg.rows) === "loading"} fallback={sourceFailure(cfg.rows)}>
                  <ListSkeleton columns={columns().length} rows={3} />
                </Show>
              }
            >
              <Show
                when={rows().length > 0}
                fallback={
                  <EmptyState message={cfg.empty ? text(cfg.empty) : site.t("layout.noRows")} />
                }
              >
                <Show
                  when={queryPreview()}
                  fallback={
                    <Table density={cfg.density === "compact" ? "compact" : "comfortable"}>
                      <THead>
                        <tr>
                          <For each={columns()}>{(column) => <TH>{columnLabel(column)}</TH>}</For>
                          <Show when={rowClick}>
                            <TH>
                              <span class="sr-only">{site.t("op.actions")}</span>
                            </TH>
                          </Show>
                        </tr>
                      </THead>
                      <TBody>
                        <For each={rows()}>
                          {(row) => (
                            <TR
                              tabIndex={rowClick ? 0 : undefined}
                              onClick={
                                rowClick ? () => void runtime.run(rowClick, { row }) : undefined
                              }
                            >
                              <For each={columns()}>
                                {(column) => (
                                  <TD>
                                    <span class="layout-cell-label" aria-hidden="true">
                                      {columnLabel(column)}
                                    </span>
                                    {columnValue(row, column)}
                                  </TD>
                                )}
                              </For>
                              <Show when={rowClick}>
                                <TD>
                                  <button
                                    type="button"
                                    class="cursor-pointer border-0 bg-transparent p-0 text-primary underline"
                                  >
                                    {site.t("record.open")}
                                  </button>
                                </TD>
                              </Show>
                            </TR>
                          )}
                        </For>
                      </TBody>
                    </Table>
                  }
                >
                  {(preview) => (
                    <RecordCards
                      grid
                      rows={rows()}
                      id={(row) => String(row.id)}
                      preview={(row) => preview().thumbnails[String(row.id)]}
                    >
                      {(row) => {
                        const titleColumn = createMemo(() =>
                          textColumns().find(
                            (column) =>
                              columnField(column.field)?.type === "text" && cell(row, column.field),
                          ),
                        );
                        const title = () => {
                          const column = titleColumn();
                          return column
                            ? columnValue(row, column)
                            : String(row.title || site.t("record.open"));
                        };
                        return (
                          <>
                            <h3 class="m-0 break-words text-subheading font-semibold leading-snug">
                              <Show
                                when={rowClick}
                                fallback={
                                  <a
                                    class="hover:underline after:absolute after:inset-0"
                                    href={routeHref(
                                      `/records/${preview().binding}/${encodeURIComponent(String(row.id))}`,
                                    )}
                                  >
                                    {title()}
                                  </a>
                                }
                              >
                                {(action) => (
                                  <button
                                    type="button"
                                    class="cursor-pointer text-left hover:underline after:absolute after:inset-0"
                                    onClick={() => void runtime.run(action(), { row })}
                                  >
                                    {title()}
                                  </button>
                                )}
                              </Show>
                            </h3>
                            <dl class="m-0 grid gap-1 text-small">
                              <For
                                each={textColumns().filter((column) => column !== titleColumn())}
                              >
                                {(column) => (
                                  <div class="flex items-baseline justify-between gap-3">
                                    <dt class="text-secondary">{columnLabel(column)}</dt>
                                    <dd class="m-0 min-w-0 break-words text-right tabular [&_a]:relative">
                                      {columnValue(row, column)}
                                    </dd>
                                  </div>
                                )}
                              </For>
                            </dl>
                          </>
                        );
                      }}
                    </RecordCards>
                  )}
                </Show>
              </Show>
            </Show>
          </div>
        </Match>
        <Match when={node.type === "field-display"}>
          <div class="min-w-0 text-body" data-layout-node="field-display">
            <Show when={cfg.label !== false && sourceState(cfg.record) === "ready"}>
              <FieldLabel>{recordField()?.label ?? humanize(fieldKey)}</FieldLabel>
            </Show>
            <Show
              when={sourceState(cfg.record) === "ready"}
              fallback={
                <Show
                  when={sourceState(cfg.record) === "loading"}
                  fallback={sourceFailure(cfg.record)}
                >
                  <div
                    class="mt-1 h-4 w-32 rounded-chip bg-hover motion-safe:animate-pulse"
                    role="status"
                    aria-label={site.t("app.loading")}
                  />
                </Show>
              }
            >
              <div class="tabular break-words text-text">
                <FieldValue
                  type={recordField()?.type ?? "text"}
                  fieldKey={fieldKey}
                  targetBindings={recordField()?.target_bindings}
                  value={(fieldRecord()?.values as Record<string, unknown> | undefined)?.[fieldKey]}
                  locale={loc}
                />
              </div>
            </Show>
          </div>
        </Match>
        <Match when={node.type === "form"}>
          <Loading fallback={<ListSkeleton columns={2} rows={2} />}>
            <LayoutForm props={cfg} />
          </Loading>
        </Match>
        <Match when={node.type === "button"}>
          <span class="inline-flex flex-col items-start gap-1" data-layout-node="button">
            <Button
              variant={
                typeof cfg.variant === "string" && BUTTON_VARIANT.has(cfg.variant)
                  ? (cfg.variant as "primary" | "secondary" | "danger" | "ghost")
                  : "secondary"
              }
              disabled={unavailable() !== null}
              busy={running()}
              aria-describedby={unavailable() !== null ? `${buttonId}-reason` : undefined}
              onClick={() => node.on_click && void runtime.run(node.on_click)}
            >
              {text(cfg.label)}
            </Button>
            <Show when={unavailable() !== null}>
              <span id={`${buttonId}-reason`} class="text-meta text-secondary">
                {site.t("layout.notAvailable")}
              </span>
            </Show>
          </span>
        </Match>
      </Switch>
    </Show>
  );
}
