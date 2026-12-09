-- Replace the fixed 4-CLI enum CHECK constraints on project_bot_connections with a
-- lowercase alphanumeric identifier check (^[a-z0-9]{1,32}$) so all 16 built-in CLI presets
-- and any operator-configured custom CLIs work on both tmux and headless channels without
-- further schema migrations.

ALTER TABLE project_bot_connections DROP CONSTRAINT IF EXISTS pbc_cli_check;
ALTER TABLE project_bot_connections DROP CONSTRAINT IF EXISTS pbc_tmux_cli_check;

ALTER TABLE project_bot_connections
  ADD CONSTRAINT pbc_cli_check
  CHECK (cli ~ '^[a-z0-9]{1,32}$');
