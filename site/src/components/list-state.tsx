import type { JSX } from "@solidjs/web";
import { AlertCircle, Inbox, RefreshCw } from "lucide";
import { For, Show } from "solid-js";
import { useSite } from "../lib/site/store";
import { Button, Icon } from "./ui";

export type ListStatus = "loading" | "ready" | "failed";

/** Shimmer placeholder in the shape of the final table; announced once, never read bar by bar. */
export function ListSkeleton(props: { columns?: number; rows?: number }): JSX.Element {
  const site = useSite();
  const columns = () => Array.from({ length: Math.min(Math.max(props.columns ?? 3, 1), 8) });
  const rows = () => Array.from({ length: props.rows ?? 4 });
  return (
    <div
      class="flex flex-col gap-3 rounded-xl border border-line bg-surface-white p-4"
      role="status"
      aria-busy="true"
      data-list-state="loading"
    >
      <span class="sr-only">{site.t("app.loading")}</span>
      <div aria-hidden="true" class="flex flex-col gap-3.5">
        <div class="flex gap-4 border-b border-line pb-3">
          <For each={columns()}>
            {() => <div class="h-3.5 flex-1 rounded-full site-skeleton" />}
          </For>
        </div>
        <For each={rows()}>
          {() => (
            <div class="flex gap-4 py-1">
              <For each={columns()}>
                {() => <div class="h-4 flex-1 rounded-md site-skeleton" />}
              </For>
            </div>
          )}
        </For>
      </div>
    </div>
  );
}

/** Page-level shimmer skeleton while manifest or page layout is loading. */
export function PageSkeleton(): JSX.Element {
  const site = useSite();
  return (
    <div class="flex flex-col gap-6" role="status" aria-busy="true" data-page-state="loading">
      <span class="sr-only">{site.t("app.loading")}</span>
      <div aria-hidden="true" class="flex flex-col gap-2">
        <div class="h-7 w-48 max-w-full rounded-lg site-skeleton" />
        <div class="h-4 w-80 max-w-full rounded-md site-skeleton" />
      </div>
      <div aria-hidden="true" class="grid grid-cols-1 gap-5 sm:grid-cols-2 lg:grid-cols-3">
        <For each={[0, 1, 2]}>
          {() => (
            <div class="overflow-hidden rounded-xl border border-line bg-surface-white">
              <div class="aspect-[4/3] w-full site-skeleton" />
              <div class="flex flex-col gap-2.5 p-4">
                <div class="h-5 w-3/4 rounded-md site-skeleton" />
                <div class="h-4 w-1/2 rounded-md site-skeleton" />
              </div>
            </div>
          )}
        </For>
      </div>
    </div>
  );
}

/** Empty state surface card for lists and tables with zero records. */
export function EmptyState(props: { message: string; action?: JSX.Element }): JSX.Element {
  return (
    <div
      class="flex flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-line bg-surface-white/70 px-6 py-10 text-center"
      data-list-state="empty"
    >
      <span class="grid size-10 place-items-center rounded-full bg-surface text-secondary">
        <Icon icon={Inbox} size={18} />
      </span>
      <p class="m-0 max-w-sm text-small text-secondary">{props.message}</p>
      <Show when={props.action}>{props.action}</Show>
    </div>
  );
}

/** Failure banner of a list or data source: explains what failed and offers a clear Retry CTA. */
export function ListFailed(props: { message?: string; onRetry?: () => void }): JSX.Element {
  const site = useSite();
  return (
    <div
      class="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-danger/25 bg-danger-bg/70 px-4 py-3 text-danger"
      role="alert"
      data-list-state="failed"
    >
      <div class="flex min-w-0 items-center gap-2.5">
        <Icon icon={AlertCircle} size={18} class="shrink-0" />
        <p class="m-0 text-small font-medium">{props.message || site.t("list.failed")}</p>
      </div>
      <Show when={props.onRetry}>
        <Button variant="secondary" size="sm" onClick={() => props.onRetry?.()}>
          <Icon icon={RefreshCw} size={14} />
          {site.t("app.retry")}
        </Button>
      </Show>
    </div>
  );
}
