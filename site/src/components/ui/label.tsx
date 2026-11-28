import type { JSX } from "@solidjs/web";
import { cn } from "./cn";

/** The one label style: control labels, read-only field names and definition terms. */
export const labelClass = "text-small font-medium text-secondary";

/** A label for a value that is not a control (a read-only field, a record detail). */
export function FieldLabel(props: { class?: string; children?: JSX.Element }): JSX.Element {
  return <span class={cn(labelClass, props.class)}>{props.children}</span>;
}
