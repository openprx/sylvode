-- Targeted performance indexes eliminating high-frequency sequential scans on
-- site gallery lookups and background worker job polling.

CREATE INDEX IF NOT EXISTS idx_upload_objects_scope_key
    ON upload_objects (workspace_id, project_id, object_key)
    WHERE image_width IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_form_export_jobs_queued
    ON form_export_jobs (created_at)
    WHERE status = 'queued';

CREATE INDEX IF NOT EXISTS idx_form_attachment_package_jobs_queued
    ON form_attachment_package_jobs (created_at)
    WHERE status = 'queued';
