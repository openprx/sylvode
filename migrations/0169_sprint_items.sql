-- The migration runner holds one transaction through validation, backfill and column removal.
LOCK TABLE work_items, sprints IN ACCESS EXCLUSIVE MODE;
DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM work_items wi JOIN sprints s ON s.id = wi.sprint_id
        WHERE wi.project_id <> s.project_id
    ) THEN
        RAISE EXCEPTION '0169: reconcile cross-project sprint assignments before migrating';
    END IF;
END $$;

ALTER TABLE sprints ADD COLUMN started_at timestamptz, ADD COLUMN ended_at timestamptz,
    ADD COLUMN closing_finished_states text[], ADD COLUMN legacy_closed_by timestamptz;
-- Legacy webhooks read the sprint row asynchronously after commit. A snapshot
-- can bound the transition, but even a close webhook can observe a later rename.
CREATE TEMP TABLE legacy_sprint_bounds ON COMMIT DROP AS
WITH snapshots AS (
    SELECT h.workspace_id, d.payload #>> '{project,id}' AS project_id,
           d.payload #>> '{data,sprint,id}' AS sprint_id, d.payload #>> '{data,sprint,status}' AS status,
           CASE WHEN pg_input_is_valid(d.payload #>> '{data,sprint,updated_at}', 'timestamptz')
                THEN (d.payload #>> '{data,sprint,updated_at}')::timestamptz END AS edited_at
    FROM webhook_deliveries d JOIN webhooks h ON h.id=d.webhook_id
    WHERE d.event_type IN ('sprint.created','sprint.started','sprint.updated','sprint.completed','sprint.cancelled')
)
SELECT s.id, s.status, max(e.edited_at) FILTER (WHERE e.status IN ('planned','active')) AS open_at,
       least(s.updated_at, min(e.edited_at) FILTER (WHERE e.status=s.status)) AS closed_by
FROM sprints s JOIN projects p ON p.id=s.project_id
LEFT JOIN snapshots e ON e.workspace_id=p.workspace_id AND e.project_id=p.id::text AND e.sprint_id=s.id::text
    AND e.edited_at BETWEEN s.created_at AND s.updated_at
WHERE s.status IN ('completed','cancelled')
GROUP BY s.id;

UPDATE sprints SET started_at = COALESCE(start_date::timestamptz, created_at)
 WHERE status IN ('active','completed');
UPDATE sprints s SET legacy_closed_by = b.closed_by, closing_finished_states = ARRAY(
    SELECT st.key FROM workflow_states st
    WHERE st.workflow_id = coalesce(p.workflow_id, ws.workflow_id,
        (SELECT id FROM workflows WHERE is_system_default ORDER BY created_at LIMIT 1))
      AND (st.is_terminal OR st.category IN ('done','completed'))
) FROM legacy_sprint_bounds b, projects p JOIN workspaces ws ON ws.id = p.workspace_id
WHERE b.id = s.id AND p.id = s.project_id;

CREATE TABLE sprint_items (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    sprint_id uuid NOT NULL REFERENCES sprints ON DELETE CASCADE,
    work_item_id uuid NOT NULL REFERENCES work_items ON DELETE CASCADE,
    added_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    added_by uuid REFERENCES users ON DELETE SET NULL,
    added_via text NOT NULL CHECK (added_via IN ('manual','carried','created_in')),
    carried_from_sprint_id uuid REFERENCES sprints ON DELETE SET NULL,
    removed_at timestamptz,
    removed_by uuid REFERENCES users ON DELETE SET NULL,
    outcome text CHECK (outcome IN ('completed','carried_over','removed','cancelled')),
    finished_at_close boolean,
    carried_to_sprint_id uuid REFERENCES sprints ON DELETE SET NULL,
    -- A closed interval with a NULL outcome preserves an unprovable legacy result.
    CHECK ((removed_at IS NULL) = (outcome IS NULL)
           OR (removed_at IS NOT NULL AND removed_at = added_at AND outcome IS NULL AND finished_at_close IS NULL))
);
CREATE UNIQUE INDEX sprint_items_open_pair ON sprint_items (sprint_id, work_item_id) WHERE removed_at IS NULL;
CREATE INDEX sprint_items_open_item ON sprint_items (work_item_id, sprint_id) WHERE removed_at IS NULL;
CREATE INDEX sprint_items_history ON sprint_items (work_item_id, added_at DESC);
CREATE INDEX sprint_items_scope ON sprint_items (sprint_id, added_at);

-- Legacy closure moved every unfinished item out. A retained assignment
-- witnessed before an open sprint edit therefore survived closure. Use the
-- last assignment change, or the last item edit when only the column remains.
-- Item creation alone cannot date the assignment. Without a witness, preserve
-- a closed history row without claiming time in scope or a closing decision.
WITH memberships AS (
    SELECT wi.sprint_id, wi.id AS work_item_id,
           coalesce(assignment.created_at, wi.created_at) AS added_at,
           CASE WHEN assignment.created_at IS NULL THEN wi.created_by ELSE assignment.user_id END AS added_by,
           b.status, b.closed_by,
           coalesce(assignment.created_at, greatest(wi.created_at,wi.updated_at)) < b.open_at
               AND b.open_at <= b.closed_by AS survived_close
    FROM work_items wi
    LEFT JOIN legacy_sprint_bounds b ON b.id=wi.sprint_id
    LEFT JOIN LATERAL (
        SELECT a.created_at, a.user_id, a.detail->>'to' AS target FROM activities a
        WHERE a.issue_id=wi.id AND a.action='sprint_changed'
        ORDER BY a.created_at DESC, a.id DESC LIMIT 1
    ) assignment ON assignment.target=wi.sprint_id::text
    WHERE wi.sprint_id IS NOT NULL
)
INSERT INTO sprint_items (sprint_id,work_item_id,added_at,added_by,added_via,removed_at,finished_at_close,outcome)
SELECT sprint_id,work_item_id,added_at,added_by,'manual',
       CASE WHEN survived_close THEN closed_by WHEN closed_by IS NOT NULL THEN added_at END,
       CASE WHEN survived_close THEN true END,
       CASE WHEN survived_close AND status='cancelled' THEN 'cancelled'
            WHEN survived_close THEN 'completed'
            WHEN added_at > closed_by THEN 'removed' END
FROM memberships;
ALTER TABLE work_items DROP COLUMN sprint_id;
DROP INDEX sprints_one_active_per_project;

CREATE VIEW work_item_sprint_history AS
SELECT si.work_item_id, jsonb_agg(jsonb_build_object(
    'id', s.id, 'name', s.name, 'status', s.status, 'start_date', s.start_date,
    'end_date', s.end_date, 'current', si.removed_at IS NULL, 'outcome', si.outcome,
    'added_at', si.added_at, 'removed_at', si.removed_at,
    'carried_from', si.carried_from_sprint_id, 'carried_to', si.carried_to_sprint_id
) ORDER BY (si.removed_at IS NULL) DESC, COALESCE(si.removed_at, si.added_at) DESC, si.id) AS sprints
FROM sprint_items si JOIN sprints s ON s.id = si.sprint_id
JOIN work_items wi ON wi.id = si.work_item_id AND wi.project_id = s.project_id
GROUP BY si.work_item_id;

CREATE VIEW sprint_item_results AS
SELECT si.*, wi.title, wi.state, s.project_id, s.started_at, coalesce(s.ended_at,s.legacy_closed_by) AS ended_at,
       (si.removed_at IS NULL OR si.finished_at_close IS NOT NULL) AS final_scope
FROM sprint_items si
JOIN sprints s ON s.id=si.sprint_id
JOIN work_items wi ON wi.id=si.work_item_id AND wi.project_id=s.project_id;
