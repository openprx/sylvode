-- Writes that require approval (MCP/MRTR design 2A). A workspace administrator can require that the
-- writes of one bot, in one project or everywhere, are held until a person approves them in the
-- console. The requirement lives in `bot_write_approval`; a held write is an artefact draft of the
-- new kind `bot_write`, and approving it replays the stored request as the bot.
--
-- Effective rule for bot B in project P: the row (B, P) if present, else the row (B, NULL), else no
-- approval is required. No row exists after this migration, so every bot behaves exactly as before.
--
-- Changes:
--   * new table `bot_write_approval`;
--   * `artefact_drafts`: kind `bot_write`, statuses `expired` and `cancelled`, columns `expires_at`
--     and `request_digest`, a project that may be empty for the new kind, a partial unique index that
--     keeps one pending draft per bot and request, and an index for the expiry sweep;
--   * `bot_operation_logs`: surface `approved_replay` and the column `approval_draft_id`;
--   * `project_bot_connections.approval_gate` (a placeholder that only ever held `none`) is dropped;
--   * pending `bot_write` drafts of a bot are cancelled when its token is rotated, the bot or its user
--     is disabled, or the bot is deleted (a replay presents the bot's current credential, so a hold made
--     under an older one must not outlive it).
--
-- Safe to run again: every object is created only when absent, constraints are replaced by name
-- (every new list is a superset of the old one, so every existing row still satisfies it) and the
-- column drop is guarded. The tables altered here are small; a lock timeout keeps a long
-- transaction that is already writing to one of them from stalling every later writer behind the
-- queued ALTER: the migration then fails after the timeout and is retried by the next start, with
-- no partial effect (the pattern of 0109 and 0132).
--
-- Down script (run by hand; first, the triggers:
--   DROP TRIGGER IF EXISTS trg_sv_cancel_bot_writes_bot ON workspace_bots;
--   DROP TRIGGER IF EXISTS trg_sv_cancel_bot_writes_bot_delete ON workspace_bots;
--   DROP TRIGGER IF EXISTS trg_sv_cancel_bot_writes_user ON users;
--   DROP FUNCTION IF EXISTS sv_cancel_bot_writes();
-- then only when no `bot_write` draft, no `expired` or `cancelled` draft and no
-- `approved_replay` log row exists, otherwise delete or convert those rows first):
--   ALTER TABLE project_bot_connections
--     ADD COLUMN IF NOT EXISTS approval_gate TEXT NOT NULL DEFAULT 'none';
--   ALTER TABLE project_bot_connections
--     ADD CONSTRAINT pbc_gate_check CHECK (approval_gate IN ('none'));
--   DROP INDEX IF EXISTS artefact_drafts_pending_expiry;
--   DROP INDEX IF EXISTS artefact_drafts_bot_write_pending;
--   ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_project_by_kind;
--   ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_project_by_kind
--     CHECK ((project_id IS NULL) = (kind = 'package_upload'));
--   ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_status_check;
--   ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_status_check
--     CHECK (status IN ('pending','approved','rejected','superseded','failed'));
--   ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_kind_check;
--   ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_kind_check
--     CHECK (kind IN ('form_schema','layout','package_install','site_page','package_upload'));
--   ALTER TABLE artefact_drafts DROP COLUMN IF EXISTS request_digest, DROP COLUMN IF EXISTS expires_at;
--   ALTER TABLE bot_operation_logs DROP CONSTRAINT IF EXISTS bot_operation_logs_surface_check;
--   ALTER TABLE bot_operation_logs ADD CONSTRAINT bot_operation_logs_surface_check
--     CHECK (surface IN ('rest','mcp_http','mcp_sse','mcp_stdio','cli','cli_tools_call'));
--   ALTER TABLE bot_operation_logs DROP COLUMN IF EXISTS approval_draft_id;
--   DROP TABLE IF EXISTS bot_write_approval;

SET LOCAL lock_timeout = '10s';

CREATE TABLE IF NOT EXISTS bot_write_approval (
  workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  bot_id       UUID NOT NULL REFERENCES workspace_bots(id) ON DELETE CASCADE,
  -- NULL: the bot-wide default.
  project_id   UUID NULL REFERENCES projects(id) ON DELETE CASCADE,
  required     BOOLEAN NOT NULL,
  updated_by   UUID NULL REFERENCES users(id) ON DELETE SET NULL,
  updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE NULLS NOT DISTINCT (bot_id, project_id)
);
CREATE INDEX IF NOT EXISTS bot_write_approval_workspace ON bot_write_approval (workspace_id);

