CREATE TABLE IF NOT EXISTS multipart_uploads (
    object_key text PRIMARY KEY,
    thumbnail_key text UNIQUE,
    owner_kind text NOT NULL DEFAULT 'workspace' CHECK (owner_kind IN ('workspace','avatar')),
    workspace_id uuid REFERENCES workspaces(id) ON DELETE CASCADE,
    project_id uuid REFERENCES projects(id) ON DELETE CASCADE,
    avatar_user_id uuid REFERENCES users(id) ON DELETE CASCADE,
    uploader_id uuid,
    uploader_kind text NOT NULL CHECK (uploader_kind IN ('user','bot','unknown')),
    size_bytes bigint CHECK (size_bytes > 0),
    content_type text,
    CHECK ((owner_kind='workspace' AND workspace_id IS NOT NULL AND avatar_user_id IS NULL)
        OR (owner_kind='avatar' AND avatar_user_id IS NOT NULL AND workspace_id IS NULL AND project_id IS NULL)),
    CHECK ((uploader_kind='unknown') = (uploader_id IS NULL)),
    CHECK (uploader_kind='unknown' OR (size_bytes IS NOT NULL AND size_bytes <= 52428800 AND content_type IS NOT NULL))
);

-- This journal survives workspace/project deletion while an upload is in flight.
-- Only multipart_uploads is a published ownership record.
CREATE TABLE IF NOT EXISTS pending_multipart_uploads (
    object_key text PRIMARY KEY,
    thumbnail_key text,
    workspace_id uuid NOT NULL,
    project_id uuid,
    uploader_id uuid NOT NULL,
    uploader_kind text NOT NULL CHECK (uploader_kind IN ('user','bot')),
    size_bytes bigint NOT NULL CHECK (size_bytes BETWEEN 1 AND 52428800),
    content_type text NOT NULL,
    store_id text NOT NULL,
    discarding boolean NOT NULL DEFAULT false,
    cleanup_after timestamptz NOT NULL DEFAULT (now() + interval '1 hour')
);
CREATE INDEX IF NOT EXISTS pending_multipart_cleanup ON pending_multipart_uploads (store_id, cleanup_after);

-- Retain ambiguous keys for reconciliation and to exclude derived-owner fallback.
CREATE TABLE IF NOT EXISTS multipart_legacy_conflicts (object_key text PRIMARY KEY);

