import type { JSX } from "@solidjs/web";
import { cn } from "./cn";

export type BadgeTone = "neutral" | "info" | "success" | "warning" | "danger" | "solid";

const tones: Record<BadgeTone, string> = {
  neutral: "bg-surface text-text border border-line",
  info: "bg-info-bg text-info border border-info/20",
  success: "bg-success-bg text-success border border-success/20",
  warning: "bg-warning-bg text-warning border border-warning/20",
  danger: "bg-danger-bg text-danger border border-danger/20",
  solid: "bg-badge text-on-badge border border-transparent",
};

export interface BadgeProps {
  tone?: BadgeTone;
  class?: string;
  children?: JSX.Element;
}

export function Badge(props: BadgeProps): JSX.Element {
  return (
    <span
      class={cn(
        "inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-meta font-medium leading-tight whitespace-nowrap",
        tones[props.tone ?? "neutral"],
        props.class,
      )}
    >
      {props.children}
    </span>
  );
}
