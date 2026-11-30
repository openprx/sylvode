import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import { ErrorNotice } from "../components/error-notice";
import { PageTitle } from "../components/page-title";
import { Button, Card, Input } from "../components/ui";
import { useAppNavigate } from "../lib/base";
import { createCountdown } from "../lib/countdown";
import { type Failure, failureOf, waitSeconds } from "../lib/errors";
import { useSite } from "../lib/site/store";

/** Operator sign in (`POST /auth/operator/login`); the cookie `sv_site_op` is set by the server. */
export default function Login(): JSX.Element {
  const site = useSite();
  const [mode, setMode] = createSignal<"operator" | "login" | "register">("operator");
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

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    setBusy(true);
    setError(() => null);
    try {
      const m = mode();
      if (m === "operator") await site.client.login(email(), password());
      else await site.client.visitorAuth(m, email(), password());
      setPassword("");
      if (m === "register") {
        setMode("login");
        setRegistered(true);
        return;
      }
      await site.reload();
      if (m !== "operator") {
        navigate("/");
        return;
      }
      const first = site.manifest()?.bindings.find((binding) => binding.operator);
      navigate(first ? `/operator/${first.key}` : "/");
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
      <label>
        <select
          class="rounded-input border border-line bg-input p-2"
          disabled={busy()}
          aria-label={title()}
          value={mode()}
          onChange={(e) => {
            setMode(e.currentTarget.value as "operator" | "login" | "register");
            setRegistered(false);
            setError(null);
          }}
        >
          <option value="operator">{site.t("login.title")}</option>
          <option value="login">{site.t("account.login")}</option>
          <option value="register">{site.t("account.register")}</option>
        </select>
      </label>
      <Show when={registered()}>
        <p role="status">{site.t("account.signInAfterRegistration")}</p>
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
    </section>
  );
}
