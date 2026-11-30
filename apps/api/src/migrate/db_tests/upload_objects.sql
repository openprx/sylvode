INSERT INTO users (id, email, name, password_hash)
VALUES ('10000000-0000-0000-0000-000000000001', 'uploads@example.test', 'Uploads', '!');
INSERT INTO workspaces (id, slug, name, created_by)
SELECT '20000000-0000-0000-0000-000000000001', 'uploads', 'Uploads', id FROM users WHERE email='uploads@example.test';
INSERT INTO projects (id, workspace_id, key, name, created_by)
SELECT '30000000-0000-0000-0000-000000000001', id, 'UP', 'Uploads', created_by FROM workspaces WHERE slug='uploads';

INSERT INTO upload_slots (id, token_hash, workspace_id, project_id, actor_kind, actor_id, credential_fingerprint,
    original_name, ext, content_type, size_bytes, state, object_key, thumbnail_key, sha256, created_at, expires_at, completed_at)
SELECT gen_random_uuid(), sha256(s::bytea), p.workspace_id, p.id, 'user', p.created_by, '{}',
       s || ' image.png', 'png', 'image/png', 123, s, s || '.png', 'thumbnails/' || s || '.png',
       CASE WHEN s='complete' THEN sha256('bytes') END, now(), now() + interval '15 minutes',
       CASE WHEN s='complete' THEN now() END
  FROM projects p CROSS JOIN unnest(ARRAY['issued','receiving','complete','failed']) s WHERE p.key='UP';

INSERT INTO multipart_uploads (object_key, thumbnail_key, workspace_id, project_id, uploader_id,
    uploader_kind, size_bytes, content_type)
SELECT 'multi.png', 'thumbnails/multi.png', workspace_id, id, created_by, 'user', 321, 'image/png'
  FROM projects WHERE key='UP';
-- 0174 could see historical links to a slot or its thumbnail before the owner tables were unified.
INSERT INTO multipart_uploads (object_key, workspace_id, uploader_kind)
SELECT k, id, 'unknown' FROM workspaces CROSS JOIN unnest(ARRAY['complete.png','thumbnails/complete.png','receiving.png']) k
 WHERE slug='uploads';
