import type { JSX } from "@solidjs/web";
import { cn } from "./cn";

/** `comfortable` is the public default (15px, 44px rows); `compact` is for dense operator data (13px). */
export type TableDensity = "comfortable" | "compact";

export type SortDirection = "ascending" | "descending" | "none";

export function Table(props: {
  class?: string;
  density?: TableDensity;
  children?: JSX.Element;
}): JSX.Element {
  const compact = () => props.density === "compact";
  return (
    <div class="w-full overflow-x-auto rounded-xl border border-line bg-surface-white shadow-card">
      <table
        class={cn(
          "group/table w-full border-collapse text-start",
          compact() ? "text-small" : "text-body",
          props.class,
        )}
        data-density={compact() ? "compact" : "comfortable"}
      >
        {props.children}
      </table>
    </div>
  );
}

export function THead(props: { children?: JSX.Element }): JSX.Element {
  return (
    <thead class="border-b border-line bg-nav/80 text-meta text-secondary">{props.children}</thead>
  );
}

export function TBody(props: { children?: JSX.Element }): JSX.Element {
  return <tbody>{props.children}</tbody>;
}

export function TR(props: {
  onClick?: () => void;
  tabIndex?: number;
  onKeyDown?: JSX.EventHandler<HTMLTableRowElement, KeyboardEvent>;
  children?: JSX.Element;
}): JSX.Element {
  const clickable = () => Boolean(props.onClick);
  return (
    <tr
      tabindex={props.tabIndex ?? (clickable() ? 0 : undefined)}
      class={cn(
        "border-b border-line last:border-b-0 transition-colors hover:bg-hover/70",
        clickable() ? "cursor-pointer focus-visible:outline-2 focus-visible:outline-primary" : "",
      )}
      onClick={(event) => {
        if (!(event.target instanceof Element && event.target.closest("a"))) props.onClick?.();
      }}
      onKeyDown={(event) => {
        if (typeof props.onKeyDown === "function") props.onKeyDown(event);
        if (event.defaultPrevented || !props.onClick) return;
        if (
          event.target instanceof Element &&
          event.target.closest("a, button, input, select, textarea")
        ) {
          return;
        }
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          props.onClick();
        }
      }}
    >
      {props.children}
    </tr>
  );
}

export function TH(props: {
  class?: string;
  sort?: SortDirection;
  children?: JSX.Element;
}): JSX.Element {
  return (
    <th
      scope="col"
      aria-sort={props.sort}
      class={cn(
        "whitespace-nowrap px-4 h-10 font-medium group-data-[density=compact]/table:px-3 group-data-[density=compact]/table:h-9",
        props.class,
      )}
    >
      {props.children}
    </th>
  );
}

export function TD(props: { class?: string; children?: JSX.Element }): JSX.Element {
  return (
    <td
      class={cn(
        "px-4 h-11 group-data-[density=compact]/table:px-3 group-data-[density=compact]/table:h-9",
        props.class,
      )}
    >
      {props.children}
    </td>
  );
}
