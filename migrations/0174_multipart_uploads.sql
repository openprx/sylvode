CREATE TABLE multipart_uploads (
    object_key text PRIMARY KEY,
    thumbnail_key text UNIQUE,
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    project_id uuid REFERENCES projects(id) ON DELETE CASCADE,
    uploader_id uuid NOT NULL,
    uploader_kind text NOT NULL CHECK (uploader_kind IN ('user', 'bot')),
    size_bytes bigint NOT NULL CHECK (size_bytes BETWEEN 1 AND 52428800),
    content_type text NOT NULL
);