ALTER TABLE artefact_drafts
  ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ NULL,
  ADD COLUMN IF NOT EXISTS request_digest TEXT NULL;

ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_kind_check;
ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_kind_check
  CHECK (kind IN ('form_schema','layout','package_install','site_page','package_upload','bot_write'));

ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_status_check;
ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_status_check
  CHECK (status IN ('pending','approved','rejected','superseded','failed','expired','cancelled'));

-- A held write names its project when its route resolves to one and has none otherwise, like a
-- package upload that belongs to the workspace.
ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_project_by_kind;
ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_project_by_kind
  CHECK (kind = 'bot_write' OR (project_id IS NULL) = (kind = 'package_upload'));

-- One pending hold per bot and request: a retrying agent never piles up approvals.
CREATE UNIQUE INDEX IF NOT EXISTS artefact_drafts_bot_write_pending
  ON artefact_drafts (author_id, request_digest)
  WHERE kind = 'bot_write' AND status = 'pending';
CREATE INDEX IF NOT EXISTS artefact_drafts_pending_expiry
  ON artefact_drafts (expires_at)
  WHERE status = 'pending' AND expires_at IS NOT NULL;

ALTER TABLE bot_operation_logs ADD COLUMN IF NOT EXISTS approval_draft_id UUID NULL;
ALTER TABLE bot_operation_logs DROP CONSTRAINT IF EXISTS bot_operation_logs_surface_check;
ALTER TABLE bot_operation_logs ADD CONSTRAINT bot_operation_logs_surface_check CHECK (
  surface IN ('rest', 'mcp_http', 'mcp_sse', 'mcp_stdio', 'cli', 'cli_tools_call', 'approved_replay')
);

ALTER TABLE project_bot_connections DROP COLUMN IF EXISTS approval_gate;

-- A bot whose credential changed or that was switched off or removed loses its pending holds. The
-- body traps every error: a failure here must never make a token rotation, a disable or a delete
-- fail. The triggers are created last, with a lock timeout, as in 0109 and 0132.
CREATE OR REPLACE FUNCTION sv_cancel_bot_writes() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  BEGIN
    UPDATE artefact_drafts
       SET status = 'cancelled', reviewed_at = now(),
           review_comment = 'cancelled: the bot token was rotated, or the bot was disabled or removed'
     WHERE kind = 'bot_write' AND author_kind = 'bot' AND author_id = OLD.id AND status = 'pending';
  EXCEPTION WHEN OTHERS THEN
    RAISE WARNING 'pending bot writes not cancelled (sqlstate %)', SQLSTATE;
  END;
  IF TG_OP = 'DELETE' THEN
    RETURN OLD;
  END IF;
  RETURN NEW;
END $$;

DO $$
BEGIN
  SET LOCAL lock_timeout = '10s';
  IF NOT EXISTS (SELECT 1 FROM pg_trigger
                 WHERE tgrelid = to_regclass('workspace_bots') AND tgname = 'trg_sv_cancel_bot_writes_bot'
                   AND NOT tgisinternal) THEN
    CREATE TRIGGER trg_sv_cancel_bot_writes_bot AFTER UPDATE OF token_hash, is_active ON workspace_bots
      FOR EACH ROW WHEN (OLD.token_hash IS DISTINCT FROM NEW.token_hash
                         OR (OLD.is_active AND NOT NEW.is_active))
      EXECUTE FUNCTION sv_cancel_bot_writes();
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_trigger
                 WHERE tgrelid = to_regclass('workspace_bots') AND tgname = 'trg_sv_cancel_bot_writes_bot_delete'
                   AND NOT tgisinternal) THEN
    CREATE TRIGGER trg_sv_cancel_bot_writes_bot_delete AFTER DELETE ON workspace_bots
      FOR EACH ROW EXECUTE FUNCTION sv_cancel_bot_writes();
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_trigger
                 WHERE tgrelid = to_regclass('users') AND tgname = 'trg_sv_cancel_bot_writes_user'
                   AND NOT tgisinternal) THEN
    CREATE TRIGGER trg_sv_cancel_bot_writes_user AFTER UPDATE OF is_active ON users
      FOR EACH ROW WHEN (OLD.is_active AND NOT NEW.is_active AND OLD.entity_type = 'bot')
      EXECUTE FUNCTION sv_cancel_bot_writes();
  END IF;
END $$;
