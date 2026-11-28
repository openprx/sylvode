import type { JSX } from "@solidjs/web";
import { For, Match, Show, Switch } from "solid-js";
import { isBlockedType } from "../lib/fields/types";
import { useSite } from "../lib/site/store";
import type { SiteField, SiteRecord } from "../lib/site/types";
import { FieldValue } from "./field-value";
import { ListFailed, ListSkeleton, type ListStatus } from "./list-state";
import { Table, TBody, TD, TH, THead, TR } from "./ui";

export interface RecordTableProps {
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
  onSort?: (field: string) => void;
  /** One action per row: a single "Edit" button in the last column; a click on the row does the same. */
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
        <p class="text-secondary m-0" data-list-state="empty">
          {props.empty}
        </p>
      </Match>
      <Match when={true}>
        <Table>
          <THead>
            <tr>
              <For each={shown()}>
                {(field) => (
                  <TH>
                    <Show when={props.onSort} fallback={field.label}>
                      <button
                        type="button"
                        class="bg-transparent border-0 p-0 font-medium text-secondary cursor-pointer hover:text-text"
                        onClick={() => props.onSort?.(field.key)}
                      >
                        {field.label}
                        {props.sort === field.key
                          ? " ▲"
                          : props.sort === `-${field.key}`
                            ? " ▼"
                            : ""}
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
                        class="cursor-pointer rounded-button border border-line-strong bg-transparent px-3 py-1 text-text hover:bg-hover"
                        data-record-id={row.id}
                        aria-label={site.t("op.editRecord", { name: recordName(row, shown()) })}
                      >
                        {site.t("op.edit")}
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
