import { browserHistory, createRouter, hashHistory, useLocation } from "@solidjs/router";
import type { JSX } from "@solidjs/web";
import { Menu } from "lucide";
import { createSignal, For, lazy, Show } from "solid-js";
import { ConfirmHost } from "./components/confirm";
import { Button, Icon, Modal, ThemeToggle, Toaster } from "./components/ui";
import { assignRoute, isHashRouting, routerBase, stripBase, withBase } from "./lib/base";
import { bindingLabel, detectLocale, pickText, translate } from "./lib/i18n";
import { resolveSlug, SiteProvider, useSite } from "./lib/site/store";
import type { ManifestPage } from "./lib/site/types";

const Home = lazy(() => import("./routes/home"));
/** The component gallery is a development and mock-build tool; a production build ships neither route nor chunk. */
const showGallery = import.meta.env.DEV || import.meta.env.VITE_SV_SITE_MOCK === "1";
const Gallery = showGallery ? lazy(() => import("./routes/gallery")) : null;
const SitePage = lazy(() => import("./routes/page"));
const Login = lazy(() => import("./routes/login"));
const Mine = lazy(() => import("./routes/mine"));
const AllMine = lazy(async () => ({ default: (await import("./routes/mine")).AllMineRoute }));
const List = lazy(async () => ({ default: (await import("./routes/mine")).ListRoute }));
const Record = lazy(() => import("./routes/record"));
const Operator = lazy(() => import("./routes/operator"));

/** `VITE_SV_SITE_ROUTING=hash` lets a plain static file server serve every route. */
const history = isHashRouting ? hashHistory() : browserHistory();

/**
 * The app's own routes come first; every other path is a page of the site manifest (resolved in
 * `routes/page.tsx` from the manifest, so the route table needs no rebuild when pages change).
 */
export const Router = createRouter({
  history,
  base: routerBase,
  routes: [
    { path: "/", component: Home },
    ...(Gallery ? [{ path: "/gallery", component: Gallery }] : []),
    { path: "/login", component: Login },
    { path: "/records/:binding", component: List },
    { path: "/records/:binding/:id", component: Record },
    {
      path: "/records/:binding/:id/edit",
      component: lazy(async () => ({ default: (await import("./routes/record")).EditRoute })),
    },
    { path: "/mine/~all", component: AllMine },
    { path: "/mine/:binding", component: Mine },
    { path: "/operator/:binding", component: Operator },
    { path: "/p/:slug", component: SitePage },
    { path: "*404", component: SitePage },
  ],
});

function navLabel(page: ManifestPage, locale: string): string | null {
  const nav = page.nav;
  if (nav === null || nav === undefined) return null;
  if (typeof nav === "string") return nav;
  if ("label" in nav || "position" in nav) {
    const label = (nav as { label?: string | Record<string, string> }).label;
    return label ? pickText(label, locale) : page.route;
  }
  return pickText(nav as Record<string, string>, locale);
}

function navPosition(page: ManifestPage): number {
  const nav = page.nav;
  return nav && typeof nav === "object" && "position" in nav ? Number(nav.position ?? 0) : 0;
}

interface NavEntry {
  href: string;
  /** App route compared with the current location for `aria-current`. */
  route: string;
  label: string;
}

const NAV_LINK =
  "inline-flex items-center border-0 border-b-2 border-transparent no-underline text-secondary hover:text-text aria-[current=page]:border-primary aria-[current=page]:font-medium aria-[current=page]:text-text pointer-coarse:min-h-[44px]";

const SHEET_LINK =
  "inline-flex min-h-[44px] items-center rounded-button px-3 no-underline text-secondary hover:text-text aria-[current=page]:bg-selected aria-[current=page]:font-medium aria-[current=page]:text-text";

