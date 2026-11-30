INSERT INTO users (id, email, name, password_hash)
VALUES ('10000000-0000-0000-0000-000000000001', 'uploads@example.test', 'Uploads', '!');
INSERT INTO workspaces (id, slug, name, created_by)
SELECT '20000000-0000-0000-0000-000000000001', 'uploads', 'Uploads', id FROM users WHERE email='uploads@example.test';
INSERT INTO workspace_members (workspace_id, user_id, role)
SELECT id, created_by, 'member' FROM workspaces WHERE slug='uploads';
INSERT INTO projects (id, workspace_id, key, name, created_by)
SELECT '30000000-0000-0000-0000-000000000001', id, 'UP', 'Uploads', created_by FROM workspaces WHERE slug='uploads';

WITH slots AS (
    SELECT overlay(gen_random_uuid()::text PLACING '8' FROM 15 FOR 1)::uuid AS id, label
      FROM unnest(ARRAY['issued','receiving','complete','failed','swept']) label
)
INSERT INTO upload_slots (id, token_hash, workspace_id, project_id, actor_kind, actor_id, credential_fingerprint,
    original_name, ext, content_type, size_bytes, state, object_key, thumbnail_key, sha256, created_at, expires_at, completed_at)
SELECT s.id, sha256(label::bytea), p.workspace_id, p.id, 'user', p.created_by, '{}',
       label || ' image.png', 'png', 'image/png', 123, CASE WHEN label='swept' THEN 'receiving' ELSE label END,
       s.id || '.png', 'thumbnails/thumb-' || s.id || '.png',
       CASE WHEN label='complete' THEN sha256('bytes') END, now() - interval '2 hours',
       CASE WHEN label='swept' THEN now() - interval '90 minutes' ELSE now() + interval '15 minutes' END,
       CASE WHEN label='complete' THEN now() END
  FROM projects p CROSS JOIN slots s WHERE p.key='UP';

INSERT INTO multipart_uploads (object_key, thumbnail_key, workspace_id, project_id, uploader_id,
    uploader_kind, size_bytes, content_type)
SELECT 'multi.png', 'thumbnails/multi.png', workspace_id, id, created_by, 'user', 321, 'image/png'
  FROM projects WHERE key='UP';
-- 0174 could see historical links to a slot or its thumbnail before the owner tables were unified.
INSERT INTO multipart_uploads (object_key, workspace_id, uploader_kind)
SELECT k, workspace_id, 'unknown' FROM upload_slots
 CROSS JOIN LATERAL unnest(ARRAY[object_key, thumbnail_key]) k
 WHERE state IN ('complete','receiving');

-- The expiry sweep retired this transfer after 0174 inferred its two owners.
DELETE FROM upload_slots WHERE expires_at < now() - interval '1 hour';
