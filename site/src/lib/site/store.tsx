import type { JSX } from "@solidjs/web";
import {
  type Accessor,
  createContext,
  createMemo,
  createSignal,
  onSettled,
  Show,
  useContext,
} from "solid-js";
import { detectLocale, type Locale, type MessageKey, syncDocumentLang, translate } from "../i18n";
import type { Viewer } from "../layout/types";
import { resolvedTheme, setSiteTheme } from "../theme";
import { type SiteClient, siteClient } from "./client";
import type { Manifest } from "./types";

export type ManifestStatus = "loading" | "ready" | "error";

export interface SiteContextValue {
  slug: string;
  client: SiteClient;
  locale: Locale;
  t: (key: MessageKey, values?: Record<string, string | number>) => string;
  manifest: Accessor<Manifest | undefined>;
  status: Accessor<ManifestStatus>;
  /** Refetches the manifest (after login or logout the visible pages change). */
  reload: () => Promise<void>;
  viewer: Accessor<Viewer>;
}

const SiteContext = createContext<SiteContextValue>();

export function useSite(): SiteContextValue {
  return useContext(SiteContext);
}

const SLUG_KEY = "sv-site-slug";

/**
 * The site slug: build-time `VITE_SV_SITE_SLUG`, else `?site=<slug>` (remembered for the tab
 * session). The site is chosen by the deployment, never by a path the visitor controls.
 */
export function resolveSlug(): string | null {
  const fixed = import.meta.env.VITE_SV_SITE_SLUG;
  if (fixed) return fixed;
  try {
    const param = new URLSearchParams(window.location.search).get("site");
    if (param && /^[a-z0-9][a-z0-9-]{1,39}$/.test(param)) {
      sessionStorage.setItem(SLUG_KEY, param);
      return param;
    }
    return sessionStorage.getItem(SLUG_KEY);
  } catch {
    return null;
  }
}

export function SiteProvider(props: { slug: string; children?: JSX.Element }): JSX.Element {
  const client = siteClient(props.slug);
  const locale = detectLocale();
  syncDocumentLang(locale);
  const [manifest, setManifest] = createSignal<Manifest | undefined>(undefined);
  const [status, setStatus] = createSignal<ManifestStatus>("loading");

  const reload = async (): Promise<void> => {
    try {
      const next = await client.manifest();
      setManifest(() => next);
      setSiteTheme(next.site.theme);
      setStatus("ready");
    } catch {
      setStatus("error");
    }
  };
  onSettled(() => {
    void reload();
  });

  const viewer = createMemo<Viewer>(() => {
    const operator = manifest()?.operator;
    return {
      id: operator?.user_id ?? "",
      role: operator ? operator.role : "site_visitor",
      locale,
      theme: resolvedTheme(),
    };
  });

  const value: SiteContextValue = {
    slug: props.slug,
    client,
    locale,
    t: (key, values) => translate(locale, key, values),
    manifest,
    status,
    reload,
    viewer,
  };
  return <SiteContext value={value}>{props.children}</SiteContext>;
}

/** Renders `children` once the manifest is available; loading and error states otherwise. */
export function ManifestGate(props: {
  children: (manifest: Manifest) => JSX.Element;
}): JSX.Element {
  const site = useSite();
  return (
    <>
      <Show when={site.status() === "loading" && !site.manifest()}>
        <div
          class="flex flex-col gap-6"
          role="status"
          aria-busy="true"
          data-manifest-state="loading"
        >
          <span class="sr-only">{site.t("app.loading")}</span>
          <div aria-hidden="true" class="flex flex-col gap-2">
            <div class="h-7 w-48 max-w-full rounded-lg site-skeleton" />
            <div class="h-4 w-72 max-w-full rounded-md site-skeleton" />
          </div>
          <div aria-hidden="true" class="grid grid-cols-1 gap-5 sm:grid-cols-2 lg:grid-cols-3">
            <div class="h-52 rounded-xl border border-line bg-surface-white p-4">
              <div class="h-28 w-full rounded-lg site-skeleton" />
              <div class="mt-3 h-4 w-2/3 rounded-md site-skeleton" />
            </div>
            <div class="h-52 rounded-xl border border-line bg-surface-white p-4">
              <div class="h-28 w-full rounded-lg site-skeleton" />
              <div class="mt-3 h-4 w-2/3 rounded-md site-skeleton" />
            </div>
            <div class="hidden h-52 rounded-xl border border-line bg-surface-white p-4 lg:block">
              <div class="h-28 w-full rounded-lg site-skeleton" />
              <div class="mt-3 h-4 w-2/3 rounded-md site-skeleton" />
            </div>
          </div>
        </div>
      </Show>
      <Show when={site.status() === "error" && !site.manifest()}>
        <div
          class="mx-auto flex max-w-md flex-col items-center gap-4 rounded-xl border border-danger/25 bg-danger-bg/70 p-6 text-center text-danger"
          role="alert"
        >
          <p class="m-0 text-body font-medium">{site.t("app.error")}</p>
          <button
            type="button"
            class="inline-flex h-[var(--rf-control-height-sm)] cursor-pointer items-center justify-center rounded-button border border-line-strong bg-surface-white px-4 text-small font-medium text-text hover:bg-hover"
            onClick={() => void site.reload()}
          >
            {site.t("app.retry")}
          </button>
        </div>
      </Show>
      <Show when={site.manifest()}>{(manifest) => props.children(manifest())}</Show>
    </>
  );
}
