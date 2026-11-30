import type { JSX } from "@solidjs/web";
import { Check, Minus } from "lucide";
import { createMemo, For, Loading, Match, onCleanup, Show, Switch } from "solid-js";
import { ApiError } from "../lib/api";
import { isHashRouting, withBase } from "../lib/base";
import { fieldText, object } from "../lib/fields/commerce";
import { isBlockedType } from "../lib/fields/types";
import { formatValue, isValueFormat } from "../lib/layout/format";
import { useSite } from "../lib/site/store";
import { Badge, Icon } from "./ui";

export interface FieldValueProps {
  type: string;
  value: unknown;
  locale: string;
  targetBindings?: string[];
  format?: unknown;
}

function RelationTitle(props: { item: unknown; bindings?: string[] }): JSX.Element {
  const site = useSite();
  const title = () => fieldText("relation", props.item);
  const href = createMemo(() => {
    const id = object(props.item).id;
    const bindings = props.bindings;
    if (typeof id !== "string" || !id || !bindings?.length) return undefined;
    const link = (binding: string) => {
      const path = withBase(`/records/${encodeURIComponent(binding)}/${encodeURIComponent(id)}`);
      return isHashRouting ? `#${path}` : path;
    };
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
  return (
    <Switch fallback={<span class="break-words whitespace-pre-wrap">{textOf(props)}</span>}>
      <Match when={isBlockedType(props.type)}>
        <span class="text-secondary">-</span>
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
        <span class="inline-flex flex-wrap gap-1">
          <For each={items()}>{(item) => <Badge>{fieldText("single_select", item)}</Badge>}</For>
        </span>
      </Match>
    </Switch>
  );
}

function textOf(props: FieldValueProps): string {
  const text = fieldText(props.type, props.value);
  // Amounts already carry their currency and exact, server-formatted decimal scale.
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
