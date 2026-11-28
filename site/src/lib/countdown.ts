import { createSignal, onCleanup } from "solid-js";

/**
 * A once-per-second countdown in whole seconds (`Retry-After`). `start(n)` begins or restarts it,
 * `left()` is 0 when idle or finished. Stops with its owner.
 */
export function createCountdown(): { left: () => number; start: (seconds: number) => void } {
  const [left, setLeft] = createSignal(0);
  let remaining = 0;
  let timer: ReturnType<typeof setInterval> | undefined;
  const stop = () => {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
  };
  onCleanup(stop);
  return {
    left,
    start: (seconds) => {
      stop();
      remaining = Math.max(Math.ceil(seconds), 0);
      setLeft(() => remaining);
      if (remaining === 0) return;
      timer = setInterval(() => {
        remaining -= 1;
        setLeft(() => remaining);
        if (remaining <= 0) stop();
      }, 1000);
    },
  };
}
