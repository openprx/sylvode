-- All four runner CLIs (claude, codex, opencode, agy) are supported on both the tmux and headless
-- channels. Replaces pbc_cli_check (0114) and pbc_tmux_cli_check (0130). Idempotent.
ALTER TABLE project_bot_connections DROP CONSTRAINT IF EXISTS pbc_cli_check;
ALTER TABLE project_bot_connections ADD CONSTRAINT pbc_cli_check
  CHECK (cli IN ('claude', 'codex', 'opencode', 'agy'));

ALTER TABLE project_bot_connections DROP CONSTRAINT IF EXISTS pbc_tmux_cli_check;
ALTER TABLE project_bot_connections ADD CONSTRAINT pbc_tmux_cli_check
  CHECK (channel <> 'tmux' OR cli IN ('claude', 'codex', 'opencode', 'agy'));
