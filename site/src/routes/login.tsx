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
  const navigate = useAppNavigate();
  const [email, setEmail] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [error, setError] = createSignal<Failure | null>(null);
  const [busy, setBusy] = createSignal(false);
  const countdown = createCountdown();

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    setBusy(true);
    setError(() => null);
    try {
      await site.client.login(email(), password());
      setPassword("");
      await site.reload();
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
      <PageTitle title={site.t("login.title")} />
      <h1 class="text-page font-semibold m-0">{site.t("login.title")}</h1>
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
            autocomplete="current-password"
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
            {site.t("login.submit")}
          </Button>
        </form>
      </Card>
    </section>
  );
}
