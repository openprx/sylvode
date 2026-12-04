import { getContext, setContext } from 'svelte';
import type { ShellState } from './shell-state.svelte';
import type { RailShortcuts } from './shortcuts.svelte';

export const SHELL_CONTEXT = 'sv-shell';
export const RAIL_SHORTCUTS_CONTEXT = 'sv-rail-shortcuts';

/** Called by the app layout during initialisation. */
export function provideShell(shell: ShellState): void {
	setContext(SHELL_CONTEXT, shell);
}

/** The shell state of the enclosing layout; null outside the app shell. */
export function getShell(): ShellState | null {
	try {
		return getContext<ShellState | undefined>(SHELL_CONTEXT) ?? null;
	} catch {
		return null;
	}
}

/** Called by AppShell to expose rail shortcuts to pages (e.g. 1-click issue pin). */
export function provideRailShortcuts(shortcuts: RailShortcuts): void {
	setContext(RAIL_SHORTCUTS_CONTEXT, shortcuts);
}

/** The rail shortcuts store of the enclosing shell; null outside the app shell. */
export function getRailShortcuts(): RailShortcuts | null {
	try {
		return getContext<RailShortcuts | undefined>(RAIL_SHORTCUTS_CONTEXT) ?? null;
	} catch {
		return null;
	}
}
