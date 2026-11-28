import { Checkbox as KCheckbox } from "@kobalte/core/checkbox";
import type { ComponentProps, JSX } from "@solidjs/web";
import { Check } from "lucide";
import { omit, Show } from "solid-js";
import { cn } from "./cn";
import { Icon } from "./icon";

export interface CheckboxProps extends ComponentProps<typeof KCheckbox> {
  label?: string;
  description?: string;
  errorMessage?: string;
}

export function Checkbox(props: CheckboxProps): JSX.Element {
  const rest = omit(props, "label", "class", "description", "errorMessage");
  return (
    <KCheckbox
      class={cn("flex flex-col gap-1", props.class)}
      validationState={props.errorMessage ? "invalid" : "valid"}
      {...rest}
    >
      <div class="inline-flex items-center gap-2">
        <KCheckbox.Input class="peer" />
        <KCheckbox.Control class="inline-flex size-5 items-center justify-center rounded-xs border-[1.5px] border-input-border bg-input text-on-primary peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-focus data-[checked]:bg-primary data-[checked]:border-primary data-[invalid]:border-danger data-[disabled]:opacity-45">
          <KCheckbox.Indicator>
            <Icon icon={Check} size={14} />
          </KCheckbox.Indicator>
        </KCheckbox.Control>
        <Show when={props.label}>
          <KCheckbox.Label class="text-body cursor-pointer">
            {props.label}
            <Show when={props.required}>
              <span aria-hidden="true"> *</span>
            </Show>
          </KCheckbox.Label>
        </Show>
      </div>
      <Show when={props.description}>
        <KCheckbox.Description class="text-meta text-secondary">
          {props.description}
        </KCheckbox.Description>
      </Show>
      <KCheckbox.ErrorMessage class="text-meta text-danger">
        {props.errorMessage}
      </KCheckbox.ErrorMessage>
    </KCheckbox>
  );
}
