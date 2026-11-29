-- Ephemeral console notifications. PostgreSQL releases NOTIFY only after commit.
SET LOCAL lock_timeout = '2s';

CREATE TABLE form_plugin_event_rules (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id uuid NOT NULL,
    key text NOT NULL,
    binding_generation bigint NOT NULL,
    form_id uuid NOT NULL REFERENCES project_forms(id) ON DELETE CASCADE,
    subscription text NOT NULL,
    write text NOT NULL CHECK (write IN ('created','changed')),
    field text,
    field_id text,
    field_type text,
    field_options jsonb,
    from_values jsonb,
    to_values jsonb,
    kind text NOT NULL,
    sound text NOT NULL,
    notify_actor boolean NOT NULL DEFAULT false,
    enabled boolean NOT NULL DEFAULT true,
    position smallint NOT NULL,
    FOREIGN KEY (project_id,key) REFERENCES form_plugin_bindings ON DELETE CASCADE,
    CHECK ((field IS NULL) = (field_id IS NULL)),
    CHECK (field IS NOT NULL OR (write='created' AND from_values IS NULL AND to_values IS NULL))
);
CREATE INDEX form_plugin_event_match ON form_plugin_event_rules(form_id,write) WHERE enabled;
CREATE INDEX form_plugin_event_binding ON form_plugin_event_rules(project_id,key);

CREATE FUNCTION sv_pe_field_current(r form_plugin_event_rules, schema_doc jsonb) RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
 SELECT r.field IS NULL OR EXISTS (
    SELECT FROM jsonb_array_elements(schema_doc->'fields') f
    WHERE f->>'key'=r.field AND f->>'field_id'=r.field_id AND f->>'type'=r.field_type
      AND coalesce(f->'options','[]')=r.field_options)
$$;

-- Binding-level authorization and routing, shared by discovery, checks and delivery.
CREATE VIEW sv_plugin_event_bindings AS
 SELECT b.project_id,b.key,b.generation,b.grants,p.id AS package_id,p.package_sha256,
        p.version,p.manifest,c.item AS contribution,s.item AS sub,d.item AS read_spec,
        f.workspace_id,f.id AS form_id,f.key AS form_key,f.schema,f.title_template
 FROM form_plugin_bindings b JOIN form_plugin_packages p ON p.id=b.package_id
 CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'contributions') c(item)
 CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'events') s(item)
 CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'reads') d(item)
 JOIN project_forms f ON f.key=d.item->>'form_key'
 LEFT JOIN form_plugin_contribution_layouts l ON l.project_id=b.project_id AND l.key=b.key
     AND l.contribution_id=c.item->>'id'
 WHERE f.project_id=b.project_id AND f.archived_at IS NULL AND p.library_revoked_at IS NULL
   AND c.item->>'slot'='workspace.background' AND coalesce(l.enabled,true)
   AND s.item->>'read'=d.item->>'id'
   AND b.grants @> ARRAY['ui.display','events:'||(s.item->>'id'),'read:'||(d.item->>'id')];

CREATE FUNCTION sv_pe_rebind() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF OLD.package_id IS DISTINCT FROM NEW.package_id OR OLD.grants IS DISTINCT FROM NEW.grants THEN
    DELETE FROM form_plugin_event_rules r WHERE r.project_id=NEW.project_id AND r.key=NEW.key
    AND NOT EXISTS (
     SELECT FROM form_plugin_packages p
     CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'events') s
     CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'reads') d
     CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'kinds') k
     JOIN project_forms f ON f.id=r.form_id
     WHERE p.id=NEW.package_id AND p.library_revoked_at IS NULL AND s->>'id'=r.subscription
       AND d->>'id'=s->>'read' AND f.key=d->>'form_key' AND f.project_id=r.project_id AND f.archived_at IS NULL
       AND k->>'key'=r.kind AND k->>'subscription'=r.subscription AND (s->'on') ? r.write
       AND (r.field IS NULL OR ((s->'fields') ? r.field AND (d->'fields') ? r.field))
       AND sv_pe_field_current(r,f.schema)
       AND NEW.grants @> ARRAY['ui.display','events:'||r.subscription,'read:'||(d->>'id')]);
 END IF;
 UPDATE form_plugin_event_rules SET binding_generation=NEW.generation
 WHERE project_id=NEW.project_id AND key=NEW.key AND binding_generation<>NEW.generation;
 RETURN NEW;
END $$;

