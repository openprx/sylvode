import { useNavigate } from "@solidjs/router";
import { resolveSlug } from "./site/store";

/**
 * Deployment base of the app, from Vite's `base` (`VITE_SV_SITE_BASE`, default `/site/`).
 * Hash routing keeps every route inside the hash, so the router base is empty there.
 *
 * Same-origin mode (contract C3 §6.4, served at `mount_path`) selects the site with
 * `?site=<slug>` on that path (`/site/<route>?site=<slug>`). The slug is not a path
 * segment. A build that pins `VITE_SV_SITE_SLUG` is one site and carries no query.
 */
export const isHashRouting = import.meta.env.VITE_SV_SITE_ROUTING === "hash";

/** Router base without a trailing slash (`/site`); empty for hash routing or base `/`. */
export const routerBase: string = isHashRouting ? "" : import.meta.env.BASE_URL.replace(/\/+$/, "");

/** Query that must survive every in-app link: `site` on a shared deployment, and `lang` when set. */
function selectionSearch(extra: URLSearchParams): string {
  if (isHashRouting) {
    const own = extra.toString();
    return own ? `?${own}` : "";
  }
  const params = new URLSearchParams();
  if (!import.meta.env.VITE_SV_SITE_SLUG) {
    const slug = resolveSlug();
    if (slug) params.set("site", slug);
  }
  try {
    const lang = new URLSearchParams(window.location.search).get("lang");
    if (lang === "en" || lang === "zh") params.set("lang", lang);
  } catch {
    // no window (never in the browser)
  }
  for (const [key, value] of extra) params.set(key, value);
  const qs = params.toString();
  return qs ? `?${qs}` : "";
}

/** Prefix an app route (`/gallery`) with the base for use in `href` and full-page navigation. */
export function withBase(route: string): string {
  const raw = route.startsWith("/") ? route : `/${route}`;
  const hashAt = raw.indexOf("#");
  const beforeHash = hashAt < 0 ? raw : raw.slice(0, hashAt);
  const hash = hashAt < 0 ? "" : raw.slice(hashAt);
  const queryAt = beforeHash.indexOf("?");
  const path = queryAt < 0 ? beforeHash : beforeHash.slice(0, queryAt);
  const extra = new URLSearchParams(queryAt < 0 ? "" : beforeHash.slice(queryAt + 1));
  return `${routerBase}${path}${selectionSearch(extra)}${hash}`;
}

/** Native anchor target in either history mode. */
export function routeHref(route: string): string {
  const path = withBase(route);
  return isHashRouting ? `#${path}` : path;
}

/**
 * Full-page navigation. Hash routing keeps `?site=` on the document (the hash holds the
 * route); history routing carries it on the path `withBase` builds.
 */
export function assignRoute(route: string): void {
  if (isHashRouting && typeof window !== "undefined") {
    const path = withBase(route);
    window.location.assign(`${window.location.pathname}${window.location.search}#${path}`);
    return;
  }
  window.location.assign(withBase(route));
}

/** Remove the base from a router pathname so it can be compared with manifest routes. */
export function stripBase(pathname: string): string {
  if (routerBase && (pathname === routerBase || pathname.startsWith(`${routerBase}/`))) {
    return pathname.slice(routerBase.length) || "/";
  }
  return pathname || "/";
}

/**
 * Programmatic navigation inside the app. `@solidjs/router` treats a leading `/` as a full document
 * path and never adds its base, so every app path (`/operator/x`, a manifest route) goes through
 * `withBase` first. Use this instead of `useNavigate()` directly; with hash routing or base `/`
 * the prefix is empty and the path passes through unchanged.
 */
export function useAppNavigate(): (path: string) => void {
  const navigate = useNavigate();
  return (path) => navigate(withBase(path));
}
