-- Hard deletes, including project/workspace cascades, must leave an audit row for each stored
-- secret. Use the existing `cleared` event: lifecycle cleanup is a system action, distinguished
-- from an explicit field clear by a fixed reason code. No plaintext or envelope is read.
-- The form trigger runs while OLD.schema is available and drains its secrets before record
-- cascades. The record trigger therefore audits only values not already handled by the form.

CREATE OR REPLACE FUNCTION form_secret_audit_hard_delete() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    target_form UUID;
    target_record UUID;
    field_schema JSONB;
    reason_code TEXT;
BEGIN
    IF TG_TABLE_NAME = 'project_forms' THEN
        target_form := OLD.id;
        target_record := NULL;
        field_schema := OLD.schema;
        reason_code := 'form_deleted';
        -- Match record writes/deletes: form row, record rows, then secret rows. Otherwise a
        -- concurrent record delete could hold its record while waiting for our secret row.
        PERFORM id FROM form_records WHERE form_id = target_form ORDER BY id FOR UPDATE;
    ELSE
        target_form := OLD.form_id;
        target_record := OLD.id;
        SELECT schema INTO field_schema FROM project_forms WHERE id = target_form;
        reason_code := 'record_deleted';
    END IF;

    -- Existing parent DELETE locks precede secret row locks. DELETE RETURNING feeds identities
    -- into the audit insert on the same transaction; no application-sized collection is built.
    WITH removed AS (
        DELETE FROM form_record_secrets
        WHERE form_id = target_form AND (target_record IS NULL OR record_id = target_record)
        RETURNING record_id, field_id
    )
    INSERT INTO form_secret_audit
        (id, workspace_id, project_id, form_id, record_id, field_id, field_key,
         event, actor_kind, detail)
    SELECT gen_random_uuid(), OLD.workspace_id, OLD.project_id, target_form,
           removed.record_id, removed.field_id, COALESCE(field.key, removed.field_id),
           'cleared', 'system',
           jsonb_build_object('reason', reason_code, 'field_key_unavailable', field.key IS NULL)
    FROM removed
    LEFT JOIN LATERAL (
        SELECT entry->>'key' AS key
        FROM jsonb_array_elements(COALESCE(field_schema->'fields', '[]'::jsonb)) AS entry
        WHERE entry->>'field_id' = removed.field_id
        LIMIT 1
    ) AS field ON true;

    RETURN OLD;
END
$$;

DROP TRIGGER IF EXISTS form_record_secrets_hard_delete_audit ON form_records;
CREATE TRIGGER form_record_secrets_hard_delete_audit BEFORE DELETE ON form_records
    FOR EACH ROW EXECUTE FUNCTION form_secret_audit_hard_delete();

DROP TRIGGER IF EXISTS form_secrets_hard_delete_audit ON project_forms;
CREATE TRIGGER form_secrets_hard_delete_audit BEFORE DELETE ON project_forms
    FOR EACH ROW EXECUTE FUNCTION form_secret_audit_hard_delete();
