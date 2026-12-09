import { browserHistory, createRouter, hashHistory, useLocation } from "@solidjs/router";
import type { JSX } from "@solidjs/web";
import { LogOut, Menu, User } from "lucide";
import { createSignal, For, lazy, Show } from "solid-js";
import { ConfirmHost } from "./components/confirm";
import { Button, Icon, Modal, ThemeToggle, Toaster } from "./components/ui";
import { assignRoute, isHashRouting, routerBase, stripBase, withBase } from "./lib/base";
import { bindingLabel, detectLocale, pickText, translate } from "./lib/i18n";
import { applyDocumentLocale, detectSiteLocale } from "./lib/locale";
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
  "inline-flex items-center rounded-full px-3.5 py-1.5 text-small font-medium no-underline text-secondary transition-colors hover:bg-hover hover:text-text aria-[current=page]:bg-surface-white aria-[current=page]:text-text aria-[current=page]:shadow-card aria-[current=page]:ring-1 aria-[current=page]:ring-line pointer-coarse:min-h-[44px]";

const SHEET_LINK =
  "inline-flex min-h-[44px] items-center rounded-lg px-3.5 no-underline text-body text-secondary transition-colors hover:bg-hover hover:text-text aria-[current=page]:bg-selected aria-[current=page]:font-medium aria-[current=page]:text-text";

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
  const siteTitle = () => pickText(site.manifest()?.site.title, site.locale) || "Sylvode";
  const brandInitial = () => siteTitle().trim().charAt(0).toUpperCase() || "S";
  const accountLabel = () =>
    site.manifest()?.operator?.display_name ||
    site.manifest()?.visitor_email ||
    (site.manifest()?.visitor_account ? site.t("account.signedIn") : "");
  const account = (): JSX.Element => (
    <Show
      when={site.manifest()?.operator || site.manifest()?.visitor_account}
      fallback={
        <a
          href={withBase("/login")}
          class="inline-flex h-[var(--rf-control-height-sm)] items-center justify-center rounded-full bg-primary px-4 text-small font-medium text-on-primary no-underline transition-opacity hover:opacity-90"
        >
          {site.t("nav.login")}
        </a>
      }
    >
      <div class="flex flex-wrap items-center gap-2 text-small">
        <Show when={accountLabel()}>
          <span class="inline-flex max-w-48 items-center gap-1.5 rounded-full border border-line bg-surface-white px-3 py-1 text-small text-text shadow-card">
            <Icon icon={User} size={14} class="shrink-0 text-secondary" />
            <span class="truncate">{accountLabel()}</span>
          </span>
        </Show>
        <Button variant="ghost" size="sm" onClick={() => void logout()}>
          <Icon icon={LogOut} size={14} />
          {site.t("nav.logout")}
        </Button>
      </div>
    </Show>
  );
  return (
    <header class="sticky top-0 z-30 border-b border-line bg-nav/85 backdrop-blur-md">
      <div class="mx-auto flex min-h-16 w-full max-w-6xl items-center justify-between gap-3 px-4 sm:gap-4 sm:px-6">
        <a
          href={withBase("/")}
          class="inline-flex min-w-0 shrink-0 items-center gap-2.5 font-semibold tracking-tight text-text no-underline pointer-coarse:min-h-[44px]"
        >
          <span
            aria-hidden="true"
            class="grid size-8 shrink-0 place-items-center rounded-lg bg-primary text-small font-semibold text-on-primary"
          >
            {brandInitial()}
          </span>
          <span class="truncate text-subheading">{siteTitle()}</span>
        </a>
        <nav
          class="hidden min-w-0 flex-1 items-center justify-center gap-1 sm:flex"
          aria-label={site.t("nav.menu")}
        >
          <For each={entries()}>
            {(entry) => (
              <a href={entry.href} class={NAV_LINK} aria-current={current(entry.route)}>
                {entry.label}
              </a>
            )}
          </For>
        </nav>
        <div class="flex shrink-0 items-center gap-2 sm:gap-2.5">
          <Show when={import.meta.env.VITE_SV_SITE_MOCK === "1"}>
            <span
              class="hidden rounded-full border border-warning/25 bg-warning-bg px-2.5 py-0.5 text-meta font-medium text-warning sm:inline-flex"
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
              <nav class="flex flex-col gap-1" aria-label={site.t("nav.menu")}>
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
      </div>
    </header>
  );
}

function Footer(): JSX.Element {
  const site = useSite();
  const title = () => pickText(site.manifest()?.site.title, site.locale) || "Sylvode";
  return (
    <footer class="mt-auto border-t border-line bg-nav/60">
      <div class="mx-auto flex w-full max-w-6xl flex-wrap items-center justify-between gap-3 px-4 py-6 text-small text-secondary sm:px-6">
        <span class="font-medium text-text">{title()}</span>
        <span class="text-meta text-secondary">{site.t("footer.poweredBy")}</span>
      </div>
    </footer>
  );
}

function Confirm(): JSX.Element {
  const site = useSite();
  return (
    <ConfirmHost confirmLabel={site.t("layout.confirm")} cancelLabel={site.t("layout.cancel")} />
  );
}

function Shell(props: { children?: JSX.Element }): JSX.Element {
  applyDocumentLocale(detectSiteLocale());
  const slug = resolveSlug();
  return (
    <div class="min-h-screen flex flex-col">
      <Show
        when={slug}
        fallback={
          <main class="mx-auto w-full max-w-6xl flex-1 px-4 py-8 sm:px-6 sm:py-10">
            <div class="mx-auto max-w-md rounded-xl border border-line bg-surface-white p-6 text-center shadow-card">
              <p class="m-0 text-small text-secondary">{translate(detectLocale(), "app.noSite")}</p>
            </div>
          </main>
        }
      >
        {(value) => (
          <SiteProvider slug={value()}>
            <Header />
            <main class="mx-auto w-full max-w-6xl flex-1 px-4 py-6 sm:px-6 sm:py-8">
              {props.children}
            </main>
            <Footer />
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
