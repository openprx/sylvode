CREATE INDEX form_records_active_visitor_claim
    ON form_records (form_id, (source->>'site_id'), (source->>'site_visitor_id'), id)
    WHERE archived_at IS NULL AND source->>'kind' = 'site';