DO $backfill$
DECLARE
    source_name text;
    n bigint;
    -- A local path starts at a token boundary. Do not match a suffix of an external URL.
    path_pattern CONSTANT text := $re$(?:^|[[:space:]("'<])/(?:api/v1/)?uploads/((?:(?:thumbnails|previews|variants)/)?[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)+)(?=$|[[:space:])"'<>?#,\]])$re$;
BEGIN
    CREATE TEMP TABLE multipart_refs ON COMMIT DROP AS
    WITH documents(source, workspace_id, project_id, avatar_user_id, body) AS (
        SELECT 'issue', p.workspace_id, p.id, NULL::uuid, i.description
          FROM work_items i JOIN projects p ON p.id=i.project_id
        UNION ALL SELECT 'issue_comment', p.workspace_id, p.id, NULL, c.body
          FROM comments c JOIN work_items i ON i.id=c.work_item_id JOIN projects p ON p.id=i.project_id
        UNION ALL SELECT 'proposal', workspace_id, NULL, NULL, content FROM proposals
        UNION ALL SELECT 'proposal_comment', p.workspace_id, NULL, NULL, c.content
          FROM proposal_comments c JOIN proposals p ON p.id=c.proposal_id
        -- Scan decoded JSON strings: serialized JSON escapes the quotes that delimit a rich-text
        -- HTML link (`href="/uploads/x"`), so the token boundary never matches in `values::text`.
        UNION ALL SELECT 'form_record', r.workspace_id, r.project_id, NULL, s #>> '{}'
          FROM form_records r CROSS JOIN LATERAL jsonb_path_query(r.values, 'strict $.** ? (@.type() == "string")') s
        UNION ALL SELECT 'form_comment', workspace_id, project_id, NULL, body FROM form_record_comments
        UNION ALL SELECT 'form_attachment', workspace_id, project_id, NULL, url FROM form_attachments
          WHERE url ~ '^/(api/v1/)?uploads/[^[:space:]]+$'
        UNION ALL SELECT 'form_thumbnail', workspace_id, project_id, NULL, thumbnail_url FROM form_attachments
          WHERE thumbnail_url ~ '^/(api/v1/)?uploads/[^[:space:]]+$'
        UNION ALL SELECT 'flow_page', o.workspace_id, o.project_id, NULL, p.plain_text
          FROM flow_object_projections p JOIN flow_objects o ON o.id=p.object_id WHERE o.object_type='page'
        UNION ALL SELECT 'flow_page', o.workspace_id, o.project_id, NULL, s #>> '{}'
          FROM flow_object_projections p JOIN flow_objects o ON o.id=p.object_id
          CROSS JOIN LATERAL jsonb_path_query(p.state, 'strict $.** ? (@.type() == "string")') s
         WHERE o.object_type='page'
        UNION ALL SELECT 'flow_comment', o.workspace_id, o.project_id, NULL, c.body
          FROM flow_comments c JOIN flow_objects o ON o.id=c.object_id
        UNION ALL SELECT 'avatar', NULL, NULL, id, avatar_url FROM users
          WHERE avatar_url ~ '^/(api/v1/)?uploads/[^[:space:]]+$'
    )
    SELECT DISTINCT source, workspace_id, project_id, avatar_user_id, m[1] AS object_key
      FROM documents CROSS JOIN LATERAL regexp_matches(body, path_pattern, 'g') m;

    -- Server-generated form previews and variants share their source's provenance.
    -- Include every scope that references that source so a conflict also refuses its derivatives.
    INSERT INTO multipart_refs
    SELECT DISTINCT 'form_derivative', r.workspace_id, r.project_id, r.avatar_user_id, d.media->>'object_key'
      FROM form_attachments a
      JOIN multipart_refs r ON r.object_key = substring(trim(a.url) FROM '^/(?:api/v1/)?uploads/([^?#]+)(?:[?#].*)?$')
      CROSS JOIN LATERAL (
          SELECT a.media_metadata->'thumbnail' AS media
          UNION ALL SELECT a.media_metadata->'preview'
          UNION ALL SELECT v->'policy' FROM jsonb_array_elements(
              CASE WHEN jsonb_typeof(a.media_metadata->'variants')='array'
                   THEN a.media_metadata->'variants' ELSE '[]'::jsonb END) v
      ) d
     WHERE d.media->>'source'='server'
       AND d.media->>'object_key' ~ '^(thumbnails|previews|variants)/[A-Za-z0-9_-]+[.][A-Za-z0-9_-]+$';

    FOREACH source_name IN ARRAY ARRAY['issue','issue_comment','proposal','proposal_comment','form_record',
        'form_comment','form_attachment','form_thumbnail','form_derivative','flow_page','flow_comment','avatar']
    LOOP
        SELECT count(*) INTO n FROM multipart_refs WHERE source=source_name;
        RAISE NOTICE 'multipart backfill %: % referenced keys/scopes', source_name, n;
    END LOOP;
    SELECT count(*) INTO n FROM multipart_refs WHERE workspace_id IS NULL AND avatar_user_id IS NULL;
    RAISE NOTICE 'multipart backfill skipped references without workspace: %', n;

    CREATE TEMP TABLE multipart_scopes ON COMMIT DROP AS
    SELECT keys.key AS object_key, (array_agg(workspace_id))[1] AS workspace_id,
           (array_agg(project_id))[1] AS project_id, (array_agg(avatar_user_id))[1] AS avatar_user_id,
           count(DISTINCT (workspace_id,project_id,avatar_user_id)) AS scopes,
           count(DISTINCT workspace_id) AS workspaces
      FROM multipart_refs
      CROSS JOIN LATERAL (
          SELECT multipart_refs.object_key AS key
          UNION ALL SELECT 'thumbnails/thumb-' || regexp_replace(multipart_refs.object_key,'\.[^.]+$','') || '.png'
           WHERE multipart_refs.object_key ~ '^[^/]+\.(png|jpg|jpeg|gif|webp)$'
      ) keys
     WHERE workspace_id IS NOT NULL OR avatar_user_id IS NOT NULL
     GROUP BY keys.key;

    SELECT count(*) INTO n FROM multipart_scopes WHERE workspaces > 1;
    RAISE NOTICE 'multipart backfill keys referenced across workspaces (refused): %', n;
    SELECT count(*) INTO n FROM multipart_scopes WHERE scopes > 1;
    RAISE NOTICE 'multipart backfill all conflicting keys (refused): %', n;
    DELETE FROM multipart_legacy_conflicts;
    INSERT INTO multipart_legacy_conflicts SELECT object_key FROM multipart_scopes WHERE scopes > 1;
    DELETE FROM multipart_uploads u WHERE uploader_kind='unknown' AND NOT EXISTS (
        SELECT 1 FROM multipart_scopes s WHERE s.object_key=u.object_key AND s.scopes=1
          AND (s.workspace_id,s.project_id,s.avatar_user_id) IS NOT DISTINCT FROM
              (u.workspace_id,u.project_id,u.avatar_user_id)
    );
    INSERT INTO multipart_uploads (object_key,owner_kind,workspace_id,project_id,avatar_user_id,uploader_kind)
    SELECT object_key, CASE WHEN avatar_user_id IS NULL THEN 'workspace' ELSE 'avatar' END,
           workspace_id,project_id,avatar_user_id,'unknown'
      FROM multipart_scopes WHERE scopes=1
    ON CONFLICT (object_key) DO NOTHING;
    DROP TABLE multipart_scopes, multipart_refs;
END
$backfill$;
