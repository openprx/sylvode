import { Button as KButton } from "@kobalte/core/button";
import type { ComponentProps, JSX } from "@solidjs/web";
import { LoaderCircle } from "lucide";
import { omit, Show } from "solid-js";
import { cn } from "./cn";
import { Icon } from "./icon";

export type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";
export type ButtonSize = "sm" | "md";

const base =
  "inline-flex items-center justify-center gap-2 font-medium text-button rounded-button border transition-colors disabled:opacity-45 disabled:pointer-events-none cursor-pointer";

const variants: Record<ButtonVariant, string> = {
  primary: "bg-primary text-on-primary border-primary hover:opacity-90",
  secondary: "bg-surface-white text-text border-line-strong hover:bg-hover",
  ghost: "bg-transparent text-text border-transparent hover:bg-hover",
  danger: "bg-danger text-on-danger border-danger hover:opacity-90",
};

const sizes: Record<ButtonSize, string> = {
  sm: "h-[var(--rf-control-height-sm)] min-h-[var(--rf-control-height-sm)] min-w-[var(--rf-control-min-width)] px-3",
  md: "h-[var(--rf-control-height)] min-h-[var(--rf-control-height)] min-w-[var(--rf-control-min-width)] px-4",
};

export interface ButtonProps extends ComponentProps<typeof KButton> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  /** A request is running: disabled, with a spinner, and `busyLabel` (a progress verb) in place of the label. */
  busy?: boolean;
  busyLabel?: string;
}

export function Button(props: ButtonProps): JSX.Element {
  const rest = omit(props, "variant", "size", "class", "busy", "busyLabel", "children", "disabled");
  return (
    <KButton
      class={cn(base, variants[props.variant ?? "primary"], sizes[props.size ?? "md"], props.class)}
      disabled={props.disabled || props.busy}
      aria-busy={props.busy ? "true" : undefined}
      {...rest}
    >
      <Show when={props.busy}>
        <Icon icon={LoaderCircle} class="motion-safe:animate-spin" />
      </Show>
      {props.busy && props.busyLabel ? props.busyLabel : props.children}
    </KButton>
  );
}
