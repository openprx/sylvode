import type { JSX } from "@solidjs/web";
import { Check, Minus } from "lucide";
import { createMemo, For, Loading, Match, onCleanup, Show, Switch } from "solid-js";
import { ApiError } from "../lib/api";
import { routeHref } from "../lib/base";
import { fieldText, object } from "../lib/fields/commerce";
import { parseMediaFiles } from "../lib/fields/media";
import { isBlockedType } from "../lib/fields/types";
import { paymentStatusLabel, statusBadgeTone, statusLabel } from "../lib/i18n";
import { formatValue, isValueFormat } from "../lib/layout/format";
import { useSite } from "../lib/site/store";
import { Badge, Icon } from "./ui";

export interface FieldValueProps {
  type: string;
  value: unknown;
  locale: string;
  fieldKey?: string;
  targetBindings?: string[];
  format?: unknown;
}

const STATUS_KEY_RE = /(^|_)(status|state|fulfilment|fulfillment)$/;

function isNumericField(type: string, format: unknown, value: unknown): boolean {
  if (typeof object(value).currency === "string") return true;
  const f = isValueFormat(format) ? format : type;
  return (
    f === "amount" ||
    f === "number" ||
    f === "integer" ||
    f === "percent" ||
    f === "progress" ||
    f === "date" ||
    f === "datetime"
  );
}

function RelationTitle(props: { item: unknown; bindings?: string[] }): JSX.Element {
  const site = useSite();
  const title = () => fieldText("relation", props.item);
  const href = createMemo(() => {
    const id = object(props.item).id;
    const bindings = props.bindings;
    if (typeof id !== "string" || !id || !bindings?.length) return undefined;
    const link = (binding: string) =>
      routeHref(`/records/${encodeURIComponent(binding)}/${encodeURIComponent(id)}`);
    const [first] = bindings;
    if (bindings.length === 1 && first) return link(first);
    // Multiple projections of the same form can admit different records.
    const controller = new AbortController();
    onCleanup(() => controller.abort());
    return (async () => {
      for (const binding of bindings) {
        try {
          await site.client.getRecord(binding, id, controller.signal);
          return link(binding);
        } catch (error) {
          if (!(error instanceof ApiError && (error.status === 403 || error.status === 404))) break;
        }
      }
      return undefined;
    })();
  });
  return (
    <Loading fallback={title()}>
      <Show when={href()} fallback={title()}>
        {(link) => (
          <a class="break-words text-primary underline" href={link()}>
            {title()}
          </a>
        )}
      </Show>
    </Loading>
  );
}

