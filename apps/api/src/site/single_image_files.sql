-- The caller supplies records and fields already admitted by its binding snapshot.
SELECT r.id AS record, f.key, image.*
FROM form_records r
CROSS JOIN unnest($2::text[], $3::text[]) f(key, id)
CROSS JOIN LATERAL (
    WITH sources AS (
        SELECT a.id, a.url, NULL::text AS upload_id, a.file_name AS name, a.media_metadata->'source_width' AS width,
               a.media_metadata->'source_height' AS height, row_number() OVER (ORDER BY a.created_at, a.id) AS position
        FROM form_attachments a
        WHERE a.form_id=$4 AND a.record_id=r.id AND a.field_key=f.key AND a.field_id=f.id AND a.archived_at IS NULL
        UNION ALL
        SELECT NULL, CASE jsonb_typeof(item)
                         WHEN 'string' THEN item #>> '{}'
                         ELSE coalesce(item->>'url', item->>'href', item->>'src')
                     END, item->>'file_id', NULL, NULL, NULL, ord
        FROM jsonb_array_elements(CASE jsonb_typeof(r.values->f.key)
                 WHEN 'array' THEN r.values->f.key ELSE jsonb_build_array(r.values->f.key) END)
             WITH ORDINALITY legacy(item, ord)
    ), candidates AS (
        -- Older values can hold a URL or an upload UUID. Only resolve published originals.
        SELECT s.*, unnest(CASE
            WHEN s.url IS NOT NULL THEN ARRAY[substring(trim(s.url) FROM '^/(?:api/v1/)?uploads/([^/?#]+)(?:[?#].*)?$')]
            WHEN s.upload_id ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
            THEN ARRAY(SELECT s.upload_id || ext FROM unnest(ARRAY['.png','.jpg','.jpeg','.gif','.webp']) ext)
            ELSE ARRAY[]::text[] END) AS object_key
        FROM sources s
    ), owned AS (
        SELECT u.object_key, s.id IS NULL AS inline_value, s.position,
               -- Inline values predate attachment IDs. Give each original a stable scoped file ID.
               coalesce(s.id, CASE WHEN s.url IS NULL THEN s.upload_id::uuid END, left(encode(sha256(convert_to(u.object_key, 'UTF8')), 'hex'), 32)::uuid) AS file_id,
               coalesce(s.name, u.original_name, u.object_key) AS name, coalesce(s.width,to_jsonb(u.image_width)) AS width,
               coalesce(s.height,to_jsonb(u.image_height)) AS height, count(*) OVER (PARTITION BY s.id, s.position) AS matches
        FROM candidates s JOIN upload_objects u USING (object_key)
        WHERE u.workspace_id=$5 AND u.project_id=$6 AND u.object_key ~* '[.](png|jpe?g|gif|webp)$'
          AND (u.content_type = CASE lower(substring(u.object_key FROM '[.]([^.]+)$'))
               WHEN 'jpg' THEN 'image/jpeg' WHEN 'jpeg' THEN 'image/jpeg' WHEN 'gif' THEN 'image/gif'
               WHEN 'png' THEN 'image/png' WHEN 'webp' THEN 'image/webp' END
               OR (u.content_type IS NULL AND u.uploader_kind='unknown'))
          AND NOT EXISTS (SELECT FROM upload_objects other WHERE other.thumbnail_key=u.object_key AND other.object_key<>u.object_key)
    ), images AS (
        SELECT DISTINCT ON (object_key) * FROM owned
        WHERE matches=1 AND ($7::uuid IS NULL OR file_id=$7)
        ORDER BY object_key, inline_value, position
    )
    SELECT * FROM images ORDER BY inline_value, position, object_key LIMIT 12
) image
WHERE r.form_id=$4 AND r.id=ANY($1::uuid[])
ORDER BY r.id, f.key, image.inline_value, image.position, image.object_key
