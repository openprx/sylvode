import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import { ErrorNotice } from "../components/error-notice";
import { PageTitle } from "../components/page-title";
import { Button, Card, Input } from "../components/ui";
import { useAppNavigate } from "../lib/base";
import { createCountdown } from "../lib/countdown";
import { type Failure, failureOf, waitSeconds } from "../lib/errors";
import { useSite } from "../lib/site/store";

/** Visitor & operator sign in; defaults to visitor sign in with a subtle switch for operators. */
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
    <section class="max-w-sm mx-auto flex flex-col gap-4">
      <PageTitle title={title()} />
      <h1 class="text-page font-semibold m-0">{title()}</h1>
      <Show when={registered()}>
        <p role="status" class="m-0 text-small text-secondary">
          {site.t("account.signInAfterRegistration")}
        </p>
      </Show>
      <Card>
        <form class="flex flex-col gap-3" onSubmit={submit}>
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
                <p class="text-small text-danger m-0" role="alert">
                  {site.t("login.badCredentials")}
                </p>
              </Show>
            )}
          </Show>
          <Button
            type="submit"
            disabled={countdown.left() > 0}
            busy={busy()}
            busyLabel={site.t("login.signingIn")}
          >
            {mode() === "register" ? site.t("account.register") : site.t("login.submit")}
          </Button>
        </form>
      </Card>
      <div class="flex flex-col items-start gap-2 text-small">
        <Show when={mode() === "login"}>
          <button
            type="button"
            disabled={busy()}
            class="cursor-pointer border-0 bg-transparent p-0 text-primary underline"
            onClick={() => switchMode("register")}
          >
            {site.t("account.switchToRegister")}
          </button>
        </Show>
        <Show when={mode() === "register"}>
          <button
            type="button"
            disabled={busy()}
            class="cursor-pointer border-0 bg-transparent p-0 text-primary underline"
            onClick={() => switchMode("login")}
          >
            {site.t("account.switchToLogin")}
          </button>
        </Show>
        <button
          type="button"
          disabled={busy()}
          class="cursor-pointer border-0 bg-transparent p-0 text-secondary underline hover:text-text"
          onClick={() => switchMode(mode() === "operator" ? "login" : "operator")}
        >
          {mode() === "operator" ? site.t("account.visitorLink") : site.t("account.operatorLink")}
        </button>
      </div>
    </section>
  );
}
