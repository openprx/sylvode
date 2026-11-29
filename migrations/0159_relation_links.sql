-- Keep DDL and conversion atomic under both the API and psql migration runners.
DO $migration$
DECLARE
    dropped_links bigint;
    dropped_values bigint;
BEGIN
    LOCK TABLE project_forms, form_records, form_record_links, form_record_field_index
        IN SHARE ROW EXCLUSIVE MODE;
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
        AND (l.metadata->>'relation_field' = f.key OR l.relation_key = f.key);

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
    -- A values-less update could stamp a later version on unchanged JSON. Check
    -- the stored representation as well as the schema on both sides of a key reuse.
    CREATE FUNCTION form_reused_key_matches(schema_doc jsonb, field_key text, cell jsonb)
    RETURNS boolean LANGUAGE sql IMMUTABLE AS $matches$
        SELECT EXISTS (
            SELECT FROM jsonb_path_query(schema_doc, '$.fields[*]') d
            WHERE d->>'key'=field_key AND CASE
                WHEN d#>>'{relation,relation_type}'='parent_child' THEN true
                WHEN d->>'type'='relation' THEN false
                WHEN cell IS NULL THEN false
                WHEN jsonb_path_exists(cell, '$[*] ? (exists(@.record_id) || exists(@.form_key))') THEN false
                WHEN d->>'type' IN ('integer','progress','rating') THEN
                    cell->>'type'=d->>'type' AND jsonb_typeof(cell->'value')='number'
                WHEN d->>'type' IN ('number','amount') THEN
                    cell->>'type'=CASE d->>'type' WHEN 'number' THEN 'decimal' ELSE 'amount' END
                    AND jsonb_typeof(cell->'decimal')='string'
                WHEN d->>'type'='boolean' THEN jsonb_typeof(cell)='boolean'
                WHEN d->>'type'='multi_select' THEN jsonb_typeof(cell)='array'
                    AND NOT jsonb_path_exists(cell, '$[*] ? (@.type() != "string")')
                WHEN d->>'type'='member' THEN jsonb_typeof(cell->'user_id')='string'
                WHEN d->>'type'='location' THEN jsonb_typeof(cell)='string' OR
                    (jsonb_typeof(cell->'lat')='number' AND jsonb_typeof(cell->'lng')='number')
                WHEN d->>'type' IN ('image','attachment','child_table') THEN
                    NOT jsonb_path_exists(cell, '$[*] ? (exists(@.id))')
                ELSE jsonb_typeof(cell)='string'
            END
        )
    $matches$;
    CREATE TEMP TABLE retired_record_keys ON COMMIT DROP AS
    SELECT r.id, h.key
    FROM form_records r JOIN project_forms f ON f.id=r.form_id
    JOIN (SELECT DISTINCT form_id,key FROM relation_history) h ON h.form_id=r.form_id
    LEFT JOIN form_schema_versions v ON v.form_id=r.form_id AND v.version=r.schema_version
    WHERE NOT form_reused_key_matches(
        CASE WHEN f.schema_version=r.schema_version THEN f.schema ELSE v.schema END, h.key, r.values->h.key)
        OR NOT form_reused_key_matches(f.schema,h.key,r.values->h.key);
    UPDATE form_records r SET values=r.values - removed.keys, title=r.id::text FROM (
        SELECT id,array_agg(key) AS keys FROM retired_record_keys GROUP BY id
    ) removed WHERE r.id=removed.id AND r.values ?| removed.keys;
    DELETE FROM form_record_field_index i USING retired_record_keys k WHERE i.record_id=k.id AND i.field_key=k.key;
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
