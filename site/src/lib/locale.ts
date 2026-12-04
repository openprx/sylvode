export type SiteLocale =
  | "zh"
  | "zh-TW"
  | "en"
  | "ja"
  | "ko"
  | "es"
  | "fr"
  | "de"
  | "pt-BR"
  | "ru"
  | "ar"
  | "hi"
  | "id"
  | "vi"
  | "th";

export type SiteDirection = "ltr" | "rtl";

export interface SiteLocaleMeta {
  readonly code: SiteLocale;
  readonly nativeName: string;
  readonly englishName: string;
  readonly dir: SiteDirection;
  readonly fallback: readonly SiteLocale[];
}

export const SITE_LOCALES: readonly SiteLocaleMeta[] = [
  {
    code: "zh",
    nativeName: "简体中文",
    englishName: "Chinese (Simplified)",
    dir: "ltr",
    fallback: ["zh", "en"],
  },
  {
    code: "zh-TW",
    nativeName: "繁體中文",
    englishName: "Chinese (Traditional)",
    dir: "ltr",
    fallback: ["zh-TW", "zh", "en"],
  },
  {
    code: "en",
    nativeName: "English",
    englishName: "English",
    dir: "ltr",
    fallback: ["en"],
  },
  {
    code: "ja",
    nativeName: "日本語",
    englishName: "Japanese",
    dir: "ltr",
    fallback: ["ja", "en"],
  },
  {
    code: "ko",
    nativeName: "한국어",
    englishName: "Korean",
    dir: "ltr",
    fallback: ["ko", "en"],
  },
  {
    code: "es",
    nativeName: "Español",
    englishName: "Spanish",
    dir: "ltr",
    fallback: ["es", "en"],
  },
  {
    code: "fr",
    nativeName: "Français",
    englishName: "French",
    dir: "ltr",
    fallback: ["fr", "en"],
  },
  {
    code: "de",
    nativeName: "Deutsch",
    englishName: "German",
    dir: "ltr",
    fallback: ["de", "en"],
  },
  {
    code: "pt-BR",
    nativeName: "Português (Brasil)",
    englishName: "Portuguese (Brazil)",
    dir: "ltr",
    fallback: ["pt-BR", "en"],
  },
  {
    code: "ru",
    nativeName: "Русский",
    englishName: "Russian",
    dir: "ltr",
    fallback: ["ru", "en"],
  },
  {
    code: "ar",
    nativeName: "العربية",
    englishName: "Arabic",
    dir: "rtl",
    fallback: ["ar", "en"],
  },
  {
    code: "hi",
    nativeName: "हिन्दी",
    englishName: "Hindi",
    dir: "ltr",
    fallback: ["hi", "en"],
  },
  {
    code: "id",
    nativeName: "Bahasa Indonesia",
    englishName: "Indonesian",
    dir: "ltr",
    fallback: ["id", "en"],
  },
  {
    code: "vi",
    nativeName: "Tiếng Việt",
    englishName: "Vietnamese",
    dir: "ltr",
    fallback: ["vi", "en"],
  },
  {
    code: "th",
    nativeName: "ภาษาไทย",
    englishName: "Thai",
    dir: "ltr",
    fallback: ["th", "en"],
  },
] as const;

const META_BY_CODE = new Map<string, SiteLocaleMeta>(
  SITE_LOCALES.map((entry) => [entry.code, entry]),
);

const CODE_BY_LOWER = new Map<string, SiteLocale>(
  SITE_LOCALES.map((entry) => [entry.code.toLowerCase(), entry.code]),
);

const TRADITIONAL_CHINESE_TAGS = new Set([
  "zh-tw",
  "zh-hk",
  "zh-mo",
  "zh-hant",
  "zh-hant-tw",
  "zh-hant-hk",
  "zh-hant-mo",
]);

export function isSupportedSiteLocale(lang: string | null | undefined): lang is SiteLocale {
  return typeof lang === "string" && META_BY_CODE.has(lang);
}

export function normalizeSiteLocale(
  lang: string | null | undefined,
  fallback: SiteLocale = "en",
): SiteLocale {
  if (!lang) return fallback;
  const cleaned = lang.trim().replace(/_/g, "-");
  if (!cleaned) return fallback;

  const lower = cleaned.toLowerCase();
  const exact = CODE_BY_LOWER.get(lower);
  if (exact) return exact;

  if (TRADITIONAL_CHINESE_TAGS.has(lower)) return "zh-TW";
  if (lower === "pt" || lower.startsWith("pt-")) return "pt-BR";

  const primary = lower.split("-")[0] ?? "";
  const primaryMatch = CODE_BY_LOWER.get(primary);
  if (primaryMatch) return primaryMatch;

  return fallback;
}

export function getSiteLocaleMeta(lang: string | null | undefined): SiteLocaleMeta | undefined {
  if (!lang) return undefined;
  const exact = META_BY_CODE.get(lang);
  if (exact) return exact;
  const lower = lang.trim().replace(/_/g, "-").toLowerCase();
  if (TRADITIONAL_CHINESE_TAGS.has(lower)) return META_BY_CODE.get("zh-TW");
  const primary = lower.split("-")[0] ?? "";
  const matched = CODE_BY_LOWER.get(lower) ?? CODE_BY_LOWER.get(primary);
  return matched ? META_BY_CODE.get(matched) : undefined;
}

export function isRtlLocale(lang: string | null | undefined): boolean {
  return getSiteLocaleMeta(lang)?.dir === "rtl";
}

export function getSiteLocaleFallbackChain(lang: string | null | undefined): readonly SiteLocale[] {
  const meta = getSiteLocaleMeta(lang);
  return meta ? meta.fallback : ["en"];
}

/** Applies `<html lang="..." dir="ltr|rtl">` in the browser for the given BCP-47 locale. */
export function applyDocumentLocale(lang: string): SiteLocale {
  const normalized = normalizeSiteLocale(lang, "en");
  try {
    if (typeof document !== "undefined" && document.documentElement) {
      document.documentElement.lang = normalized;
      document.documentElement.dir = isRtlLocale(normalized) ? "rtl" : "ltr";
    }
  } catch {
    // non-browser environment
  }
  return normalized;
}

/**
 * Detects the active site locale from:
 * 1. `?lang=<bcp47>` query parameter,
 * 2. leading locale path segment (`/<bcp47>/...`),
 * 3. `navigator.languages` / `navigator.language`,
 * falling back to `"en"`.
 */
export function detectSiteLocale(): SiteLocale {
  try {
    const param = new URLSearchParams(window.location.search).get("lang");
    if (param) {
      const normalized = normalizeSiteLocale(param, "en");
      if (getSiteLocaleMeta(param)) return normalized;
    }
    const firstSegment = window.location.pathname.replace(/^\/+/, "").split("/")[0];
    if (firstSegment && getSiteLocaleMeta(firstSegment)) {
      return normalizeSiteLocale(firstSegment, "en");
    }
  } catch {
    // no window.location
  }
  try {
    const candidates = navigator.languages?.length ? navigator.languages : [navigator.language];
    for (const tag of candidates) {
      if (tag && getSiteLocaleMeta(tag)) {
        return normalizeSiteLocale(tag, "en");
      }
    }
  } catch {
    // no navigator
  }
  return "en";
}
