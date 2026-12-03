import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import { object, scalar } from "../lib/fields/commerce";
import { fieldDescription } from "../lib/fields/messages";
import { inputKind } from "../lib/fields/types";
import { useSite } from "../lib/site/store";
import type { SiteField } from "../lib/site/types";
import { RelationInput } from "./relation-input";
import { Checkbox, Input, NativeSelect, Textarea } from "./ui";

export interface FieldInputProps {
  field: SiteField;
  value: unknown;
  onChange: (value: unknown) => void;
  error?: string | undefined;
  disabled?: boolean;
  /** Form wide id prefix so ids stay unique when several forms are on one page. */
  idPrefix?: string;
}

function asString(value: unknown): string {
  return value === null || value === undefined ? "" : String(value);
}

/** `datetime-local` wants `YYYY-MM-DDTHH:mm`; the wire value is RFC 3339. */
function toLocalInput(value: unknown): string {
  const text = asString(value);
  if (!text) return "";
  const date = new Date(text);
  if (Number.isNaN(date.getTime())) return text;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function fromLocalInput(text: string): string {
  if (!text) return "";
  const date = new Date(text);
  return Number.isNaN(date.getTime()) ? text : date.toISOString();
}

const AUTOCOMPLETE: Record<string, string> = { email: "email", phone: "tel" };

type InputMode = "text" | "email" | "tel" | "numeric" | "decimal";

/**
 * Public editor of one field, built on the kit controls: label with a required marker, the
 * field's help text and rule limits as a description, the error tied to the control
 * (`aria-invalid`, `aria-describedby`). Blocked types render nothing (C2 outlets `Reject`).
 */
export function FieldInput(props: FieldInputProps): JSX.Element {
  const site = useSite();
  const kind = () => inputKind(props.field.type);
  const id = () => `${props.idPrefix ?? "f"}-${props.field.key}`;
  const options = () => props.field.options ?? [];
  const description = () => fieldDescription(site.t, site.locale, props.field) || undefined;
  const required = () => props.field.required === true;
  const decimal = () => props.field.type === "number" || props.field.type === "amount";
  const inputType = () => {
    switch (kind()) {
      case "number":
        return "number";
      case "date":
        return "date";
      case "datetime":
        return "datetime-local";
      default:
        return props.field.type === "email"
          ? "email"
          : props.field.type === "phone"
            ? "tel"
            : "text";
    }
  };
  const inputMode = (): InputMode | undefined => {
    if (kind() === "number") return decimal() ? "decimal" : "numeric";
    if (props.field.type === "email") return "email";
    if (props.field.type === "phone") return "tel";
    return undefined;
  };
  const text = () =>
    inputType() === "datetime-local" ? toLocalInput(props.value) : asString(scalar(props.value));
  const write = (raw: string) => {
    if (kind() === "number") {
      if (raw === "") return props.onChange(undefined);
      if (decimal()) return props.onChange(raw);
      const n = Number(raw);
      return props.onChange(Number.isFinite(n) ? n : raw);
    }
    props.onChange(kind() === "datetime" ? fromLocalInput(raw) : raw);
  };
  return (
    <Show when={kind()}>
      <div data-field={props.field.key} data-field-type={props.field.type}>
        <Show when={kind() === "relation"}>
          <RelationInput {...props} />
        </Show>
        <Show when={kind() === "address"}>
          {(() => {
            const addr = () => object(props.value);
            const patch = (key: string, val: string) => {
              const next: Record<string, string> = {
                recipient: asString(addr().recipient),
                phone: asString(addr().phone),
                line1: asString(addr().line1),
                line2: asString(addr().line2),
                city: asString(addr().city),
                region: asString(addr().region),
                postcode: asString(addr().postcode),
                country: asString(addr().country) || "CN",
                [key]: val,
              };
              const cleaned: Record<string, string> = {};
              for (const [k, v] of Object.entries(next)) {
                if (v.trim()) cleaned[k] = v.trim();
              }
              props.onChange(Object.keys(cleaned).length ? cleaned : undefined);
            };
            return (
              <fieldset class="m-0 flex flex-col gap-3 rounded-xl border border-line bg-nav/30 p-4">
                <legend class="px-1 text-small font-medium text-text">
                  {props.field.label}
                  <Show when={required()}>
                    <span class="ml-0.5 text-danger">*</span>
                  </Show>
                </legend>
                <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <Input
                    label={site.t("addr.recipient")}
                    required={required()}
                    disabled={props.disabled}
                    value={asString(addr().recipient)}
                    autocomplete="name"
                    onChange={(v) => patch("recipient", v)}
                  />
                  <Input
                    label={site.t("addr.phone")}
                    type="tel"
                    disabled={props.disabled}
                    value={asString(addr().phone)}
                    autocomplete="tel"
                    onChange={(v) => patch("phone", v)}
                  />
                  <div class="sm:col-span-2">
                    <Input
                      label={site.t("addr.line1")}
                      required={required()}
                      disabled={props.disabled}
                      value={asString(addr().line1)}
                      autocomplete="street-address"
                      onChange={(v) => patch("line1", v)}
                    />
                  </div>
                  <Input
                    label={site.t("addr.city")}
                    required={required()}
                    disabled={props.disabled}
                    value={asString(addr().city)}
                    autocomplete="address-level2"
                    onChange={(v) => patch("city", v)}
                  />
                  <Input
                    label={site.t("addr.region")}
                    disabled={props.disabled}
                    value={asString(addr().region)}
                    autocomplete="address-level1"
                    onChange={(v) => patch("region", v)}
                  />
                  <Input
                    label={site.t("addr.postcode")}
                    disabled={props.disabled}
                    value={asString(addr().postcode)}
                    autocomplete="postal-code"
                    onChange={(v) => patch("postcode", v)}
                  />
                  <Input
                    label={site.t("addr.country")}
                    disabled={props.disabled}
                    value={asString(addr().country) || "CN"}
                    autocomplete="country"
                    onChange={(v) => patch("country", v)}
                  />
                </div>
                <Show when={props.error}>
                  <p class="m-0 text-small text-danger" role="alert">
                    {props.error}
                  </p>
                </Show>
              </fieldset>
            );
          })()}
        </Show>
        <Show
          when={
            kind() === "text" || kind() === "number" || kind() === "date" || kind() === "datetime"
          }
        >
          <Input
            label={props.field.label}
            type={inputType()}
            required={required()}
            disabled={props.disabled}
            description={description()}
            errorMessage={props.error}
            value={text()}
            autocomplete={AUTOCOMPLETE[props.field.type]}
            inputmode={inputMode()}
            step={kind() === "number" ? (decimal() ? "any" : "1") : undefined}
            onChange={write}
          />
        </Show>
        <Show when={kind() === "textarea"}>
          <Textarea
            label={props.field.label}
            required={required()}
            disabled={props.disabled}
            description={description()}
            errorMessage={props.error}
            value={asString(props.value)}
            onChange={write}
          />
        </Show>
        <Show when={kind() === "single_select"}>
          <NativeSelect
            id={id()}
            label={props.field.label}
            required={required()}
            disabled={props.disabled}
            description={description()}
            errorMessage={props.error}
            emptyLabel={site.t("form.noneOption")}
            value={asString(props.value)}
            options={options().map((option) => ({ value: option, label: option }))}
            onChange={(value) => props.onChange(value)}
          />
        </Show>
        <Show when={kind() === "multi_select"}>
          <fieldset
            id={id()}
            class="m-0 flex min-w-0 flex-col gap-2 border-0 p-0"
            aria-describedby={
              [description() ? `${id()}-description` : "", props.error ? `${id()}-error` : ""]
                .filter(Boolean)
                .join(" ") || undefined
            }
          >
            <legend class="mb-1 p-0 text-secondary font-medium">
              {props.field.label}
              <Show when={required()}>
                <span aria-hidden="true"> *</span>
              </Show>
            </legend>
            <div class="flex flex-wrap gap-x-4 gap-y-2">
              <For each={options()}>
                {(option) => (
                  <Checkbox
                    label={option}
                    disabled={props.disabled}
                    checked={Array.isArray(props.value) && props.value.includes(option)}
                    onChange={(checked: boolean) => {
                      const current = Array.isArray(props.value) ? (props.value as string[]) : [];
                      props.onChange(
                        checked
                          ? [...current.filter((item) => item !== option), option]
                          : current.filter((item) => item !== option),
                      );
                    }}
                  />
                )}
              </For>
            </div>
            <Show when={description()}>
              <p id={`${id()}-description`} class="m-0 text-meta text-secondary">
                {description()}
              </p>
            </Show>
            <Show when={props.error}>
              <p id={`${id()}-error`} class="m-0 text-meta text-danger">
                {props.error}
              </p>
            </Show>
          </fieldset>
        </Show>
        <Show when={kind() === "boolean"}>
          <Checkbox
            label={props.field.label}
            required={required()}
            disabled={props.disabled}
            description={description()}
            errorMessage={props.error}
            checked={props.value === true}
            onChange={(checked: boolean) => props.onChange(checked)}
          />
        </Show>
      </div>
    </Show>
  );
}
