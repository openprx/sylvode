-- Keep the scope key and its designer-selected value in sync. Assigning an owner
-- requires the private row and its transaction-local server assignment.
DROP TRIGGER IF EXISTS trg_sv_site_record_guard ON form_records;
DROP FUNCTION IF EXISTS sv_site_record_guard();
DROP INDEX IF EXISTS form_records_site_visitor;
DROP INDEX IF EXISTS form_records_active_visitor_claim;
ALTER TABLE form_records ADD COLUMN owner_principal jsonb;

CREATE INDEX form_records_active_owner ON form_records(form_id, owner_principal, id)
    WHERE archived_at IS NULL AND owner_principal IS NOT NULL;

CREATE FUNCTION sv_record_owner_guard() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    owner_key text;
    requested jsonb;
BEGIN
    SELECT field->>'key' INTO owner_key FROM project_forms f,
        jsonb_array_elements(f.schema->'fields') field
        WHERE f.id = NEW.form_id AND field->>'type' = 'owner';
    requested := NEW.values->owner_key;
    IF requested IS DISTINCT FROM (CASE WHEN TG_OP='UPDATE' THEN OLD.owner_principal END) THEN
        IF requested IS NULL OR
           current_setting('sv.assign_owner', true) IS DISTINCT FROM NEW.id::text OR
           (TG_OP = 'UPDATE' AND OLD.owner_principal IS NOT NULL) OR
           requested->>'kind' IS NULL OR requested->>'kind' NOT IN ('user','site_visitor') OR
           requested->>'id' IS NULL OR NOT pg_input_is_valid(requested->>'id', 'uuid') OR
           requested <> jsonb_build_object('kind', requested->>'kind', 'id', requested->>'id')
        THEN
            RAISE EXCEPTION 'owner is server assigned' USING ERRCODE = 'check_violation';
        END IF;
    END IF;
    NEW.owner_principal := requested;
    RETURN NEW;
END $$;

CREATE TRIGGER trg_sv_record_owner BEFORE INSERT OR UPDATE OF values,owner_principal,form_id ON form_records
    FOR EACH ROW EXECUTE FUNCTION sv_record_owner_guard();

-- Resolve membership only from field-owned links. Missing values and missing
-- one-relations both contribute JSON null to a composite key.
CREATE FUNCTION sv_form_unique_key(row_id uuid, data jsonb, parts jsonb)
RETURNS jsonb LANGUAGE sql STABLE AS $$
    SELECT jsonb_agg(CASE WHEN part ? 'relation' THEN
        (SELECT to_jsonb(l.target_id) FROM form_record_links l
            WHERE l.source_record_id=row_id AND l.field_id=part->>'relation')
        WHEN part->>'type' IN ('number','amount') THEN to_jsonb((data->(part->>'key')->>'decimal')::numeric)
        ELSE data->(part->>'key') END ORDER BY ordinal)
    FROM jsonb_array_elements(parts) WITH ORDINALITY AS p(part,ordinal)
$$;
