import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";
import { Button, Modal } from "./ui";

interface Pending {
  message: string;
  resolve: (ok: boolean) => void;
}

const [pending, setPending] = createSignal<Pending | null>(null);

/** Asks the visitor to confirm an action; resolves false on cancel. */
export function confirmAction(message: string): Promise<boolean> {
  return new Promise((resolve) => {
    setPending(() => ({ message, resolve }));
  });
}

function settle(ok: boolean): void {
  const current = pending();
  setPending(() => null);
  current?.resolve(ok);
}

/** Mount once near the app root. */
export function ConfirmHost(props: { confirmLabel: string; cancelLabel: string }): JSX.Element {
  return (
    <Modal
      size="sm"
      open={pending() !== null}
      onOpenChange={(open) => !open && settle(false)}
      title={pending()?.message ?? ""}
      footer={
        <>
          <Button variant="secondary" onClick={() => settle(false)}>
            {props.cancelLabel}
          </Button>
          <Button onClick={() => settle(true)}>{props.confirmLabel}</Button>
        </>
      }
    />
  );
}