function Header(): JSX.Element {
  const site = useSite();
  const location = useLocation();
  const [menuOpen, setMenuOpen] = createSignal(false);
  const entries = (): NavEntry[] => {
    const manifest = site.manifest();
    if (!manifest) return [];
    const pages = manifest.pages
      .map((page) => ({ page, label: navLabel(page, site.locale) }))
      .filter((entry): entry is { page: ManifestPage; label: string } => entry.label !== null)
      .sort((a, b) => navPosition(a.page) - navPosition(b.page))
      .map((entry) => ({
        href: withBase(entry.page.route),
        route: entry.page.route,
        label: entry.label,
      }));
    const readable = manifest.bindings.filter((binding) => binding.visitor.read_fields.length);
    // A binding key cannot contain "~". Keep the standalone /mine path free for site pages.
    const [first] = readable;
    const mineRoute = first && readable.length === 1 ? `/mine/${first.key}` : "/mine/~all";
    const mine =
      readable.length && !pages.some((page) => page.route === mineRoute)
        ? [{ href: withBase(mineRoute), route: mineRoute, label: site.t("nav.mine") }]
        : [];
    const operator = manifest.operator
      ? manifest.bindings
          .filter((binding) => binding.operator)
          .map((binding) => ({
            href: withBase(`/operator/${binding.key}`),
            route: `/operator/${binding.key}`,
            label: bindingLabel(binding, binding.key, site.locale),
          }))
      : [];
    return [...pages, ...mine, ...operator];
  };
  const current = (route: string) =>
    stripBase(location.pathname).replace(/\/+$/, "") === route.replace(/\/+$/, "")
      ? "page"
      : undefined;
  const logout = async () => {
    try {
      await site.client.logout();
    } finally {
      await site.reload();
      assignRoute("/");
    }
  };
  const accountLabel = () =>
    site.manifest()?.operator?.display_name ||
    site.manifest()?.visitor_email ||
    (site.manifest()?.visitor_account ? site.t("account.signedIn") : "");
  const account = (): JSX.Element => (
    <Show
      when={site.manifest()?.operator || site.manifest()?.visitor_account}
      fallback={
        <a href={withBase("/login")} class={`${NAV_LINK} text-button`}>
          {site.t("nav.login")}
        </a>
      }
    >
      <span class="flex items-center gap-2 text-small">
        <Show when={accountLabel()}>
          <span class="truncate max-w-44 text-secondary">{accountLabel()}</span>
        </Show>
        <Button variant="ghost" size="sm" onClick={() => void logout()}>
          {site.t("nav.logout")}
        </Button>
      </span>
    </Show>
  );
  return (
    <header class="flex items-center justify-between gap-3 border-b border-line bg-nav px-4 min-h-14 sm:px-6 sm:gap-4">
      <nav class="flex min-w-0 items-center gap-5 text-button" aria-label={site.t("nav.menu")}>
        <a
          href={withBase("/")}
          class="inline-flex items-center truncate font-semibold text-text no-underline pointer-coarse:min-h-[44px]"
        >
          {pickText(site.manifest()?.site.title, site.locale) || "Sylvode"}
        </a>
        <div class="hidden items-center gap-5 sm:flex">
          <For each={entries()}>
            {(entry) => (
              <a href={entry.href} class={NAV_LINK} aria-current={current(entry.route)}>
                {entry.label}
              </a>
            )}
          </For>
        </div>
      </nav>
      <div class="flex shrink-0 items-center gap-2 sm:gap-3">
        <Show when={import.meta.env.VITE_SV_SITE_MOCK === "1"}>
          <span
            class="hidden text-meta text-warning bg-warning-bg rounded-chip px-2 sm:inline"
            data-mock-banner
          >
            {site.t("app.mock")}
          </span>
        </Show>
        <div class="hidden sm:block">{account()}</div>
        <ThemeToggle />
        <div class="sm:hidden">
          <Modal
            open={menuOpen()}
            onOpenChange={setMenuOpen}
            title={site.t("nav.menu")}
            trigger={
              <Button variant="ghost" size="sm" aria-label={site.t("nav.menu")}>
                <Icon icon={Menu} />
              </Button>
            }
          >
            <nav class="flex flex-col" aria-label={site.t("nav.menu")}>
              <For each={entries()}>
                {(entry) => (
                  <a
                    href={entry.href}
                    class={SHEET_LINK}
                    aria-current={current(entry.route)}
                    onClick={() => setMenuOpen(false)}
                  >
                    {entry.label}
                  </a>
                )}
              </For>
            </nav>
            <div class="mt-4 border-t border-line pt-4">{account()}</div>
          </Modal>
        </div>
      </div>
    </header>
  );
}

function Confirm(): JSX.Element {
  const site = useSite();
  return (
    <ConfirmHost confirmLabel={site.t("layout.confirm")} cancelLabel={site.t("layout.cancel")} />
  );
}

function Shell(props: { children?: JSX.Element }): JSX.Element {
  const slug = resolveSlug();
  return (
    <div class="min-h-screen flex flex-col">
      <Show
        when={slug}
        fallback={
          <main class="flex-1 w-full max-w-5xl mx-auto px-6 py-8">
            <p>{translate(detectLocale(), "app.noSite")}</p>
          </main>
        }
      >
        {(value) => (
          <SiteProvider slug={value()}>
            <Header />
            <main class="flex-1 w-full max-w-5xl mx-auto px-6 py-8">{props.children}</main>
            <Confirm />
          </SiteProvider>
        )}
      </Show>
      <Toaster />
    </div>
  );
}

export function App(): JSX.Element {
  return <Router>{(props) => <Shell>{props.children}</Shell>}</Router>;
}
