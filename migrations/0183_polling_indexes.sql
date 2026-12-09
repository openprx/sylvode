-- Targeted indexes for oauth_event_outbox retention pruning and workspace cursor scans.

CREATE INDEX IF NOT EXISTS idx_oauth_event_outbox_created
    ON oauth_event_outbox (created_at);

CREATE INDEX IF NOT EXISTS idx_oauth_event_outbox_workspace_id
    ON oauth_event_outbox (workspace_id, id);