/** Read-only presentation shared by layout pages, lists and record details. */
export function FieldValue(props: FieldValueProps): JSX.Element {
  const site = useSite();
  const items = () => (Array.isArray(props.value) ? props.value : [props.value]);
  const statusPill = () => {
    if (typeof props.value !== "string" || !props.value.trim()) return null;
    const isStatusField =
      props.type === "single_select" ||
      props.type === "status" ||
      (props.fieldKey !== undefined && STATUS_KEY_RE.test(props.fieldKey.toLowerCase()));
    if (!isStatusField) return null;
    const tone = statusBadgeTone(props.value);
    if (!tone) return null;
    return { tone, label: statusLabel(props.value, site.locale) };
  };
  const paymentObj = () => {
    if (props.type !== "payment") return null;
    const obj = object(props.value);
    if (typeof obj.status !== "string") return null;
    return {
      status: obj.status,
      tone: statusBadgeTone(obj.status) ?? ("neutral" as const),
      amount: obj.amount ? fieldText("amount", obj.amount, site.locale) : "",
    };
  };
  const numeric = () => isNumericField(props.type, props.format, props.value);
  const isAmount = () =>
    props.type === "amount" ||
    props.format === "amount" ||
    typeof object(props.value).currency === "string";
  const isFileField = () => props.type === "file" || props.type === "attachment";
  const mediaFiles = () => (isFileField() ? parseMediaFiles(props.value) : []);
  return (
    <Switch
      fallback={
        <span
          class={`break-words whitespace-pre-wrap ${numeric() ? "tabular-nums" : ""} ${isAmount() ? "font-medium text-text" : ""}`}
        >
          {textOf(props)}
        </span>
      }
    >
      <Match when={isFileField()}>
        <Show when={mediaFiles().length > 0} fallback={<span class="text-secondary">–</span>}>
          <div class="flex flex-col gap-2">
            <For each={mediaFiles()}>
              {(item) => (
                <Switch
                  fallback={
                    <a
                      class="break-words text-primary underline"
                      href={item.url}
                      download={item.name}
                    >
                      {item.name}
                    </a>
                  }
                >
                  <Match when={item.mediaKind === "video"}>
                    <div class="flex flex-col gap-1">
                      <video
                        src={item.url}
                        controls
                        preload="metadata"
                        playsinline
                        class="max-h-72 w-full rounded-card border border-line bg-surface"
                      >
                        <track kind="captions" />
                        <a
                          class="break-words text-primary underline"
                          href={item.url}
                          download={item.name}
                        >
                          {item.name}
                        </a>
                      </video>
                      <a
                        class="self-start break-words text-meta text-primary underline"
                        href={item.url}
                        download={item.name}
                      >
                        {item.name}
                      </a>
                    </div>
                  </Match>
                  <Match when={item.mediaKind === "audio"}>
                    <div class="flex flex-col gap-1">
                      <audio src={item.url} controls preload="metadata" class="w-full">
                        <track kind="captions" />
                        <a
                          class="break-words text-primary underline"
                          href={item.url}
                          download={item.name}
                        >
                          {item.name}
                        </a>
                      </audio>
                      <a
                        class="self-start break-words text-meta text-primary underline"
                        href={item.url}
                        download={item.name}
                      >
                        {item.name}
                      </a>
                    </div>
                  </Match>
                </Switch>
              )}
            </For>
          </div>
        </Show>
      </Match>
      <Match when={isBlockedType(props.type)}>
        <span class="text-secondary">–</span>
      </Match>
      <Match when={paymentObj()}>
        {(payment) => (
          <span class="inline-flex flex-wrap items-center gap-2">
            <Badge tone={payment().tone}>{paymentStatusLabel(payment().status, site.locale)}</Badge>
            <Show when={payment().amount}>
              <span class="tabular-nums font-medium text-text">{payment().amount}</span>
            </Show>
          </span>
        )}
      </Match>
      <Match when={statusPill()}>
        {(pill) => <Badge tone={pill().tone}>{pill().label}</Badge>}
      </Match>
      <Match when={props.type === "relation"}>
        <For each={items()}>
          {(item, index) => (
            <>
              {index() > 0 ? ", " : ""}
              <RelationTitle item={item} bindings={props.targetBindings} />
            </>
          )}
        </For>
      </Match>
      <Match when={props.type === "boolean"}>
        <Show when={typeof props.value === "boolean"}>
          <span class="inline-flex items-center">
            <Icon icon={props.value === true ? Check : Minus} />
            <span class="sr-only">{site.t(props.value === true ? "common.yes" : "common.no")}</span>
          </span>
        </Show>
      </Match>
      <Match when={props.type === "multi_select" && Array.isArray(props.value)}>
        <span class="inline-flex flex-wrap gap-1.5">
          <For each={items()}>
            {(item) => {
              const raw = fieldText("single_select", item);
              const tone = statusBadgeTone(raw);
              return (
                <Badge tone={tone ?? "neutral"}>{tone ? statusLabel(raw, site.locale) : raw}</Badge>
              );
            }}
          </For>
        </span>
      </Match>
    </Switch>
  );
}

function textOf(props: FieldValueProps): string {
  const text = fieldText(props.type, props.value, props.locale);
  // Amounts carry their currency and are formatted with native ISO-4217 decimal precision.
  if (typeof object(props.value).currency === "string") return text;
  const format = isValueFormat(props.format) ? props.format : props.type;
  switch (format) {
    case "integer":
    case "number":
      return formatValue(text, "number", props.locale);
    case "progress":
    case "percent":
      return formatValue(text, "percent", props.locale);
    case "date":
    case "datetime":
      return formatValue(text, format, props.locale);
    case "amount":
      return props.format === "amount" ? formatValue(text, "amount", props.locale) : text;
    case "rating":
      return text === "" ? "" : `${text} / 5`;
    default:
      return text;
  }
}
