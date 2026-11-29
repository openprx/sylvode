-- Keep the completion time after releasing a source so a queued request can detect overlap.
CREATE TABLE IF NOT EXISTS package_index_refresh_claims (
  source_id TEXT PRIMARY KEY CHECK (source_id ~ '^[a-z][a-z0-9-]{0,31}$'),
  token UUID,
  claimed_until TIMESTAMPTZ,
  completed_at TIMESTAMPTZ,
  CHECK ((token IS NULL) = (claimed_until IS NULL))
);
