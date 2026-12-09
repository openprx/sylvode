/**
 * Every built-in CLI preset (and any valid custom CLI configured on the runner) may use the tmux
 * channel. A project may hold any number of tmux connections for one CLI, and a bot may hold them
 * in several projects.
 */
import { CLIS, CLI_LAUNCH_COMMANDS, isBuiltinCli, isValidCli, type Cli } from './wire';

/** The built-in CLIs that can run in a tmux session. */
export const TMUX_CLIS: readonly Cli[] = CLIS;

/** The CLI cannot run in a tmux session at all. */
export type TmuxBlock = { kind: 'cli' };

/** Why the tmux option is not available to a connection that runs `cli`, `null` when it is. */
export function tmuxBlock(cli: Cli): TmuxBlock | null {
	return isValidCli(cli) ? null : { kind: 'cli' };
}

/** The attach command of a session, as typed on the runner machine. */
export function attachCommand(session: string): string {
	return `tmux attach -t ${session}`;
}

/** The text of the reason a tmux option is off. */
export type Translate = (key: string, values?: Record<string, string>) => string;

export function blockReason(_block: TmuxBlock, translate: Translate): string {
	return translate('execution.connection.advanced.channel.onlyTmuxClis');
}

type FormatTranslate = (key: string, options?: { values?: Record<string, string> }) => string;

/** Localized label for a built-in CLI preset, or the raw identifier for a custom CLI. */
export function cliDisplayName(cli: string, translate: FormatTranslate): string {
	return isBuiltinCli(cli) ? translate(`execution.connection.cli.${cli}`) : cli;
}

const DEDICATED_BEHAVIOUR_CLIS = new Set(['claude', 'codex', 'opencode', 'agy', 'prx']);

/** Localized tmux launch behaviour copy for any built-in preset or custom CLI. */
export function tmuxBehaviourCopy(cli: string, translate: FormatTranslate): string {
	if (DEDICATED_BEHAVIOUR_CLIS.has(cli)) {
		return translate(`execution.connection.tmux.behaviour.${cli}`);
	}
	const command = isBuiltinCli(cli) ? CLI_LAUNCH_COMMANDS[cli] : cli;
	return translate('execution.connection.tmux.behaviour.generic', { values: { command } });
}
