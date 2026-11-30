SET LOCAL lock_timeout = '2s';

ALTER TABLE collab_tickets ADD COLUMN console_session_id uuid;

-- Outstanding tickets from before the binding cannot identify the issuing sign-in.
DELETE FROM collab_tickets WHERE consumed_at IS NULL AND expires_at > now();
