import type { JSX } from "@solidjs/web";
import { ArrowDown, ArrowUp } from "lucide";
import { For, Match, Show, Switch } from "solid-js";
import { isBlockedType } from "../lib/fields/types";
import { createMedia } from "../lib/media";
import { useSite } from "../lib/site/store";
import { firstThumbnail } from "../lib/site/thumbnail";
import type { SiteField, SiteRecord } from "../lib/site/types";
import { FieldValue } from "./field-value";
import { EmptyState, ListFailed, ListSkeleton, type ListStatus } from "./list-state";
import { RecordCards } from "./record-cards";
import { FieldLabel, Icon, type SortDirection, Table, TBody, TD, TH, THead, TR } from "./ui";

export interface RecordTableProps {
  binding: string;
  cards?: boolean;
  fields: SiteField[];
  rows: SiteRecord[];
  locale: string;
  empty: string;
  /** `loading` and `failed` never show the empty message; only `ready` with no rows does. */
  status: ListStatus;
  /** Message of the failed state; a generic one when omitted. */
  failedMessage?: string | undefined;
  onRetry?: () => void;
  /** Click on a header sorts by that field (`field`, then `-field`); omitted for a plain list. */
  sort?: string | undefined;
  /** Fields the server allows sorting on; when provided, only these columns render sort controls. */
  sortFields?: string[] | undefined;
  onSort?: (field: string) => void;
  /** One action per row: a single "Edit" button in the last column; a click on the row does the same. */
  actionLabel?: string;
  recordHref?: (record: SiteRecord) => string;
  onRowClick?: (record: SiteRecord) => void;
}

/** What names a record to assistive technology: its title, else the first non-empty shown value. */
function recordName(row: SiteRecord, fields: SiteField[]): string {
  if (row.title) return row.title;
  for (const field of fields) {
    const value = row.values[field.key];
    if (typeof value === "string" && value) return value;
  }
  return row.id;
}

