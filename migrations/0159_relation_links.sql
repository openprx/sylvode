-- Keep DDL and conversion atomic under both the API and psql migration runners.
DO $migration$
DECLARE
    dropped_links bigint;
    dropped_values bigint;
    cleared_values bigint;
BEGIN
    LOCK TABLE project_forms, form_schema_versions, form_records, form_record_links, form_record_field_index
        IN SHARE ROW EXCLUSIVE MODE;
    -- Stored field keys take the schema parser's canonical spelling, so later key matches are exact.
    CREATE FUNCTION pg_temp.canonical_field_keys(fields jsonb) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $canon$
        SELECT coalesce(jsonb_agg(CASE WHEN k ~ '^[a-z][a-z0-9_]*$' THEN jsonb_set(d, '{key}', to_jsonb(k)) ELSE d END
            ORDER BY o), '[]'::jsonb)
        FROM jsonb_array_elements(fields) WITH ORDINALITY AS x(d, o), lower(btrim(d->>'key', E' \t\n\r\f\v')) AS k
    $canon$;
    UPDATE project_forms SET schema=jsonb_set(schema, '{fields}', pg_temp.canonical_field_keys(schema->'fields'))
        WHERE jsonb_typeof(schema->'fields')='array';
    UPDATE form_schema_versions SET schema=jsonb_set(schema, '{fields}', pg_temp.canonical_field_keys(schema->'fields'))
        WHERE jsonb_typeof(schema->'fields')='array';
    DROP FUNCTION pg_temp.canonical_field_keys(jsonb);
    ALTER TABLE form_record_links ADD COLUMN field_id text;

    CREATE TEMP TABLE relation_fields ON COMMIT DROP AS
    SELECT f.workspace_id, f.project_id, f.id AS form_id, d->>'key' AS key,
           d->>'field_id' AS field_id, d#>>'{relation,form_key}' AS target_form,
           coalesce(d#>>'{relation,cardinality}', 'one') AS cardinality
    FROM project_forms f CROSS JOIN LATERAL jsonb_array_elements(
        CASE jsonb_typeof(f.schema->'fields') WHEN 'array' THEN f.schema->'fields' ELSE '[]'::jsonb END) d
    WHERE d->>'type' = 'relation' AND d#>>'{relation,relation_type}' IS DISTINCT FROM 'parent_child';

    CREATE TEMP TABLE relation_inputs ON COMMIT DROP AS
    SELECT f.*, r.id AS source_id, NULL::uuid AS link_id, NULL::timestamptz AS linked_at,
           coalesce(v->>'record_id', v->>'id', v#>>'{}') AS raw_target, ord, true AS unambiguous
    FROM relation_fields f JOIN form_records r USING (workspace_id, project_id, form_id)
    CROSS JOIN LATERAL jsonb_array_elements(CASE
        WHEN jsonb_typeof(r.values->f.key) = 'array' THEN r.values->f.key
        WHEN r.values ? f.key THEN jsonb_build_array(r.values->f.key) ELSE '[]'::jsonb END)
        WITH ORDINALITY AS items(v, ord)
    UNION ALL
    SELECT f.*, r.id, l.id, l.created_at, l.target_id, NULL::bigint,
           count(*) OVER (PARTITION BY l.id) = 1 AND l.target_type = 'form_record'
    FROM relation_fields f JOIN form_records r USING (workspace_id, project_id, form_id)
    JOIN form_record_links l ON l.source_record_id = r.id AND l.relation_type = 'relation'
        AND l.workspace_id = f.workspace_id AND l.project_id = f.project_id
        AND (lower(btrim(l.metadata->>'relation_field', E' \t\n\r\f\v')) = f.key
             OR lower(btrim(l.relation_key, E' \t\n\r\f\v')) = f.key);

    CREATE TEMP TABLE relation_members ON COMMIT DROP AS
    WITH resolved AS (
        SELECT i.*, t.id AS target
        FROM relation_inputs i JOIN project_forms tf ON tf.project_id = i.project_id
            AND tf.workspace_id = i.workspace_id AND tf.key = i.target_form AND tf.archived_at IS NULL
        JOIN form_records t ON t.form_id = tf.id AND t.project_id = i.project_id
            AND t.workspace_id = i.workspace_id AND t.archived_at IS NULL
            AND t.id = CASE WHEN pg_input_is_valid(i.raw_target, 'uuid') THEN i.raw_target::uuid END
        WHERE i.unambiguous AND nullif(i.field_id, '') IS NOT NULL AND nullif(i.key,'') IS NOT NULL
          AND i.cardinality IN ('one','many') AND 1 = (
              SELECT count(*) FROM relation_fields f WHERE f.form_id=i.form_id AND (f.field_id=i.field_id OR f.key=i.key))
    ), distinct_members AS (
        SELECT workspace_id, project_id, source_id, field_id, key, cardinality, target,
               min(ord) AS json_order, max(linked_at) AS newest, min(linked_at) AS oldest,
               (array_agg(link_id ORDER BY linked_at DESC, link_id) FILTER (WHERE link_id IS NOT NULL))[1] AS kept
        FROM resolved GROUP BY workspace_id, project_id, source_id, field_id, key, cardinality, target
    ), ranked AS (
        SELECT m.*, row_number() OVER (PARTITION BY source_id, field_id ORDER BY
            CASE WHEN cardinality = 'one' THEN json_order END NULLS LAST,
            CASE WHEN cardinality = 'one' THEN newest END DESC NULLS LAST,
            oldest NULLS LAST, json_order NULLS LAST, target) AS position
        FROM distinct_members m
    )
    SELECT * FROM ranked WHERE position <= CASE cardinality WHEN 'many' THEN 200 ELSE 1 END;

    DELETE FROM form_record_links l WHERE EXISTS (SELECT FROM relation_inputs i WHERE i.link_id = l.id)
        AND NOT EXISTS (SELECT FROM relation_members m WHERE m.kept = l.id);
    GET DIAGNOSTICS dropped_links = ROW_COUNT;
    UPDATE form_record_links l SET field_id = m.field_id, relation_key = m.key, target_id = m.target::text
    FROM relation_members m WHERE l.id = m.kept;
    INSERT INTO form_record_links(workspace_id, project_id, source_record_id, relation_key,
                                  target_id, field_id, relation_type, target_type)
    SELECT workspace_id, project_id, source_id, key, target::text, field_id, 'relation', 'form_record'
    FROM relation_members WHERE kept IS NULL;

    SELECT count(*) INTO dropped_values FROM relation_inputs i WHERE i.link_id IS NULL AND NOT EXISTS
        (SELECT FROM relation_members m WHERE m.source_id=i.source_id AND m.field_id=i.field_id
         AND m.target=CASE WHEN pg_input_is_valid(i.raw_target,'uuid') THEN i.raw_target::uuid END);
    RAISE NOTICE 'relation conversion dropped % legacy links and % unresolved or excess JSON references',
        dropped_links, dropped_values;
    UPDATE form_records r SET values = r.values - f.keys
    FROM (SELECT form_id, array_agg(key) FILTER (WHERE key IS NOT NULL) AS keys
          FROM relation_fields GROUP BY form_id) f WHERE r.form_id=f.form_id AND r.values ?| f.keys;
    DELETE FROM form_record_field_index i USING relation_fields f WHERE i.form_id=f.form_id AND i.field_key=f.key;

    -- A removed relation can still occur in untouched rows and in a stored title.
    CREATE TEMP TABLE relation_history ON COMMIT DROP AS
    SELECT r.form_id,f.schema_version AS version,r.key FROM relation_fields r JOIN project_forms f ON f.id=r.form_id UNION
    SELECT v.form_id,v.version,d->>'key' FROM form_schema_versions v CROSS JOIN LATERAL jsonb_array_elements(
        CASE jsonb_typeof(v.schema->'fields') WHEN 'array' THEN v.schema->'fields' ELSE '[]'::jsonb END) d
    WHERE d->>'type'='relation' AND d#>>'{relation,relation_type}' IS DISTINCT FROM 'parent_child'
        AND d->>'key' IS NOT NULL;
    -- Relation values never stay in record JSON. A key that ever held a relation and is not a
    -- relation now is cleared outright, including a value written after the key was reused.
    CREATE TEMP TABLE retired_record_keys ON COMMIT DROP AS
    SELECT r.id, h.key FROM form_records r
    JOIN (SELECT DISTINCT form_id,key FROM relation_history) h ON h.form_id=r.form_id WHERE r.values ? h.key;
    SELECT count(*) INTO cleared_values FROM retired_record_keys;
    RAISE NOTICE 'relation conversion cleared % values at keys that are no longer relations', cleared_values;
    UPDATE form_records r SET values=r.values - removed.keys, title=r.id::text FROM (
        SELECT id,array_agg(key) AS keys FROM retired_record_keys GROUP BY id
    ) removed WHERE r.id=removed.id;
    DELETE FROM form_record_field_index i USING (SELECT DISTINCT form_id,key FROM relation_history) h
        WHERE i.form_id=h.form_id AND i.field_key=h.key;
    CREATE TEMP TABLE relation_title_forms ON COMMIT DROP AS
    SELECT DISTINCT f.id FROM project_forms f JOIN relation_history h ON h.form_id=f.id
    WHERE strpos(f.title_template,'{' || h.key || '}')>0 AND NOT EXISTS (
        SELECT FROM jsonb_array_elements(CASE jsonb_typeof(f.schema->'fields')
            WHEN 'array' THEN f.schema->'fields' ELSE '[]'::jsonb END) d
        WHERE d->>'key'=h.key AND (d->>'type' <> 'relation' OR d#>>'{relation,relation_type}'='parent_child'));
    UPDATE project_forms f SET title_template='{id}' FROM relation_title_forms t WHERE f.id=t.id;
    -- Templates were never versioned. A title written under a relation-bearing
    -- schema (or an unknown version) cannot be proven safe from the current template.
    UPDATE form_records r SET title=r.id::text
    FROM project_forms f WHERE r.form_id=f.id AND (
        EXISTS (SELECT FROM relation_title_forms t WHERE t.id=r.form_id) OR
        EXISTS (SELECT FROM relation_history h WHERE h.form_id=r.form_id AND (
            h.version=r.schema_version OR (r.schema_version IS DISTINCT FROM f.schema_version AND NOT EXISTS (
                SELECT FROM form_schema_versions v WHERE v.form_id=r.form_id AND v.version=r.schema_version
            ))
        ))
    );

    CREATE UNIQUE INDEX form_record_field_relation_member ON form_record_links(source_record_id, field_id, target_id)
        WHERE field_id IS NOT NULL;
    CREATE INDEX form_record_field_relation_reverse ON form_record_links(project_id, target_id, field_id, source_record_id)
        WHERE field_id IS NOT NULL;
    CREATE INDEX form_records_active_creator ON form_records(form_id, created_by, id) WHERE archived_at IS NULL;

    CREATE TABLE form_create_receipts (
        event_id uuid PRIMARY KEY REFERENCES business_events(id) ON DELETE CASCADE,
        record_id uuid NOT NULL REFERENCES form_records(id) ON DELETE CASCADE,
        principal_kind text NOT NULL,
        principal_id uuid NOT NULL
    );
    INSERT INTO form_create_receipts
    SELECT e.id,r.id,CASE WHEN e.source->>'type'='plugin' THEN 'plugin:' || (e.source->>'installation') ELSE 'user' END,e.actor_id FROM business_events e JOIN form_records r
        ON r.workspace_id=e.workspace_id AND r.project_id=e.project_id
        AND r.id::text=e.aggregate_id AND r.created_by=e.actor_id
    WHERE e.event_type='form.record.created' AND e.idempotency_key IS NOT NULL
      AND (e.source->>'type' IS DISTINCT FROM 'plugin' OR pg_input_is_valid(e.source->>'installation','uuid'));
END
$migration$;