CREATE FUNCTION sv_pe_signal() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 w uuid; u uuid; p uuid; k text; g bigint;
BEGIN
 IF TG_TABLE_NAME='workspace_members' OR TG_TABLE_NAME='form_plugin_user_preferences' THEN
   u:=coalesce(NEW.user_id,OLD.user_id);
 END IF;
 IF TG_TABLE_NAME IN ('workspace_members','project_forms','form_permissions') THEN
   w:=coalesce(NEW.workspace_id,OLD.workspace_id);
 ELSE
   p:=coalesce(NEW.project_id,OLD.project_id);
   SELECT workspace_id INTO w FROM projects WHERE id=p;
 END IF;
 IF w IS NULL THEN RETURN NULL; END IF;
 IF TG_TABLE_NAME IN ('form_plugin_bindings','form_plugin_event_rules','form_plugin_contribution_layouts') THEN
   k:=coalesce(NEW.key,OLD.key);
   SELECT generation INTO g FROM form_plugin_bindings WHERE project_id=p AND key=k;
   IF TG_TABLE_NAME='form_plugin_bindings' AND TG_OP='DELETE' THEN g:=OLD.generation; END IF;
   PERFORM pg_notify('sv_plugin_binding_changed',jsonb_build_object('w',w,'project_id',p,'key',k,'generation',g)::text);
 ELSE
   PERFORM pg_notify('sv_plugin_resync',jsonb_build_object('w',w,'u',u)::text);
 END IF;
 RETURN NULL;
EXCEPTION WHEN OTHERS THEN RAISE WARNING 'plugin event invalidation skipped (%)', SQLSTATE; RETURN NULL;
END $$;

CREATE FUNCTION sv_pe_overflow(w uuid, f uuid) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 IF current_setting('sv.pe_overflow',true) IS DISTINCT FROM '1' THEN
   PERFORM set_config('sv.pe_overflow','1',true);
   PERFORM pg_notify('sv_plugin_event',jsonb_build_object('overflow',true,'w',w,'form',f)::text);
 END IF;
END $$;

CREATE FUNCTION sv_pe_track_created() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE ids uuid[]:=coalesce(nullif(current_setting('sv.pe_new',true),''),'{}')::uuid[];
BEGIN
 IF cardinality(ids)<256 THEN
   PERFORM set_config('sv.pe_new',array_append(ids,NEW.id)::text,true);
 ELSE
   PERFORM set_config('sv.pe_saturated','1',true);
   PERFORM sv_pe_overflow(NEW.workspace_id,NEW.form_id);
 END IF;
 RETURN NULL;
EXCEPTION WHEN OTHERS THEN RAISE WARNING 'plugin creation tracking skipped (%)', SQLSTATE; RETURN NULL;
END $$;

CREATE FUNCTION sv_pe_match() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 rec form_records; rule record; prev jsonb; next_val jsonb; prior_values jsonb;
 ids uuid[]:=coalesce(nullif(current_setting('sv.pe_new',true),''),'{}')::uuid[];
 n integer:=coalesce(nullif(current_setting('sv.pe_count',true),''),'0')::integer;
 operation text; actor uuid;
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
     'actor',actor,'notify_actor',rule.notify_actor,'transition',nullif(current_setting('sv.transition_key',true),''),
     'at',clock_timestamp())::text);
   n:=n+1;
   PERFORM set_config('sv.pe_count',n::text,true);
 END LOOP;
 RETURN NULL;
EXCEPTION WHEN OTHERS THEN RAISE WARNING 'plugin event skipped (%)', SQLSTATE; RETURN NULL;
END $$;

CREATE TRIGGER sv_pe_track AFTER INSERT ON form_records FOR EACH ROW EXECUTE FUNCTION sv_pe_track_created();
CREATE CONSTRAINT TRIGGER sv_pe_created AFTER INSERT ON form_records DEFERRABLE INITIALLY DEFERRED
 FOR EACH ROW EXECUTE FUNCTION sv_pe_match();
CREATE TRIGGER sv_pe_changed AFTER UPDATE OF values ON form_records FOR EACH ROW EXECUTE FUNCTION sv_pe_match();
CREATE TRIGGER sv_pe_rebind AFTER UPDATE ON form_plugin_bindings FOR EACH ROW EXECUTE FUNCTION sv_pe_rebind();
CREATE TRIGGER sv_pe_binding_signal AFTER INSERT OR UPDATE OR DELETE ON form_plugin_bindings FOR EACH ROW EXECUTE FUNCTION sv_pe_signal();
CREATE CONSTRAINT TRIGGER sv_pe_rule_signal AFTER INSERT OR UPDATE OR DELETE ON form_plugin_event_rules DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION sv_pe_signal();
CREATE CONSTRAINT TRIGGER sv_pe_layout_signal AFTER INSERT OR UPDATE OR DELETE ON form_plugin_contribution_layouts DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION sv_pe_signal();
CREATE TRIGGER sv_pe_pref_signal AFTER INSERT OR UPDATE OR DELETE ON form_plugin_user_preferences FOR EACH ROW EXECUTE FUNCTION sv_pe_signal();
CREATE TRIGGER sv_pe_member_signal AFTER INSERT OR UPDATE OR DELETE ON workspace_members FOR EACH ROW EXECUTE FUNCTION sv_pe_signal();
CREATE TRIGGER sv_pe_schema_signal AFTER UPDATE OF schema,archived_at,title_template ON project_forms FOR EACH ROW EXECUTE FUNCTION sv_pe_signal();
CREATE TRIGGER sv_pe_policy_signal AFTER INSERT OR UPDATE OR DELETE ON form_permissions FOR EACH ROW EXECUTE FUNCTION sv_pe_signal();
