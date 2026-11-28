import { createSignal } from "solid-js";

/** `system` follows the OS and leaves `data-theme` unset (tokens.css reads `prefers-color-scheme`). */
export type ThemePreference = "system" | "light" | "dark";

const KEY = "sv-site-theme";
const ORDER: ThemePreference[] = ["system", "light", "dark"];

function parse(value: unknown): ThemePreference | null {
  return value === "system" || value === "light" || value === "dark" ? value : null;
}

function stored(): ThemePreference | null {
  try {
    return parse(localStorage.getItem(KEY));
  } catch {
    return null;
  }
}

const query = window.matchMedia("(prefers-color-scheme: dark)");
const [systemDark, setSystemDark] = createSignal(query.matches);
query.addEventListener("change", () => setSystemDark(() => query.matches));

/*
 * Signals commit on the next flush, so the DOM is updated from these plain mirrors, never by reading
 * a signal right after setting it.
 */
let choiceNow: ThemePreference | null = stored();
let defaultNow: ThemePreference = "system";

/** The visitor's own choice (null until they pick one); it always wins over the site default. */
const [choice, setChoice] = createSignal<ThemePreference | null>(choiceNow);
/** `manifest.site.theme`, applied only while the visitor has not chosen. */
const [siteDefault, setSiteDefault] = createSignal<ThemePreference>(defaultNow);

/** What is in effect: the visitor's choice, else the site default. */
export function themePreference(): ThemePreference {
  return choice() ?? siteDefault();
}

/** The theme actually shown (`light` or `dark`), reactive to the choice and to the OS setting. */
export function resolvedTheme(): "light" | "dark" {
  const preference = themePreference();
  if (preference === "system") return systemDark() ? "dark" : "light";
  return preference;
}

function applyToDocument(): void {
  const preference = choiceNow ?? defaultNow;
  if (preference === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = preference;
}

/** The site's default theme from the manifest; unknown values mean `system`. */
export function setSiteTheme(value: unknown): void {
  defaultNow = parse(value) ?? "system";
  setSiteDefault(() => defaultNow);
  applyToDocument();
}

/** The visitor picks a theme; the choice is remembered when storage allows. */
export function chooseTheme(next: ThemePreference): void {
  choiceNow = next;
  setChoice(() => next);
  try {
    localStorage.setItem(KEY, next);
  } catch {
    // storage may be unavailable; the choice then lasts for this page view only
  }
  applyToDocument();
}

/** The preference after `current` in the cycle system, light, dark. */
export function nextTheme(current: ThemePreference): ThemePreference {
  return ORDER[(ORDER.indexOf(current) + 1) % ORDER.length] ?? "system";
}
