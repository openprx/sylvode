WITH cycle AS (
    SELECT project_id, started_at, ended_at, coalesce(start_date, started_at::date, created_at::date) AS first_day,
           coalesce(end_date, coalesce(start_date, started_at::date, created_at::date) + 13) AS last_day,
           coalesce(ended_at, now()) AS as_of
    FROM sprints WHERE id=$1
), members AS (
    SELECT r.*, (outcome='completed' OR ((removed_at IS NULL OR outcome='cancelled') AND result_state=ANY($2))) IS TRUE AS done
    FROM sprint_item_results r WHERE sprint_id=$1
), totals AS (
    SELECT count(DISTINCT work_item_id) FILTER (WHERE added_at<=started_at AND (removed_at IS NULL OR removed_at>started_at)) AS committed,
           count(*) FILTER (WHERE added_at>started_at) AS added,
           count(*) FILTER (WHERE outcome='removed') AS removed,
           count(*) FILTER (WHERE added_via='carried') AS carried_in,
           count(DISTINCT work_item_id) FILTER (WHERE final_scope AND done) AS completed,
           count(DISTINCT work_item_id) FILTER (WHERE final_scope AND NOT done) AS remaining
    FROM members
), days AS (
    SELECT c.first_day+n AS day, least((c.first_day+n+1)::timestamptz - interval '1 microsecond', c.as_of) AS cutoff
    FROM cycle c CROSS JOIN LATERAL generate_series(0,least(119,c.last_day-c.first_day,c.as_of::date-c.first_day)) AS n
), series AS (
    SELECT day, count(m.id) AS scope, count(m.id) FILTER (WHERE NOT (coalesce(next_change.before_state,m.state)=ANY($2))) AS remaining
    FROM days LEFT JOIN members m ON m.added_at<=cutoff AND (m.removed_at IS NULL OR m.removed_at>cutoff OR m.removed_at=(SELECT ended_at FROM cycle))
    LEFT JOIN LATERAL (SELECT a.detail->>'from' AS before_state FROM activities a
        WHERE a.issue_id=m.work_item_id AND a.action='status_changed' AND a.created_at>cutoff
        ORDER BY a.created_at,a.id LIMIT 1) next_change ON true
    GROUP BY day
), metrics AS (
    SELECT t.*, greatest(0,least(last_day-first_day+1,as_of::date-first_day+1)) AS days_elapsed,
           greatest(0,least(last_day-first_day+1,last_day-as_of::date)) AS days_left,
           greatest(1,last_day-first_day+1) AS duration
    FROM totals t CROSS JOIN cycle
)
SELECT jsonb_build_object('committed_at_start',committed,'added_after_start',added,'removed',removed,
    'carried_in',carried_in,'completed',completed,'remaining',remaining,
    'completion_pct',coalesce(round(100.0*completed/nullif(completed+remaining,0),1),0),
    'days_elapsed',days_elapsed,'days_left',days_left,
    'health',CASE WHEN remaining=0 OR remaining*duration<=(completed+remaining)*days_left THEN 'on_track'
                  WHEN days_left>0 AND remaining*duration<=(completed+remaining)*(days_left+0.2*duration) THEN 'at_risk'
                  ELSE 'off_track' END,
    'burndown',coalesce((SELECT jsonb_agg(to_jsonb(series) ORDER BY day) FROM series),'[]')) AS stats
FROM metrics
