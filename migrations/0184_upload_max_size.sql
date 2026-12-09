-- Raise the upload size ceiling from 50 MiB (52428800) to 1 GiB (1073741824)
-- across upload_objects, upload_slots, and pending_multipart_uploads so
-- operators can configure SV_MAX_UPLOAD_BYTES up to 1 GiB.

DO $migration$
DECLARE
    constraint_row record;
BEGIN
    FOR constraint_row IN
        SELECT c.conrelid::regclass AS tbl, c.conname
          FROM pg_constraint c
         WHERE c.contype = 'c'
           AND c.conrelid IN (
               'upload_objects'::regclass,
               'upload_slots'::regclass,
               'pending_multipart_uploads'::regclass
           )
           AND pg_get_constraintdef(c.oid) LIKE '%52428800%'
    LOOP
        EXECUTE format('ALTER TABLE %s DROP CONSTRAINT IF EXISTS %I', constraint_row.tbl, constraint_row.conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'upload_objects'::regclass
           AND conname = 'upload_objects_uploader_size_check'
    ) THEN
        ALTER TABLE upload_objects
            ADD CONSTRAINT upload_objects_uploader_size_check
            CHECK (uploader_kind='unknown' OR (size_bytes IS NOT NULL AND size_bytes >= 0 AND size_bytes <= 1073741824 AND content_type IS NOT NULL));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'upload_slots'::regclass
           AND conname = 'upload_slots_size_bytes_check'
    ) THEN
        ALTER TABLE upload_slots
            ADD CONSTRAINT upload_slots_size_bytes_check
            CHECK (size_bytes >= 1 AND size_bytes <= 1073741824);
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'pending_multipart_uploads'::regclass
           AND conname = 'pending_multipart_uploads_size_bytes_check'
    ) THEN
        ALTER TABLE pending_multipart_uploads
            ADD CONSTRAINT pending_multipart_uploads_size_bytes_check
            CHECK (size_bytes >= 1 AND size_bytes <= 1073741824);
    END IF;
END
$migration$;
