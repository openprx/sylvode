import type { JSX } from "@solidjs/web";
import { Image as ImageIcon } from "lucide";
import { For, Show } from "solid-js";
import type { Thumbnail } from "../lib/site/thumbnail";
import { Icon } from "./ui";

export function RecordCards<T>(props: {
  rows: T[];
  grid: boolean;
  id: (row: T) => string;
  preview?: (row: T) => Thumbnail | undefined;
  children: (row: T) => JSX.Element;
}): JSX.Element {
  return (
    <ul
      class={props.grid ? "record-grid" : "m-0 grid list-none gap-3.5 p-0"}
      data-list-state={props.grid ? "cards" : "stacked"}
    >
      <For each={props.rows}>
        {(row) => (
          <li
            class="group relative flex min-w-0 flex-col overflow-hidden rounded-2xl border border-line/90 bg-surface-white shadow-card transition-all duration-200 hover:-translate-y-1 hover:border-line-strong hover:shadow-card-hover motion-reduce:hover:translate-y-0"
            data-record-id={props.id(row)}
          >
            <Show when={props.preview}>
              {(preview) => (
                <div class="relative grid aspect-[4/3] place-items-center overflow-hidden border-b border-line/60 bg-surface text-control">
                  <Show
                    when={preview()(row)}
                    fallback={
                      <span class="grid size-12 place-items-center rounded-xl bg-surface-white text-secondary/70 shadow-card">
                        <Icon icon={ImageIcon} size={22} />
                      </span>
                    }
                  >
                    {(image) => (
                      <img
                        loading="lazy"
                        decoding="async"
                        src={image().src}
                        alt={image().alt}
                        class="absolute inset-0 h-full w-full object-cover transition-transform duration-300 ease-out group-hover:scale-[1.04] motion-reduce:group-hover:scale-100"
                      />
                    )}
                  </Show>
                </div>
              )}
            </Show>
            <div class="flex min-w-0 flex-1 flex-col gap-2.5 p-4">{props.children(row)}</div>
          </li>
        )}
      </For>
    </ul>
  );
}
