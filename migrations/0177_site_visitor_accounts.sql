CREATE TABLE IF NOT EXISTS site_visitor_accounts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    site_id uuid NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    anonymous_id uuid UNIQUE,
    email text NOT NULL,
    password_hash text NOT NULL,
    UNIQUE (site_id,email),
    UNIQUE (site_id,id)
);
ALTER TABLE site_visitors ADD COLUMN IF NOT EXISTS account_id uuid;
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_constraint WHERE conrelid='site_visitors'::regclass AND conname='site_visitors_account_fk') THEN
        ALTER TABLE site_visitors ADD CONSTRAINT site_visitors_account_fk
            FOREIGN KEY (site_id,account_id) REFERENCES site_visitor_accounts(site_id,id) ON DELETE CASCADE;
    END IF;
END $$;
CREATE INDEX IF NOT EXISTS form_records_signup_owner ON form_records(project_id,owner_principal,id) WHERE owner_principal IS NOT NULL;
CREATE INDEX IF NOT EXISTS site_visitors_accounts ON site_visitors(site_id,account_id) WHERE account_id IS NOT NULL;

CREATE OR REPLACE FUNCTION sv_record_owner_guard() RETURNS trigger LANGUAGE plpgsql AS $$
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
           (TG_OP = 'UPDATE' AND OLD.owner_principal IS NOT NULL AND NOT (
               OLD.owner_principal->>'kind' = 'site_visitor'
               AND requested->>'kind' = 'site_visitor'
               AND current_setting('sv.signup_from',true) IS NOT DISTINCT FROM OLD.owner_principal->>'id'
               AND EXISTS (SELECT FROM site_visitor_accounts a JOIN sites s ON s.id=a.site_id
                           WHERE a.id::text=requested->>'id' AND s.project_id=NEW.project_id
                             AND a.anonymous_id::text=OLD.owner_principal->>'id')
           )) OR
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
