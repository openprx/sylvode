import type { JSX } from "@solidjs/web";
import { Check, Minus } from "lucide";
import { Show } from "solid-js";
import { fieldText, scalar } from "../lib/fields/commerce";
import { isBlockedType } from "../lib/fields/types";
import { formatValue } from "../lib/layout/format";
import { displayValue } from "../lib/layout/refs";
import { useSite } from "../lib/site/store";
import { Badge, Icon } from "./ui";

export interface FieldValueProps {
  type: string;
  value: unknown;
  locale: string;
}

/** Read-only presentation of one value by field type. Always text, never HTML. */
export function FieldValue(props: FieldValueProps): JSX.Element {
  const site = useSite();
  return (
    <Show when={!isBlockedType(props.type)} fallback={<span class="text-secondary">-</span>}>
      <Show
        when={props.type !== "boolean"}
        fallback={
          <Show when={typeof props.value === "boolean"}>
            <span class="inline-flex items-center">
              <Icon icon={props.value === true ? Check : Minus} />
              <span class="sr-only">
                {site.t(props.value === true ? "common.yes" : "common.no")}
              </span>
            </span>
          </Show>
        }
      >
        <Show
          when={props.type !== "multi_select" || !Array.isArray(props.value)}
          fallback={
            <span class="inline-flex flex-wrap gap-1">
              {(props.value as unknown[]).map((item) => (
                <Badge>{displayValue(item)}</Badge>
              ))}
            </span>
          }
        >
          <span class="break-words whitespace-pre-wrap">{textOf(props)}</span>
        </Show>
      </Show>
    </Show>
  );
}

function textOf(props: FieldValueProps): string {
  switch (props.type) {
    case "amount":
      return fieldText("amount", props.value);
    case "number":
    case "integer":
      return formatValue(scalar(props.value), "number", props.locale);
    case "progress":
      return formatValue(scalar(props.value), "percent", props.locale);
    case "date":
      return formatValue(scalar(props.value), "date", props.locale);
    case "datetime":
      return formatValue(scalar(props.value), "datetime", props.locale);
    case "rating":
      return props.value === null || props.value === undefined || props.value === ""
        ? ""
        : `${displayValue(props.value)} / 5`;
    default:
      return fieldText(props.type, props.value);
  }
}
