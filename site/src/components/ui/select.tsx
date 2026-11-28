import { Select as KSelect } from "@kobalte/core/select";
import type { JSX } from "@solidjs/web";
import { Check, ChevronDown } from "lucide";
import { createUniqueId, For, Show } from "solid-js";
import { cn } from "./cn";
import { Icon } from "./icon";
import { labelClass } from "./label";

export interface SelectOption {
  value: string;
  label: string;
}

export interface SelectProps {
  options: SelectOption[];
  value?: SelectOption;
  onChange?: (value: SelectOption | null) => void;
  label?: string;
  placeholder?: string;
  class?: string;
}

export function Select(props: SelectProps): JSX.Element {
  return (
    <KSelect<SelectOption>
      class={cn("flex flex-col gap-1", props.class)}
      options={props.options}
      optionValue="value"
      optionTextValue="label"
      value={props.value}
      onChange={props.onChange}
      placeholder={props.placeholder}
      itemComponent={(item) => (
        <KSelect.Item
          item={item.item}
          class="flex items-center justify-between h-[var(--rf-control-height-field)] px-3 rounded-sm text-body cursor-pointer data-[highlighted]:bg-hover outline-none"
        >
          <KSelect.ItemLabel>{item.item.rawValue.label}</KSelect.ItemLabel>
          <KSelect.ItemIndicator>
            <Icon icon={Check} />
          </KSelect.ItemIndicator>
        </KSelect.Item>
      )}
    >
      <Show when={props.label}>
        <KSelect.Label class={labelClass}>{props.label}</KSelect.Label>
      </Show>
      <KSelect.Trigger class="flex h-[var(--rf-control-height-field)] w-full items-center justify-between gap-2 bg-input text-text text-body border border-input-border rounded-input px-3 cursor-pointer">
        <KSelect.Value<SelectOption>>{(state) => state.selectedOption()?.label}</KSelect.Value>
        <KSelect.Icon>
          <Icon icon={ChevronDown} />
        </KSelect.Icon>
      </KSelect.Trigger>
      <KSelect.Portal>
        <KSelect.Content class="z-50 bg-overlay border border-overlay-border rounded-md shadow-overlay p-1 min-w-40">
          <KSelect.Listbox class="outline-none" />
        </KSelect.Content>
      </KSelect.Portal>
    </KSelect>
  );
}

export interface NativeSelectProps {
  options: SelectOption[];
  value: string;
  onChange: (value: string) => void;
  label: string;
  /** Text of the empty choice; omitted for a required choice without one. */
  emptyLabel?: string;
  description?: string | undefined;
  errorMessage?: string | undefined;
  required?: boolean | undefined;
  disabled?: boolean | undefined;
  /** Stable id; a unique one is generated when omitted. */
  id?: string;
  class?: string;
  /** Narrow trigger (a list filter) instead of the full-width field. */
  inline?: boolean;
}

/**
 * The browser's own select in the kit's field frame (label, help line, error line, invalid
 * border). The platform picker is the right control on phones and keeps the keyboard model.
 */
export function NativeSelect(props: NativeSelectProps): JSX.Element {
  const generated = createUniqueId();
  const id = () => props.id ?? `select-${generated}`;
  const describedBy = () =>
    [props.description ? `${id()}-description` : "", props.errorMessage ? `${id()}-error` : ""]
      .filter(Boolean)
      .join(" ") || undefined;
  return (
    <div class={cn("flex flex-col gap-1", props.class)}>
      <label for={id()} class={labelClass}>
        {props.label}
        <Show when={props.required}>
          <span aria-hidden="true"> *</span>
        </Show>
      </label>
      <select
        id={id()}
        class={cn(
          "bg-input text-text text-body border border-input-border rounded-input px-3 h-[var(--rf-control-height-field)] focus-visible:outline-2 focus-visible:outline-focus disabled:opacity-45",
          props.inline ? "" : "w-full",
          props.errorMessage ? "border-danger" : "",
        )}
        value={props.value}
        disabled={props.disabled}
        aria-required={props.required ? "true" : undefined}
        aria-invalid={props.errorMessage ? "true" : undefined}
        aria-describedby={describedBy()}
        onChange={(event) => props.onChange(event.currentTarget.value)}
      >
        <Show when={props.emptyLabel !== undefined}>
          <option value="">{props.emptyLabel}</option>
        </Show>
        <For each={props.options}>
          {(option) => <option value={option.value}>{option.label}</option>}
        </For>
      </select>
      <Show when={props.description}>
        <p id={`${id()}-description`} class="m-0 text-meta text-secondary">
          {props.description}
        </p>
      </Show>
      <Show when={props.errorMessage}>
        <p id={`${id()}-error`} class="m-0 text-meta text-danger">
          {props.errorMessage}
        </p>
      </Show>
    </div>
  );
}
