import { Dialog } from "@kobalte/core/dialog";
import type { JSX } from "@solidjs/web";
import { X } from "lucide";
import { Show } from "solid-js";
import { detectLocale, translate } from "../../lib/i18n";
import { cn } from "./cn";
import { Icon } from "./icon";

export interface ModalProps {
  /** Element that opens the dialog; omit it for a dialog opened by state (`open`). */
  trigger?: JSX.Element;
  title: string;
  description?: string;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  size?: "sm" | "md";
  class?: string;
  children?: JSX.Element;
  /** Action row, pinned under the scrolling body so Save and Cancel never leave the screen. */
  footer?: JSX.Element;
}

/**
 * The one dialog of the site. The header and the action row stay put; the body scrolls when the
 * content is taller than the viewport. On a phone it sits at the bottom edge like a sheet.
 */
export function Modal(props: ModalProps): JSX.Element {
  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <Show when={props.trigger}>
        <Dialog.Trigger
          as="span"
          class="inline-flex min-h-[var(--rf-control-height-sm)] min-w-[var(--rf-control-min-width)]"
        >
          {props.trigger}
        </Dialog.Trigger>
      </Show>
      <Dialog.Portal>
        <Dialog.Overlay class="fixed inset-0 z-40 bg-scrim motion-safe:animate-[site-fade-in_var(--rf-duration-base)_var(--rf-ease-standard)]" />
        <div class="fixed inset-0 z-50 flex items-end justify-center p-4 sm:items-center">
          <Dialog.Content
            class={cn(
              "flex max-h-[calc(100dvh-2rem)] w-full flex-col gap-4 overflow-hidden bg-overlay border border-overlay-border rounded-dialog shadow-modal p-6 motion-safe:animate-[site-slide-in_var(--rf-duration-base)_var(--rf-ease-standard)]",
              props.size === "sm" ? "max-w-sm" : "max-w-md",
              props.class,
            )}
          >
            <div class="flex shrink-0 items-start justify-between gap-4">
              <div class="flex min-w-0 flex-col gap-1">
                <Dialog.Title class="text-subheading font-semibold m-0 break-words">
                  {props.title}
                </Dialog.Title>
                <Show when={props.description}>
                  <Dialog.Description class="text-secondary text-small">
                    {props.description}
                  </Dialog.Description>
                </Show>
              </div>
              <Dialog.CloseButton
                class="inline-flex size-8 pointer-coarse:size-[44px] shrink-0 items-center justify-center rounded-button hover:bg-hover cursor-pointer"
                aria-label={translate(detectLocale(), "common.close")}
              >
                <Icon icon={X} />
              </Dialog.CloseButton>
            </div>
            <Show when={props.children}>
              <div class="-m-1 min-h-0 flex-1 overflow-y-auto p-1" data-modal-body>
                {props.children}
              </div>
            </Show>
            <Show when={props.footer}>
              <div class="flex shrink-0 justify-end gap-2">{props.footer}</div>
            </Show>
          </Dialog.Content>
        </div>
      </Dialog.Portal>
    </Dialog>
  );
}
