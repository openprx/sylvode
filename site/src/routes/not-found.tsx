import type { JSX } from "@solidjs/web";
import { PageTitle } from "../components/page-title";
import { withBase } from "../lib/base";
import { useSite } from "../lib/site/store";

export default function NotFound(): JSX.Element {
  const site = useSite();
  return (
    <section class="mx-auto flex max-w-md flex-col items-center gap-4 rounded-xl border border-line bg-surface-white p-8 text-center shadow-card">
      <PageTitle title={site.t("app.notFound")} />
      <span class="rounded-full bg-surface px-3 py-1 font-mono text-small font-semibold text-secondary">
        404
      </span>
      <h1 class="m-0 text-title font-semibold text-text">{site.t("app.notFound")}</h1>
      <a
        href={withBase("/")}
        class="inline-flex h-[var(--rf-control-height)] items-center justify-center rounded-button border border-line-strong bg-surface-white px-5 text-button font-medium text-text no-underline hover:bg-hover"
      >
        {site.t("app.home")}
      </a>
    </section>
  );
}
