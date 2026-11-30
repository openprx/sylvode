DO $migration$
DECLARE
    existing bigint;
    inferred bigint;
    published bigint;
    completed bigint;
BEGIN
    IF to_regclass('multipart_uploads') IS NULL THEN
        SELECT count(*) INTO existing FROM upload_objects;
        RAISE NOTICE 'upload objects: % existing, 0 added', existing;
        RETURN;
    END IF;

    ALTER TABLE multipart_uploads RENAME TO upload_objects;
    ALTER TABLE upload_objects ADD COLUMN original_name text;
    ALTER TABLE upload_slots
        ADD COLUMN published_key text UNIQUE REFERENCES upload_objects(object_key) ON DELETE CASCADE,
        ALTER COLUMN object_key DROP NOT NULL,
        ALTER COLUMN original_name DROP NOT NULL;

    SELECT count(*) INTO existing FROM upload_objects;
    -- 0174 stored linked sources and thumbnails as separate inferred owners. Their UUIDv8
    -- namespace survives the expiry sweep even when the transfer row is already gone.
    DELETE FROM upload_objects
     WHERE uploader_kind='unknown'
       AND object_key ~* '^(thumbnails/thumb-)?[0-9a-f]{8}-[0-9a-f]{4}-8[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}([.][a-z0-9_-]+)+$';
    GET DIAGNOSTICS inferred = ROW_COUNT;

    INSERT INTO upload_objects
        (object_key, thumbnail_key, workspace_id, project_id, uploader_id, uploader_kind,
         size_bytes, content_type, original_name)
    SELECT object_key, thumbnail_key, workspace_id, project_id, actor_id, actor_kind,
           size_bytes, content_type, original_name
      FROM upload_slots WHERE state='complete';
    GET DIAGNOSTICS published = ROW_COUNT;

    UPDATE upload_slots
       SET published_key=object_key, object_key=NULL, thumbnail_key=NULL, original_name=NULL
     WHERE state='complete';
    GET DIAGNOSTICS completed = ROW_COUNT;

    ALTER TABLE upload_slots ADD CONSTRAINT upload_slots_publication CHECK (
        (state='complete' AND published_key IS NOT NULL AND object_key IS NULL
            AND thumbnail_key IS NULL AND original_name IS NULL)
        OR (state<>'complete' AND published_key IS NULL AND object_key IS NOT NULL AND original_name IS NOT NULL)
    );
    RAISE NOTICE 'upload objects: % existing, % inferred slot keys removed, % objects added, % completed slots linked',
        existing, inferred, published, completed;
END
$migration$;
