import { tick } from 'svelte';

/**
 * The error messages of one form, by field key, for the field `error` props of `lib/ui`
 * (`TextField`, `Textarea`, `Select`, and the `Input` / `Select` / `Textarea` adapters).
 *
 * A validation failure is set on the field it names, never sent to the page-level message slot:
 * `errors.set('name', message)` puts the text under the field, and `focusFirstInvalid` moves focus
 * to the first marked field so the keyboard user lands on the problem. Clear a field's message in
 * its `oninput`, and all of them with `clear()` when the dialog opens.
 */
export class FieldErrors<K extends string = string> {
	#messages = $state<Partial<Record<K, string>>>({});

	/** The message for a field, or `undefined` (the shape the `error` props take). */
	get(key: K): string | undefined {
		return this.#messages[key];
	}

	set(key: K, message: string): void {
		this.#messages = { ...this.#messages, [key]: message };
	}

	/** Drops one field's message; without a key, all of them. */
	clear(key?: K): void {
		if (key === undefined) {
			this.#messages = {};
			return;
		}
		if (!(key in this.#messages)) return;
		const next = { ...this.#messages };
		delete next[key];
		this.#messages = next;
	}

	get any(): boolean {
		return Object.keys(this.#messages).length > 0;
	}
}

/**
 * Focuses the first field marked `aria-invalid` after the DOM has the new messages. By default it
 * looks in the topmost open dialog (the page behind a scrim is not the place to land), else in the
 * whole document. Call it right after setting errors on a submit attempt.
 */
export async function focusFirstInvalid(root?: ParentNode): Promise<void> {
	await tick();
	const dialogs = document.querySelectorAll('[data-ui-layer="dialog"]');
	const scope = root ?? dialogs[dialogs.length - 1] ?? document;
	scope.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
}
