-- Keep the scope key and its designer-selected value in sync. Assigning an owner
-- requires the private row and its transaction-local server assignment.
-- Keep the 0137 source guard and its index for site-origin audit history.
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

-- Upgrade path for existing owned-scope forms (F7). Owned scope used to compare the creator
-- (console `owned` policy) or `source.site_visitor_id` (site visitor `own` reads). It now
-- compares the owner field, so every such form gains one and each record's owner is taken from
-- that provenance: a site visitor row -> site_visitor, otherwise its creator -> user. A row with
-- neither keeps no owner and stays hidden from owned readers (access is never widened). Owner
-- rights stay read-only, as before. Idempotent: a form with an owner field gets no second one
-- and only rows without an owner are backfilled.
DO $owners$
DECLARE
    f record;
    owner_key text;
    added bigint := 0;
    visitors bigint := 0;
    users bigint := 0;
    unowned bigint := 0;
BEGIN
    ALTER TABLE form_records DISABLE TRIGGER trg_sv_record_owner;
    FOR f IN
        SELECT pf.id, pf.schema FROM project_forms pf
         WHERE EXISTS (SELECT 1 FROM form_permissions p WHERE p.form_id = pf.id
                         AND p.policy->>'record_scope' IN ('own','owned','created_by_me'))
            OR EXISTS (SELECT 1 FROM site_bindings b WHERE b.form_id = pf.id
                         AND b.projection#>>'{visitor,read,scope}' = 'own')
            OR EXISTS (SELECT 1 FROM form_records r WHERE r.form_id = pf.id AND r.source ? 'site_visitor_id')
         ORDER BY pf.id
    LOOP
        owner_key := NULL;
        SELECT field->>'key' INTO owner_key
          FROM jsonb_array_elements(COALESCE(f.schema->'fields', '[]'::jsonb)) field
         WHERE field->>'type' = 'owner' LIMIT 1;
        IF owner_key IS NULL THEN
            owner_key := CASE
                WHEN NOT jsonb_path_exists(f.schema, '$.fields[*] ? (@.key == "owner")') THEN 'owner'
                WHEN NOT jsonb_path_exists(f.schema, '$.fields[*] ? (@.key == "record_owner")') THEN 'record_owner'
            END;
            IF owner_key IS NULL THEN
                RAISE EXCEPTION 'form % uses owned record scope but its keys owner and record_owner are taken; add an owner field to it, then rerun the upgrade', f.id
                    USING ERRCODE = 'check_violation';
            END IF;
            UPDATE project_forms
               SET schema = jsonb_set(schema, '{fields}', COALESCE(schema->'fields', '[]'::jsonb) || jsonb_build_array(
                       jsonb_build_object('field_id', 'fld_owner_' || left(md5(id::text), 8), 'key', owner_key,
                           'type', 'owner', 'label', 'Owner', 'owner_can', jsonb_build_object('read', true)))),
                   schema_version = schema_version + 1, updated_at = now()
             WHERE id = f.id;
            INSERT INTO form_schema_versions (form_id, version, schema, detail_layout, change_summary)
            SELECT id, schema_version, schema, detail_layout, 'owner field added by upgrade 0160'
              FROM project_forms WHERE id = f.id
            ON CONFLICT (form_id, version) DO NOTHING;
            added := added + 1;
        END IF;
        WITH owners AS (
            SELECT r.id, CASE
                WHEN pg_input_is_valid(r.source->>'site_visitor_id', 'uuid')
                    THEN jsonb_build_object('kind', 'site_visitor', 'id', (r.source->>'site_visitor_id')::uuid::text)
                WHEN r.created_by IS NOT NULL
                    THEN jsonb_build_object('kind', 'user', 'id', r.created_by::text)
            END AS principal
              FROM form_records r WHERE r.form_id = f.id AND r.owner_principal IS NULL
        )
        UPDATE form_records r
           SET values = jsonb_set(r.values, ARRAY[owner_key], o.principal), owner_principal = o.principal
          FROM owners o WHERE r.id = o.id AND o.principal IS NOT NULL;
        visitors := visitors + (SELECT count(*) FROM form_records WHERE form_id = f.id AND owner_principal->>'kind' = 'site_visitor');
        users := users + (SELECT count(*) FROM form_records WHERE form_id = f.id AND owner_principal->>'kind' = 'user');
        unowned := unowned + (SELECT count(*) FROM form_records WHERE form_id = f.id AND owner_principal IS NULL);
    END LOOP;
    ALTER TABLE form_records ENABLE TRIGGER trg_sv_record_owner;
    RAISE NOTICE 'record owner upgrade: % owner fields added', added;
    RAISE NOTICE 'record owner upgrade: % site visitor owners, % user owners, % records without provenance (hidden from owned readers)',
        visitors, users, unowned;
END
$owners$;
