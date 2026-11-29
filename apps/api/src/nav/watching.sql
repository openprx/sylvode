-- Resolve a person's list, or the single candidate being added, in one snapshot.
WITH targets AS (
    SELECT target_kind, target_id, position, last_seen_at FROM nav_watch_items
    WHERE user_id = $1 AND workspace_id = $2 AND $3::text IS NULL
    UNION ALL SELECT $3, $4::uuid, 0, now() WHERE $3 IS NOT NULL
)
SELECT t.target_kind AS kind, t.target_id AS id,
       COALESCE(p.id, f.project_id) AS project_id, m.role,
       CASE WHEN p.id IS NOT NULL THEN p.key || '-' || i.sequence_number END AS issue_key,
       CASE WHEN p.id IS NOT NULL THEN i.title ELSE r.title END AS title,
       i.state AS issue_state, r.created_by, r.values, r.archived_at IS NOT NULL AS archived,
       f.title_template, f.schema, policy.policy, graph.nodes,
       CASE WHEN p.id IS NOT NULL THEN
           i.updated_at > t.last_seen_at OR
           EXISTS (SELECT FROM comments c WHERE c.work_item_id = i.id AND c.updated_at > t.last_seen_at) OR
           EXISTS (SELECT FROM activities a WHERE (a.issue_id = i.id OR (a.resource_type = 'issue' AND a.resource_id = i.id))
                   AND a.created_at > t.last_seen_at)
       WHEN f.id IS NOT NULL THEN
           r.updated_at > t.last_seen_at OR
           EXISTS (SELECT FROM form_record_comments c WHERE c.record_id = r.id AND c.archived_at IS NULL AND c.updated_at > t.last_seen_at) OR
           EXISTS (SELECT FROM form_events e WHERE e.record_id = r.id AND e.created_at > t.last_seen_at) OR
           EXISTS (SELECT FROM business_events e WHERE e.workspace_id = $2 AND e.aggregate_type = 'form_record'
                   AND e.aggregate_id = r.id::text AND e.created_at > t.last_seen_at)
       ELSE false END AS updated
FROM targets t
JOIN workspace_members m ON m.user_id = $1 AND m.workspace_id = $2
LEFT JOIN work_items i ON t.target_kind = 'work_item' AND i.id = t.target_id
LEFT JOIN projects p ON p.id = i.project_id AND p.workspace_id = $2
LEFT JOIN form_records r ON t.target_kind = 'record' AND r.workspace_id = $2 AND r.id = t.target_id
LEFT JOIN project_forms f ON f.id = r.form_id AND f.workspace_id = $2 AND f.project_id = r.project_id
LEFT JOIN form_permissions policy ON policy.form_id = f.id AND policy.subject_type = 'role' AND policy.subject_id = lower(trim(m.role))
-- A relation can contain a title snapshot from another form. Load the reader-context
-- graph breadth first, stopping at the same budget. Missing nodes are restricted.
LEFT JOIN LATERAL (
    WITH RECURSIVE reachable(key) AS (
        SELECT lower(trim(field #>> '{relation,form_key}'))
        FROM jsonb_array_elements(CASE WHEN jsonb_typeof(f.schema->'fields') = 'array'
                                  THEN f.schema->'fields' ELSE '[]'::jsonb END) field
        WHERE trim(field->>'type') = 'relation' AND lower(trim(m.role)) = 'member'
        UNION
        SELECT lower(trim(field #>> '{relation,form_key}'))
        FROM reachable edge JOIN project_forms n ON n.key = edge.key AND n.project_id = f.project_id AND n.workspace_id = $2
        CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(n.schema->'fields') = 'array'
                                  THEN n.schema->'fields' ELSE '[]'::jsonb END) field
        WHERE trim(field->>'type') = 'relation'
    ), bounded AS MATERIALIZED (SELECT key FROM reachable LIMIT ($5::bigint + 1))
    SELECT CASE WHEN (SELECT count(*) FROM bounded) <= $5 THEN
        jsonb_agg(jsonb_build_object('key', n.key, 'schema', n.schema, 'policy', perm.policy)) END AS nodes
    FROM bounded b JOIN project_forms n ON n.key = b.key AND n.project_id = f.project_id AND n.workspace_id = $2
    LEFT JOIN form_permissions perm ON perm.form_id = n.id AND perm.subject_type = 'role' AND perm.subject_id = lower(trim(m.role))
) graph ON true
ORDER BY t.position
