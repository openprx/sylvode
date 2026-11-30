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
  let page = 0;
  const load = async () => {
    if (!props.field.target_binding || busy()) return;
    setBusy(true);
    try {
      const data = await site.client.listRecords(props.field.target_binding, {
        page: page + 1,
        per_page: 100,
      });
      page++;
      setRows((prev) => [...prev, ...data.items]);
      setMore(page * 100 < data.total);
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
          disabled={props.disabled || !props.field.target_binding}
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
