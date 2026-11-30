-- Scope the notification context to this single source UPDATE. PostgreSQL restores
-- function-local settings on return, before projections or related records are written.
SET LOCAL lock_timeout = '2s';

CREATE FUNCTION sv_store_transition_values(record_id uuid, new_values jsonb, new_title text,
                                           target_form uuid, keys_by_field jsonb)
RETURNS void LANGUAGE plpgsql
SET sv.transition_key = ''
SET sv.transition_keys_by_field = ''
AS $$
DECLARE
    single_key text;
BEGIN
    SELECT CASE WHEN count(*) = 1 THEN min(value) END INTO single_key
    FROM jsonb_each_text(keys_by_field);
    IF single_key IS NOT NULL THEN
        PERFORM set_config('sv.transition_key', single_key, true);
    ELSE
        -- One PATCH may advance several independent state fields in the same row.
        PERFORM set_config('sv.transition_keys_by_field', keys_by_field::text, true);
    END IF;
    UPDATE form_records SET values = new_values, title = new_title
    WHERE id = record_id AND form_id = target_form;
END $$;

CREATE OR REPLACE FUNCTION sv_pe_match() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 rec form_records; rule record; prev jsonb; next_val jsonb; prior_values jsonb;
 ids uuid[]:=coalesce(nullif(current_setting('sv.pe_new',true),''),'{}')::uuid[];
 n integer:=coalesce(nullif(current_setting('sv.pe_count',true),''),'0')::integer;
 operation text; actor uuid;
 transition_key text := nullif(current_setting('sv.transition_key',true),'');
 transition_keys jsonb := nullif(current_setting('sv.transition_keys_by_field',true),'')::jsonb;
BEGIN
 IF TG_OP='INSERT' THEN
   IF NOT NEW.id=ANY(ids) THEN RETURN NULL; END IF;
   SELECT * INTO STRICT rec FROM form_records WHERE id=NEW.id;
   operation:='created'; actor:=rec.created_by;
 ELSE
   IF NEW.id=ANY(ids) OR current_setting('sv.pe_saturated',true)='1' THEN RETURN NULL; END IF;
   rec:=NEW; prior_values:=OLD.values; operation:='changed'; actor:=NEW.updated_by;
 END IF;
 IF rec.archived_at IS NOT NULL THEN RETURN NULL; END IF;
 FOR rule IN SELECT r.*,v.package_id,v.form_key,v.read_spec->>'id' AS read_id
   FROM form_plugin_event_rules r JOIN sv_plugin_event_bindings v
     ON (v.project_id,v.key,v.generation,v.form_id)=(r.project_id,r.key,r.binding_generation,r.form_id)
   WHERE r.form_id=rec.form_id AND r.project_id=rec.project_id AND r.enabled AND r.write=operation
     AND v.sub->>'id'=r.subscription AND sv_pe_field_current(r,v.schema)
 LOOP
   prev:=prior_values->rule.field; next_val:=rec.values->rule.field;
   IF operation='changed' AND prev IS NOT DISTINCT FROM next_val THEN CONTINUE; END IF;
   IF octet_length(prev #>> '{}')>64 OR octet_length(next_val #>> '{}')>64 THEN CONTINUE; END IF;
   IF (rule.from_values IS NOT NULL AND NOT rule.from_values @> jsonb_build_array(prev))
      OR (rule.to_values IS NOT NULL AND NOT rule.to_values @> jsonb_build_array(next_val)) THEN CONTINUE; END IF;
   IF n>=200 THEN PERFORM sv_pe_overflow(rec.workspace_id,rec.form_id); EXIT; END IF;
   PERFORM pg_notify('sv_plugin_event',jsonb_build_object('id',gen_random_uuid(),'w',rec.workspace_id,
     'project_id',rec.project_id,'key',rule.key,'package_id',rule.package_id,'generation',rule.binding_generation,
     'subscription',rule.subscription,'read',rule.read_id,'rule',rule.id,'kind',rule.kind,'sound',rule.sound,
     'write',operation,'form_key',rule.form_key,'record_id',rec.id,'field',rule.field,'from',prev,'to',next_val,
     'actor',actor,'notify_actor',rule.notify_actor,'transition',coalesce(transition_key,transition_keys->>rule.field),
     'at',clock_timestamp())::text);
   n:=n+1;
   PERFORM set_config('sv.pe_count',n::text,true);
 END LOOP;
 RETURN NULL;
EXCEPTION WHEN OTHERS THEN RAISE WARNING 'plugin event skipped (%)', SQLSTATE; RETURN NULL;
END $$;
