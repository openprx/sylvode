import type { JSX } from "@solidjs/web";
import { Shield } from "lucide";
import { createSignal, Show } from "solid-js";
import { ErrorNotice } from "../components/error-notice";
import { PageTitle } from "../components/page-title";
import { Badge, Button, Card, Icon, Input } from "../components/ui";
import { useAppNavigate } from "../lib/base";
import { createCountdown } from "../lib/countdown";
import { type Failure, failureOf, waitSeconds } from "../lib/errors";
import { pickText } from "../lib/i18n";
import { useSite } from "../lib/site/store";

/** Visitor & operator sign in; centered auth card with Visitor/Register segmented tabs and an Operator footer switch. */
export default function Login(): JSX.Element {
  const site = useSite();
  const [mode, setMode] = createSignal<"login" | "register" | "operator">("login");
  const title = () =>
    site.t(
      mode() === "operator"
        ? "login.title"
        : mode() === "register"
          ? "account.register"
          : "account.login",
    );
  const subtitle = () =>
    site.t(
      mode() === "operator"
        ? "login.operatorSubtitle"
        : mode() === "register"
          ? "login.registerSubtitle"
          : "login.subtitle",
    );
  const siteTitle = () => pickText(site.manifest()?.site.title, site.locale) || "Sylvode";
  const navigate = useAppNavigate();
  const [email, setEmail] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [error, setError] = createSignal<Failure | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [registered, setRegistered] = createSignal(false);
  const countdown = createCountdown();

  const switchMode = (next: "login" | "register" | "operator") => {
    setMode(next);
    setRegistered(false);
    setError(null);
  };

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    setBusy(true);
    setError(() => null);
    try {
      const m = mode();
      const currentEmail = email();
      const currentPassword = password();
      if (m === "operator") {
        await site.client.login(currentEmail, currentPassword);
        setPassword("");
        await site.reload();
        const first = site.manifest()?.bindings.find((binding) => binding.operator);
        navigate(first ? `/operator/${first.key}` : "/");
        return;
      }
      if (m === "register") {
        await site.client.visitorAuth("register", currentEmail, currentPassword);
        try {
          await site.client.visitorAuth("login", currentEmail, currentPassword);
          setPassword("");
          await site.reload();
          navigate("/");
          return;
        } catch {
          setMode("login");
          setRegistered(true);
          return;
        }
      }
      await site.client.visitorAuth("login", currentEmail, currentPassword);
      setPassword("");
      await site.reload();
      navigate("/");
    } catch (failure) {
      const next = failureOf(failure);
      setError(() => next);
      const wait = waitSeconds(next);
      if (wait > 0) countdown.start(wait);
    } finally {
      setBusy(false);
    }
  };

  /** A wrong email or password is the visitor's to fix; every other failure uses the shared sentences. */
  const badCredentials = () => {
    const failure = error();
    return failure !== null && (failure.code === "login_failed" || failure.code === "http_401");
  };

  return (
    <section class="mx-auto flex w-full max-w-md flex-col gap-5 py-4 sm:py-8">
      <PageTitle title={title()} />
      <div class="flex flex-col items-center gap-2 text-center">
        <span class="text-small font-medium text-secondary">{siteTitle()}</span>
        <Show when={mode() === "operator"}>
          <Badge tone="info">
            <Icon icon={Shield} size={12} />
            {site.t("login.operatorBadge")}
          </Badge>
        </Show>
        <h1 class="m-0 text-page font-semibold tracking-tight text-text">{title()}</h1>
        <p class="m-0 max-w-sm text-small text-secondary">{subtitle()}</p>
      </div>

      <Card class="rounded-xl p-6 shadow-card">
        <Show when={mode() !== "operator"}>
          <div
            role="tablist"
            aria-label={title()}
            class="mb-2 grid grid-cols-2 gap-1 rounded-lg bg-surface p-1"
          >
            <button
              type="button"
              role="tab"
              aria-selected={mode() === "login" ? "true" : "false"}
              disabled={busy()}
              onClick={() => switchMode("login")}
              class={`cursor-pointer rounded-md border-0 px-3 py-2 text-small font-medium transition-all ${
                mode() === "login"
                  ? "bg-surface-white text-text shadow-card"
                  : "bg-transparent text-secondary hover:text-text"
              }`}
            >
              {site.t("login.visitorTab")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode() === "register" ? "true" : "false"}
              disabled={busy()}
              onClick={() => switchMode("register")}
              class={`cursor-pointer rounded-md border-0 px-3 py-2 text-small font-medium transition-all ${
                mode() === "register"
                  ? "bg-surface-white text-text shadow-card"
                  : "bg-transparent text-secondary hover:text-text"
              }`}
            >
              {site.t("login.registerTab")}
            </button>
          </div>
        </Show>

        <Show when={registered()}>
          <p
            role="status"
            class="m-0 rounded-lg border border-success/25 bg-success-bg px-3.5 py-2.5 text-small text-success"
          >
            {site.t("account.signInAfterRegistration")}
          </p>
        </Show>

        <form class="flex flex-col gap-4" onSubmit={submit}>
          <Input
            label={site.t("login.email")}
            type="email"
            name="email"
            autocomplete="username"
            inputmode="email"
            required
            value={email()}
            onChange={(value: string) => setEmail(value)}
          />
          <Input
            label={site.t("login.password")}
            type="password"
            name="password"
            autocomplete={mode() === "register" ? "new-password" : "current-password"}
            required
            value={password()}
            onChange={(value: string) => setPassword(value)}
          />
          <Show when={error()}>
            {(failure) => (
              <Show
                when={badCredentials()}
                fallback={
                  <ErrorNotice
                    failure={failure()}
                    liveSeconds={failure().retryAfter !== undefined ? countdown.left() : undefined}
                  />
                }
              >
                <p
                  class="m-0 rounded-lg border border-danger/25 bg-danger-bg px-3 py-2 text-small text-danger"
                  role="alert"
                >
                  {site.t("login.badCredentials")}
                </p>
              </Show>
            )}
          </Show>
          <Button
            type="submit"
            class="mt-1 w-full"
            disabled={countdown.left() > 0}
            busy={busy()}
            busyLabel={site.t("login.signingIn")}
          >
            {mode() === "register" ? site.t("account.register") : site.t("login.submit")}
          </Button>
        </form>
      </Card>

      <div class="flex items-center justify-center border-t border-line pt-4 text-small">
        <button
          type="button"
          disabled={busy()}
          class="cursor-pointer border-0 bg-transparent p-0 text-secondary underline-offset-4 transition-colors hover:text-text hover:underline"
          onClick={() => switchMode(mode() === "operator" ? "login" : "operator")}
        >
          {mode() === "operator" ? site.t("account.visitorLink") : site.t("account.operatorLink")}
        </button>
      </div>
    </section>
  );
}
