-- Emit approval.requested / approval.resolved events from artefact_drafts into oauth_event_outbox
-- so worker::oauth_feed projects them into oauth_event_feed for sylvode.delegated_event.v2 and
-- GET /api/v1/bot/events/stream subscribers.
--
-- Safe to run again (idempotent).

SET LOCAL lock_timeout = '10s';

ALTER TABLE oauth_event_outbox DROP CONSTRAINT IF EXISTS oauth_outbox_source_check;
ALTER TABLE oauth_event_outbox ADD CONSTRAINT oauth_outbox_source_check
  CHECK (source IN ('notification', 'ai_task', 'artefact_draft'));

ALTER TABLE oauth_event_outbox DROP CONSTRAINT IF EXISTS oauth_outbox_type_check;
ALTER TABLE oauth_event_outbox ADD CONSTRAINT oauth_outbox_type_check
  CHECK (event_type IN (
    'notification.created',
    'notification.read',
    'task.created',
    'task.status_changed',
    'approval.requested',
    'approval.resolved'
  ));

CREATE OR REPLACE FUNCTION oauth_outbox_artefact_draft() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  BEGIN
    IF TG_OP = 'INSERT' AND NEW.status = 'pending' THEN
      INSERT INTO oauth_event_outbox (source, source_id, event_type, workspace_id, project_id, detail)
      VALUES (
        'artefact_draft',
        NEW.id,
        'approval.requested',
        NEW.workspace_id,
        NEW.project_id,
        jsonb_build_object('to', NEW.status, 'kind', NEW.kind)
      );
    ELSIF TG_OP = 'UPDATE'
      AND OLD.status = 'pending'
      AND NEW.status IS DISTINCT FROM OLD.status
      AND NEW.status IN ('approved', 'rejected', 'committed', 'superseded', 'failed', 'expired', 'cancelled') THEN
      INSERT INTO oauth_event_outbox (source, source_id, event_type, workspace_id, project_id, detail)
      VALUES (
        'artefact_draft',
        NEW.id,
        'approval.resolved',
        NEW.workspace_id,
        NEW.project_id,
        jsonb_build_object('from', OLD.status, 'to', NEW.status, 'kind', NEW.kind)
      );
    ELSE
      RETURN NEW;
    END IF;
    PERFORM pg_notify('sv_oauth_outbox', '');
  EXCEPTION WHEN OTHERS THEN
    RAISE WARNING 'oauth event outbox insert skipped for an artefact draft (sqlstate %)', SQLSTATE;
  END;
  RETURN NEW;
END $$;

DO $$
BEGIN
  SET LOCAL lock_timeout = '10s';
  IF NOT EXISTS (SELECT 1 FROM pg_trigger
                 WHERE tgrelid = to_regclass('artefact_drafts')
                   AND tgname = 'trg_oauth_outbox_draft_insert'
                   AND NOT tgisinternal) THEN
    CREATE TRIGGER trg_oauth_outbox_draft_insert AFTER INSERT ON artefact_drafts
      FOR EACH ROW WHEN (NEW.status = 'pending')
      EXECUTE FUNCTION oauth_outbox_artefact_draft();
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_trigger
                 WHERE tgrelid = to_regclass('artefact_drafts')
                   AND tgname = 'trg_oauth_outbox_draft_status'
                   AND NOT tgisinternal) THEN
    CREATE TRIGGER trg_oauth_outbox_draft_status AFTER UPDATE OF status ON artefact_drafts
      FOR EACH ROW WHEN (OLD.status = 'pending' AND OLD.status IS DISTINCT FROM NEW.status)
      EXECUTE FUNCTION oauth_outbox_artefact_draft();
  END IF;
END $$;

-- Widen the built-in `ramflux` OAuth client to offer Stage 3 v2 interactive card scopes
-- (`forms:events`, `approvals:read`, `approvals:write`) matching `/.well-known/oauth-protected-resource/api`.
UPDATE oauth_clients
   SET allowed_scopes = ARRAY[
         'projects:read',
         'work_items:read',
         'work_items:write',
         'forms:read',
         'forms:write',
         'forms:events',
         'notifications:read',
         'notifications:write',
         'tasks:read',
         'approvals:read',
         'approvals:write',
         'offline_access'
       ],
       updated_at = now()
 WHERE client_id = 'ramflux';
