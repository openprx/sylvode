WITH members AS (
    SELECT * FROM sprint_item_results WHERE sprint_id=$1
), finished AS (
    SELECT DISTINCT work_item_id AS id,title FROM members
    WHERE final_scope AND (outcome='completed' OR ((removed_at IS NULL OR outcome='cancelled') AND result_state=ANY($2)))
), repeated AS (
    SELECT m.work_item_id AS id,m.title,count(DISTINCT h.sprint_id) AS count
    FROM (SELECT DISTINCT work_item_id,title FROM members) m
    JOIN sprint_item_results h ON h.work_item_id=m.work_item_id
    WHERE h.added_at<=coalesce((SELECT ended_at FROM sprints WHERE id=$1),now())
    GROUP BY m.work_item_id,m.title HAVING count(DISTINCT h.sprint_id)>=2
)
SELECT jsonb_build_object(
    'planned',(SELECT count(DISTINCT work_item_id) FROM members WHERE added_at<=started_at AND (removed_at IS NULL OR removed_at>started_at)),
    'completed',(SELECT count(*) FROM finished),
    'completed_items',coalesce((SELECT jsonb_agg(to_jsonb(f) ORDER BY title,id) FROM finished f),'[]'),
    'carried_over',coalesce((SELECT jsonb_agg(jsonb_build_object('id',work_item_id,'title',title,'target_sprint_id',carried_to_sprint_id) ORDER BY title,work_item_id)
                             FROM members WHERE outcome='carried_over' OR carried_to_sprint_id IS NOT NULL),'[]'),
    'multi_sprint_items',coalesce((SELECT jsonb_agg(to_jsonb(r) ORDER BY count DESC,title,id) FROM repeated r),'[]')
) AS retro
