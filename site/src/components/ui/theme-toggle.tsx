import type { JSX } from "@solidjs/web";
import { Monitor, Moon, Sun } from "lucide";
import { detectLocale, type MessageKey, translate } from "../../lib/i18n";
import { chooseTheme, nextTheme, type ThemePreference, themePreference } from "../../lib/theme";
import { Button } from "./button";
import { Icon } from "./icon";

const ICON = { system: Monitor, light: Sun, dark: Moon };
const NAME: Record<ThemePreference, MessageKey> = {
  system: "theme.system",
  light: "theme.light",
  dark: "theme.dark",
};

/** Three states in a cycle: system, light, dark. The icon shows the state in effect. */
export function ThemeToggle(): JSX.Element {
  const locale = detectLocale();
  const label = () =>
    translate(locale, "theme.cycle", {
      mode: translate(locale, NAME[themePreference()]),
      next: translate(locale, NAME[nextTheme(themePreference())]),
    });
  return (
    <Button
      variant="ghost"
      size="sm"
      aria-label={label()}
      title={label()}
      data-theme-preference={themePreference()}
      onClick={() => chooseTheme(nextTheme(themePreference()))}
    >
      <Icon icon={ICON[themePreference()]} />
    </Button>
  );
}
