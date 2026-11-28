import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { type Failure, failureMessage, isRateLimited } from "../lib/errors";
import { useSite } from "../lib/site/store";

/**
 * A failure as a sentence with the way out; the raw code sits in a closed "Details" disclosure for
 * support. With `liveSeconds` (a rate limit countdown) the visible number ticks while the
 * announced text keeps the first value, so a screen reader is not interrupted every second.
 */
export function ErrorNotice(props: {
  failure: Failure;
  liveSeconds?: number | undefined;
}): JSX.Element {
  const site = useSite();
  const live = () => props.liveSeconds !== undefined && isRateLimited(props.failure.code);
  return (
    <div class="flex flex-col gap-1" role="alert" data-error-notice={props.failure.code}>
      <Show
        when={live()}
        fallback={<p class="m-0 text-small text-danger">{failureMessage(site.t, props.failure)}</p>}
      >
        <p class="m-0 text-small text-danger">
          <span class="sr-only">{failureMessage(site.t, props.failure)}</span>
          <span aria-hidden="true">{failureMessage(site.t, props.failure, props.liveSeconds)}</span>
        </p>
      </Show>
      <details class="text-meta text-secondary">
        <summary class="cursor-pointer">{site.t("err.details")}</summary>
        <code>{props.failure.code}</code>
      </details>
    </div>
  );
}
