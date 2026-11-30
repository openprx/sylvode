import { createSignal, For, onSettled, Show } from "solid-js";
import { failureMessage, failureOf } from "../lib/errors";
import { relationIds } from "../lib/fields/commerce";
import { useSite } from "../lib/site/store";
import type { SiteRecord } from "../lib/site/types";
import type { FieldInputProps } from "./field-input";
import { Button } from "./ui";

export function RelationInput(props: FieldInputProps) {
  const site = useSite();
  const [rows, setRows] = createSignal<SiteRecord[]>([]);
  const [more, setMore] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  let bindingIndex = 0;
  let page = 1;
  const seen = new Set<string>();
  const load = async () => {
    const bindings = props.field.target_bindings ?? [];
    const binding = bindings[bindingIndex];
    if (!binding || busy()) return;
    setBusy(true);
    try {
      const data = await site.client.listRecords(binding, { page, per_page: 100 });
      const added = data.items.filter((row) => {
        if (seen.has(row.id)) return false;
        seen.add(row.id);
        return true;
      });
      setRows((prev) => [...prev, ...added]);
      if (page * 100 >= data.total) {
        bindingIndex++;
        page = 1;
      } else {
        page++;
      }
      setMore(bindingIndex < bindings.length);
      setError("");
    } catch (e) {
      setError(failureMessage(site.t, failureOf(e)));
    } finally {
      setBusy(false);
    }
  };
  onSettled(() => {
    void load();
  });
  const ids = () => relationIds(props.value);
  return (
    <div>
      <label class="flex flex-col gap-1">
        {props.field.label}
        <select
          class="rounded-input border border-line bg-input p-2 text-text"
          multiple={props.field.cardinality === "many"}
          disabled={props.disabled || !props.field.target_bindings?.length}
          required={props.field.required}
          onChange={(e) => {
            const selected = Array.from(e.currentTarget.selectedOptions, (o) => o.value).filter(
              Boolean,
            );
            props.onChange(props.field.cardinality === "many" ? selected : (selected[0] ?? null));
          }}
        >
          <Show when={props.field.cardinality !== "many"}>
            <option value="" selected={ids().length === 0}>
              {site.t("form.noneOption")}
            </option>
          </Show>
          <For each={ids().filter((id) => !rows().some((r) => r.id === id))}>
            {(id) => (
              <option value={id} selected>
                {id}
              </option>
            )}
          </For>
          <For each={rows()}>
            {(r) => (
              <option value={r.id} selected={ids().includes(r.id)}>
                {r.title || r.id}
              </option>
            )}
          </For>
        </select>
      </label>
      <Show when={more() || error()}>
        <Button type="button" disabled={busy()} onClick={() => void load()}>
          {site.t("op.next")}
        </Button>
      </Show>
      <Show when={error()}>
        <p role="alert">{error()}</p>
      </Show>
    </div>
  );
}