/** A plain list of binding records; blocked field types are never shown. */
export function RecordTable(props: RecordTableProps): JSX.Element {
  const site = useSite();
  const shown = () => props.fields.filter((field) => !isBlockedType(field.type));
  const images = () => shown().filter((field) => field.type === "image");
  const details = () => shown().filter((field) => field.type !== "image");
  /** Below `sm` a record is a stacked row with labeled fields, not a cramped table row. */
  const narrow = createMedia("(max-width: 639px)");
  const canSort = (key: string): boolean =>
    Boolean(props.onSort) && (!props.sortFields || props.sortFields.includes(key));
  const sortableDetails = () => details().filter((field) => canSort(field.key));
  const sortOf = (key: string): SortDirection =>
    props.sort === key ? "ascending" : props.sort === `-${key}` ? "descending" : "none";
  return (
    <Switch>
      <Match when={props.status === "loading"}>
        <ListSkeleton columns={shown().length} />
      </Match>
      <Match when={props.status === "failed"}>
        <ListFailed
          {...(props.failedMessage ? { message: props.failedMessage } : {})}
          {...(props.onRetry ? { onRetry: props.onRetry } : {})}
        />
      </Match>
      <Match when={props.rows.length === 0}>
        <EmptyState message={props.empty} />
      </Match>
      <Match when={images().length || props.cards || narrow()}>
        <Show when={props.onSort && images().length && sortableDetails().length > 0}>
          <div class="flex flex-wrap items-center gap-2 text-small">
            <span class="font-medium text-secondary">{site.t("op.sort")}</span>
            <For each={sortableDetails()}>
              {(field) => {
                const dir = () => sortOf(field.key);
                return (
                  <button
                    type="button"
                    class={`inline-flex cursor-pointer items-center gap-1 rounded-full border px-3 py-1 text-meta font-medium transition-colors ${
                      dir() !== "none"
                        ? "border-primary bg-primary text-on-primary"
                        : "border-line bg-surface-white text-secondary hover:border-line-strong hover:text-text"
                    }`}
                    onClick={() => props.onSort?.(field.key)}
                  >
                    {field.label}
                    <Show when={dir() !== "none"}>
                      <span>{dir() === "ascending" ? "↑" : "↓"}</span>
                    </Show>
                  </button>
                );
              }}
            </For>
          </div>
        </Show>
        <RecordCards
          grid={!!images().length || !!props.cards}
          rows={props.rows}
          id={(row) => row.id}
          preview={
            images().length
              ? (row) => firstThumbnail(site.client, props.binding, images(), row)
              : undefined
          }
        >
          {(row) => (
            <>
              <h3 class="m-0 break-words text-subheading font-semibold leading-snug text-text">
                <Show when={props.recordHref} fallback={recordName(row, details())}>
                  {(href) => (
                    <a
                      class="text-text no-underline hover:underline after:absolute after:inset-0"
                      href={href()(row)}
                    >
                      {recordName(row, details())}
                    </a>
                  )}
                </Show>
              </h3>
              <dl class="m-0 flex flex-col gap-1.5 text-small">
                <For
                  each={details().filter(
                    (field) => row.values[field.key] !== recordName(row, details()),
                  )}
                >
                  {(field) => (
                    <div class="flex items-baseline justify-between gap-3">
                      <dt class="shrink-0 text-secondary">
                        <FieldLabel>{field.label}</FieldLabel>
                      </dt>
                      <dd class="m-0 min-w-0 break-words text-right text-text [&_a]:relative">
                        <FieldValue
                          type={field.type}
                          fieldKey={field.key}
                          targetBindings={field.target_bindings}
                          value={row.values[field.key]}
                          locale={props.locale}
                        />
                      </dd>
                    </div>
                  )}
                </For>
              </dl>
              <Show when={props.onRowClick && !props.recordHref}>
                <button
                  type="button"
                  class="mt-auto h-[var(--rf-control-height-sm)] w-fit cursor-pointer rounded-button border border-line-strong bg-transparent px-3 text-small font-medium text-text hover:bg-hover"
                  aria-label={
                    props.actionLabel
                      ? `${props.actionLabel} ${recordName(row, details())}`
                      : site.t("op.editRecord", { name: recordName(row, details()) })
                  }
                  onClick={() => props.onRowClick?.(row)}
                >
                  {props.actionLabel ?? site.t("op.edit")}
                </button>
              </Show>
            </>
          )}
        </RecordCards>
      </Match>
      <Match when={true}>
        <Table>
          <THead>
            <tr>
              <For each={shown()}>
                {(field) => (
                  <TH {...(canSort(field.key) ? { sort: sortOf(field.key) } : {})}>
                    <Show when={canSort(field.key)} fallback={field.label}>
                      <button
                        type="button"
                        class="inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 font-medium text-secondary hover:text-text"
                        onClick={() => props.onSort?.(field.key)}
                      >
                        {field.label}
                        <Show when={sortOf(field.key) !== "none"}>
                          <Icon icon={sortOf(field.key) === "ascending" ? ArrowUp : ArrowDown} />
                        </Show>
                      </button>
                    </Show>
                  </TH>
                )}
              </For>
              <Show when={props.onRowClick}>
                <TH>
                  <span class="sr-only">{site.t("op.actions")}</span>
                </TH>
              </Show>
            </tr>
          </THead>
          <TBody>
            <For each={props.rows}>
              {(row) => (
                <TR onClick={props.onRowClick ? () => props.onRowClick?.(row) : undefined}>
                  <For each={shown()}>
                    {(field) => (
                      <TD>
                        <FieldValue
                          type={field.type}
                          fieldKey={field.key}
                          targetBindings={field.target_bindings}
                          value={row.values[field.key]}
                          locale={props.locale}
                        />
                      </TD>
                    )}
                  </For>
                  <Show when={props.onRowClick}>
                    <TD class="text-right">
                      {/* The only tab stop of the row; its click bubbles to the row handler. */}
                      <button
                        type="button"
                        class="h-[var(--rf-control-height-sm)] cursor-pointer rounded-button border border-line-strong bg-transparent px-3 text-text hover:bg-hover"
                        data-record-id={row.id}
                        aria-label={
                          props.actionLabel
                            ? `${props.actionLabel} ${recordName(row, details())}`
                            : site.t("op.editRecord", { name: recordName(row, details()) })
                        }
                      >
                        {props.actionLabel ?? site.t("op.edit")}
                      </button>
                    </TD>
                  </Show>
                </TR>
              )}
            </For>
          </TBody>
        </Table>
      </Match>
    </Switch>
  );
}
