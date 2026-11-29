CREATE TABLE upload_slots (
    id uuid PRIMARY KEY,
    token_hash bytea NOT NULL UNIQUE,
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    actor_kind text NOT NULL CHECK (actor_kind IN ('bot', 'user')),
    actor_id uuid NOT NULL,
    credential_fingerprint jsonb NOT NULL,
    original_name text NOT NULL,
    ext text NOT NULL,
    content_type text NOT NULL,
    size_bytes bigint NOT NULL CHECK (size_bytes BETWEEN 1 AND 52428800),
    state text NOT NULL DEFAULT 'issued' CHECK (state IN ('issued','receiving','complete','failed')),
    quota_position smallint NOT NULL CHECK (quota_position BETWEEN 1 AND 8),
    object_key text NOT NULL,
    thumbnail_key text,
    sha256 bytea,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '15 minutes',
    completed_at timestamptz
);
CREATE INDEX upload_slots_actor ON upload_slots(actor_id, state, expires_at);
CREATE UNIQUE INDEX upload_slots_open_position ON upload_slots(actor_id, quota_position)
    WHERE state IN ('issued','receiving');
CREATE UNIQUE INDEX upload_slots_object ON upload_slots(object_key);
CREATE INDEX upload_slots_thumbnail ON upload_slots(thumbnail_key) WHERE thumbnail_key IS NOT NULL;
CREATE INDEX upload_slots_sweep ON upload_slots(workspace_id, expires_at, id) WHERE state <> 'complete';
