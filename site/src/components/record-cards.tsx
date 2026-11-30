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
      class={props.grid ? "record-grid" : "m-0 grid list-none gap-3 p-0"}
      data-list-state={props.grid ? "cards" : "stacked"}
    >
      <For each={props.rows}>
        {(row) => (
          <li
            class="relative flex min-w-0 flex-col overflow-hidden rounded-card border border-line bg-surface-white"
            data-record-id={props.id(row)}
          >
            <Show when={props.preview}>
              {(preview) => (
                <div class="relative grid aspect-video place-items-center border-b border-line bg-nav text-control">
                  <Show when={preview()(row)} fallback={<Icon icon={ImageIcon} />}>
                    {(image) => (
                      <img
                        loading="lazy"
                        decoding="async"
                        src={image().src}
                        alt={image().alt}
                        class="absolute inset-0 h-full w-full object-cover"
                      />
                    )}
                  </Show>
                </div>
              )}
            </Show>
            <div class="flex min-w-0 flex-1 flex-col gap-2 p-4">{props.children(row)}</div>
          </li>
        )}
      </For>
    </ul>
  );
}
