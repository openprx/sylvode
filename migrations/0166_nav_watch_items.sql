CREATE TABLE nav_watch_items (
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    target_kind text NOT NULL CHECK (target_kind IN ('work_item', 'record')),
    target_id uuid NOT NULL,
    position integer NOT NULL CHECK (position BETWEEN 0 AND 49),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, workspace_id, target_kind, target_id),
    UNIQUE (user_id, workspace_id, position) DEFERRABLE INITIALLY DEFERRED
);

-- Each update probe starts at the watched target and its last-seen timestamp.
CREATE INDEX nav_watch_issue_comment_time ON comments (work_item_id, updated_at);
CREATE INDEX nav_watch_issue_activity_time ON activities (issue_id, created_at);
CREATE INDEX nav_watch_record_comment_time ON form_record_comments (record_id, updated_at)
    WHERE archived_at IS NULL;
CREATE INDEX nav_watch_business_event_time ON business_events (workspace_id, aggregate_type, aggregate_id, created_at)
    WHERE aggregate_type LIKE 'form.%';
