ALTER TABLE sprints ADD COLUMN started_at timestamptz, ADD COLUMN ended_at timestamptz;
UPDATE sprints SET started_at = COALESCE(start_date::timestamptz, created_at)
 WHERE status IN ('active','completed');
UPDATE sprints SET ended_at = updated_at WHERE status IN ('completed','cancelled');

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
    carried_to_sprint_id uuid REFERENCES sprints ON DELETE SET NULL,
    CHECK ((removed_at IS NULL) = (outcome IS NULL))
);
CREATE UNIQUE INDEX sprint_items_open_pair ON sprint_items (sprint_id, work_item_id) WHERE removed_at IS NULL;
CREATE INDEX sprint_items_open_item ON sprint_items (work_item_id, sprint_id) WHERE removed_at IS NULL;
CREATE INDEX sprint_items_history ON sprint_items (work_item_id, added_at DESC);
CREATE INDEX sprint_items_scope ON sprint_items (sprint_id, added_at);

INSERT INTO sprint_items (sprint_id, work_item_id, added_at, added_by, added_via)
SELECT sprint_id, id, created_at, created_by, 'manual' FROM work_items WHERE sprint_id IS NOT NULL;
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

-- Closed memberships retain their result even when an item later reopens.
-- Cancellation records 'cancelled' for every item, so recover its closing state from the log.
CREATE VIEW sprint_item_results AS
SELECT si.*, wi.title, wi.state, s.project_id, s.started_at, s.ended_at,
       (si.removed_at IS NULL OR si.removed_at=s.ended_at) AS final_scope,
       CASE WHEN si.outcome = 'cancelled' THEN coalesce((
           SELECT a.detail->>'from' FROM activities a
           WHERE a.issue_id=wi.id AND a.action='status_changed' AND a.created_at>si.removed_at
           ORDER BY a.created_at,a.id LIMIT 1
       ),wi.state) ELSE wi.state END AS result_state
FROM sprint_items si
JOIN sprints s ON s.id=si.sprint_id
JOIN work_items wi ON wi.id=si.work_item_id AND wi.project_id=s.project_id;
