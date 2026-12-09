import { useLocation, useParams } from "@solidjs/router";
import type { JSX } from "@solidjs/web";
import { createSignal, Match, onSettled, Show, Switch } from "solid-js";
import { LayoutView } from "../components/layout/layout-view";
import { ListFailed, PageSkeleton } from "../components/list-state";
import { ApiError } from "../lib/api";
import { stripBase, useAppNavigate, withBase } from "../lib/base";
import { isBindingMissing } from "../lib/errors";
import { createRuntimeEnv, matchPage } from "../lib/site/env";
import { ManifestGate, useSite } from "../lib/site/store";
import type { Manifest, PageResponse } from "../lib/site/types";
import NotFound from "./not-found";

type PageState =
  | { kind: "loading" }
  | { kind: "ready"; page: PageResponse }
  | { kind: "error"; status: number; code: string | undefined; details: unknown };

function navPos(nav: Manifest["pages"][number]["nav"]): number {
  return typeof nav === "object" &&
    nav !== null &&
    "position" in nav &&
    typeof nav.position === "number"
    ? nav.position
    : Number.MAX_SAFE_INTEGER;
}

function defaultHomeRoute(manifest: Manifest): string | null {
  const candidates = [...manifest.pages].sort((a, b) => navPos(a.nav) - navPos(b.nav));
  const visitor =
    candidates.find((p) => p.audience === "visitor" && p.nav) ??
    candidates.find((p) => p.audience === "visitor");
  return (visitor ?? candidates[0])?.route ?? null;
}

function PageLoader(props: { route: string; manifest: Manifest }): JSX.Element {
  const site = useSite();
  const navigate = useAppNavigate();
  const resolvedRoute =
    matchPage(props.manifest, props.route) || props.route !== "/"
      ? props.route
      : (defaultHomeRoute(props.manifest) ?? props.route);
  const match = matchPage(props.manifest, resolvedRoute);
  const [state, setState] = createSignal<PageState>({ kind: "loading" });

  const fetchPage = () => {
    setState(() => ({ kind: "loading" }));
    site.client
      .page(resolvedRoute)
      .then((page) => setState(() => ({ kind: "ready", page })))
      .catch((error: unknown) =>
        setState(() =>
          error instanceof ApiError
            ? { kind: "error", status: error.status, code: error.errorCode, details: error.details }
            : { kind: "error", status: 0, code: undefined, details: undefined },
        ),
      );
  };

  onSettled(() => {
    if (match) fetchPage();
  });

  const ready = () => {
    const current = state();
    return current.kind === "ready" ? current.page : undefined;
  };
  const errored = () => {
    const current = state();
    return current.kind === "error" ? current : undefined;
  };
  const notSetUp = () => {
    const current = errored();
    return current && isBindingMissing(current) ? current : undefined;
  };

  return (
    <Show when={match} fallback={<NotFound />}>
      <Switch>
        <Match when={state().kind === "loading"}>
          <PageSkeleton />
        </Match>
        <Match when={errored()?.code === "operator_required" || errored()?.status === 401}>
          <section class="mx-auto flex max-w-md flex-col items-center gap-4 rounded-xl border border-line bg-surface-white p-8 text-center shadow-card">
            <p class="m-0 text-body text-text">{site.t("page.operatorRequired")}</p>
            <a
              href={withBase("/login")}
              class="inline-flex h-[var(--rf-control-height)] items-center justify-center rounded-button bg-primary px-5 text-button font-medium text-on-primary no-underline transition-opacity hover:opacity-90"
            >
              {site.t("page.signIn")}
            </a>
          </section>
        </Match>
        <Match when={notSetUp()}>
          <section
            class="mx-auto flex max-w-md flex-col items-center gap-3 rounded-xl border border-line bg-surface-white p-8 text-center shadow-card"
            role="status"
            data-page-state="not-set-up"
          >
            <h1 class="m-0 text-title font-semibold text-text">{site.t("page.notSetUp")}</h1>
            <p class="m-0 text-small text-secondary">{site.t("page.notSetUpBody")}</p>
            <a
              href={withBase("/")}
              class="mt-1 inline-flex h-[var(--rf-control-height-sm)] items-center justify-center rounded-button border border-line-strong bg-surface-white px-4 text-small font-medium text-text no-underline hover:bg-hover"
            >
              {site.t("app.home")}
            </a>
          </section>
        </Match>
        <Match when={errored()?.status === 404}>
          <NotFound />
        </Match>
        <Match when={errored()}>
          <ListFailed message={site.t("app.error")} onRetry={fetchPage} />
        </Match>
        <Match when={ready()}>
          {(page) => (
            <LayoutView
              spec={page().layout}
              params={{ ...match?.params, ...page().params }}
              env={createRuntimeEnv(site, props.manifest, (path) => navigate(path))}
            />
          )}
        </Match>
      </Switch>
    </Show>
  );
}

/** Any manifest route; `/p/:slug` addresses the single-segment route `/<slug>`. */
export default function SitePage(): JSX.Element {
  const location = useLocation();
  const params = useParams();
  const route = () => (params.slug ? `/${params.slug}` : stripBase(location.pathname));
  return (
    <ManifestGate>
      {(manifest) => (
        <Show when={route()} keyed>
          {(current) => <PageLoader route={current} manifest={manifest} />}
        </Show>
      )}
    </ManifestGate>
  );
}
