-- Side storage of `secret` form field values (design DESIGN-SECRET-FIELD section 5.1) and the
-- append-only audit trail of every set, replace, clear and reveal.
-- `form_record_secrets` holds AES-256-GCM envelopes only: the nonce and the ciphertext with its
-- 16-byte tag. The plaintext never reaches a table. The row is deleted with its record.
-- `form_secret_audit` has no foreign keys: audit rows outlive records, forms and users. Triggers
-- refuse UPDATE, DELETE and TRUNCATE so the trail is append-only.
-- Safe to run again.

CREATE TABLE IF NOT EXISTS form_record_secrets (
  record_id     UUID        NOT NULL REFERENCES form_records(id) ON DELETE CASCADE,
  field_id      TEXT        NOT NULL,
  workspace_id  UUID        NOT NULL,
  form_id       UUID        NOT NULL,
  key_id        TEXT        NOT NULL CHECK (key_id ~ '^[a-z0-9][a-z0-9_-]{0,31}$'),
  nonce         BYTEA       NOT NULL CHECK (octet_length(nonce) = 12),
  ciphertext    BYTEA       NOT NULL CHECK (octet_length(ciphertext) BETWEEN 17 AND 4112),
  updated_by    UUID        NULL,
  updated_kind  TEXT        NOT NULL CHECK (updated_kind IN ('user', 'bot', 'delegated')),
  created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (record_id, field_id)
);
CREATE INDEX IF NOT EXISTS idx_form_record_secrets_form ON form_record_secrets (form_id, field_id);
CREATE INDEX IF NOT EXISTS idx_form_record_secrets_key  ON form_record_secrets (key_id);

CREATE TABLE IF NOT EXISTS form_secret_audit (
  id            UUID        PRIMARY KEY,
  occurred_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
  workspace_id  UUID        NOT NULL,
  project_id    UUID        NOT NULL,
  form_id       UUID        NOT NULL,
  record_id     UUID        NULL,
  field_id      TEXT        NOT NULL,
  field_key     TEXT        NOT NULL,
  event         TEXT        NOT NULL CHECK (event IN (
                  'set', 'replaced', 'cleared', 'revealed', 'reveal_denied',
                  'reveal_rate_limited', 'reveal_unavailable', 'field_removed')),
  actor_kind    TEXT        NOT NULL CHECK (actor_kind IN ('user', 'bot', 'delegated', 'system')),
  actor_id      UUID        NULL,
  client_ip     INET        NULL,
  user_agent    TEXT        NULL CHECK (user_agent IS NULL OR char_length(user_agent) <= 256),
  request_id    UUID        NULL,
  detail        JSONB       NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(detail) = 'object')
);
CREATE INDEX IF NOT EXISTS idx_form_secret_audit_actor  ON form_secret_audit (actor_id, event, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_form_secret_audit_record ON form_secret_audit (record_id, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_form_secret_audit_form   ON form_secret_audit (form_id, occurred_at DESC);

CREATE OR REPLACE FUNCTION form_secret_audit_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'form_secret_audit is append-only' USING ERRCODE = 'restrict_violation';
END
$$;

DROP TRIGGER IF EXISTS form_secret_audit_no_change ON form_secret_audit;
CREATE TRIGGER form_secret_audit_no_change BEFORE UPDATE OR DELETE ON form_secret_audit
  FOR EACH ROW EXECUTE FUNCTION form_secret_audit_append_only();
DROP TRIGGER IF EXISTS form_secret_audit_no_truncate ON form_secret_audit;
CREATE TRIGGER form_secret_audit_no_truncate BEFORE TRUNCATE ON form_secret_audit
  FOR EACH STATEMENT EXECUTE FUNCTION form_secret_audit_append_only();
