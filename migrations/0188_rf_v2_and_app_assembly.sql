-- Stage 3: Ramflux interactive card action receipts (`oauth_action_receipts`)
-- and AI 1-sentence atomic app assembly draft kind (`artefact_drafts`: `app_assembly` + `committed`).
-- Every statement is safe to run again (idempotent).

SET LOCAL lock_timeout = '10s';

-- 1. Replay-protected receipts for OAuth 2.1 one-tap interactive card actions.
CREATE TABLE IF NOT EXISTS oauth_action_receipts (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  grant_id UUID NOT NULL,
  user_id UUID NOT NULL,
  idempotency_key VARCHAR(128) NOT NULL,
  action_jti UUID NULL,
  action_kind VARCHAR(32) NOT NULL
    CHECK (action_kind IN ('approve_draft', 'reject_draft', 'transition_record', 'submit_task_input')),
  target_id UUID NOT NULL,
  outcome_status INT NOT NULL,
  response_payload JSONB NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE (grant_id, idempotency_key)
);

ALTER TABLE oauth_action_receipts
  ADD COLUMN IF NOT EXISTS action_jti UUID NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_oauth_action_receipts_jti
  ON oauth_action_receipts (action_jti)
  WHERE action_jti IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_oauth_action_receipts_ws_created
  ON oauth_action_receipts (workspace_id, created_at DESC);

-- 2. Extend `artefact_drafts` for workspace-level `app_assembly` blueprints and `committed` status.
ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_kind_check;
ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_kind_check
  CHECK (kind IN ('form_schema','layout','package_install','site_page','package_upload','bot_write','app_assembly'));

ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_status_check;
ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_status_check
  CHECK (status IN ('pending','approved','rejected','superseded','failed','expired','cancelled','committed'));

ALTER TABLE artefact_drafts DROP CONSTRAINT IF EXISTS artefact_drafts_project_by_kind;
ALTER TABLE artefact_drafts ADD CONSTRAINT artefact_drafts_project_by_kind
  CHECK (kind = 'bot_write' OR (project_id IS NULL) = (kind IN ('package_upload','app_assembly')));

CREATE INDEX IF NOT EXISTS idx_artefact_drafts_ws_assembly
  ON artefact_drafts (workspace_id, status, created_at DESC)
  WHERE kind = 'app_assembly';
