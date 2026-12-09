-- Stage 2: Plugin external connectivity (settings, encrypted secrets + audit, egress grants,
-- provider cache, background job runs) and real payment gateway configs + webhook receipts.
-- Safe to run again: every object is guarded.

CREATE TABLE IF NOT EXISTS installation_settings (
  installation_id UUID PRIMARY KEY REFERENCES installations(id) ON DELETE CASCADE,
  workspace_id    UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  settings        JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(settings) = 'object'),
  updated_by      UUID NULL REFERENCES users(id) ON DELETE SET NULL,
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_installation_settings_workspace
  ON installation_settings (workspace_id);

CREATE TABLE IF NOT EXISTS installation_secrets (
  id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  installation_id UUID NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
  secret_key      VARCHAR(64) NOT NULL CHECK (secret_key ~ '^[a-z][a-z0-9_]{1,63}$'),
  key_id          VARCHAR(64) NOT NULL,
  nonce           BYTEA NOT NULL CHECK (octet_length(nonce) = 12),
  ciphertext      BYTEA NOT NULL CHECK (octet_length(ciphertext) BETWEEN 17 AND 4112),
  updated_by      UUID NULL REFERENCES users(id) ON DELETE SET NULL,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE (installation_id, secret_key)
);
CREATE INDEX IF NOT EXISTS idx_installation_secrets_workspace
  ON installation_secrets (workspace_id, installation_id);

-- Append-only audit trail for installation secrets; rows intentionally outlive deleted installations.
CREATE TABLE IF NOT EXISTS installation_secret_audit (
  id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    UUID NOT NULL,
  installation_id UUID NOT NULL,
  secret_key      VARCHAR(64) NOT NULL,
  action          VARCHAR(32) NOT NULL CHECK (action IN ('set','rotated','deleted','injected','cleared')),
  actor_id        UUID NULL,
  metadata        JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(metadata) = 'object'),
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_installation_secret_audit_installation
  ON installation_secret_audit (installation_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_installation_secret_audit_workspace
  ON installation_secret_audit (workspace_id, created_at DESC);

CREATE OR REPLACE FUNCTION installation_secret_audit_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'installation_secret_audit is append-only' USING ERRCODE = 'restrict_violation';
END
$$;

DROP TRIGGER IF EXISTS installation_secret_audit_no_change ON installation_secret_audit;
CREATE TRIGGER installation_secret_audit_no_change
  BEFORE UPDATE OR DELETE ON installation_secret_audit
  FOR EACH ROW EXECUTE FUNCTION installation_secret_audit_append_only();

DROP TRIGGER IF EXISTS installation_secret_audit_no_truncate ON installation_secret_audit;
CREATE TRIGGER installation_secret_audit_no_truncate
  BEFORE TRUNCATE ON installation_secret_audit
  FOR EACH STATEMENT EXECUTE FUNCTION installation_secret_audit_append_only();

CREATE TABLE IF NOT EXISTS installation_egress_grants (
  id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  installation_id UUID NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
  host            VARCHAR(253) NOT NULL,
  allowed_methods TEXT[] NOT NULL DEFAULT ARRAY['GET','POST']::TEXT[],
  path_prefixes   TEXT[] NOT NULL DEFAULT ARRAY['/']::TEXT[],
  approved_by     UUID NULL REFERENCES users(id) ON DELETE SET NULL,
  approved_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
  revoked_at      TIMESTAMPTZ NULL,
  UNIQUE (installation_id, host)
);
CREATE INDEX IF NOT EXISTS idx_installation_egress_grants_active
  ON installation_egress_grants (installation_id, host)
  WHERE revoked_at IS NULL;

CREATE TABLE IF NOT EXISTS plugin_provider_cache (
  installation_id UUID NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
  workspace_id    UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  provider_key    VARCHAR(64) NOT NULL,
  query_hash      VARCHAR(64) NOT NULL,
  payload         JSONB NOT NULL,
  expires_at      TIMESTAMPTZ NOT NULL,
  cached_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
  PRIMARY KEY (installation_id, provider_key, query_hash)
);
CREATE INDEX IF NOT EXISTS idx_plugin_provider_cache_expires
  ON plugin_provider_cache (expires_at);

CREATE TABLE IF NOT EXISTS plugin_job_runs (
  id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  installation_id UUID NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
  job_key         VARCHAR(64) NOT NULL,
  event_type      VARCHAR(96) NOT NULL,
  idempotency_key VARCHAR(128) NOT NULL,
  payload         JSONB NOT NULL,
  status          VARCHAR(24) NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending','running','completed','failed','dead_letter')),
  attempts        INT NOT NULL DEFAULT 0,
  max_attempts    INT NOT NULL DEFAULT 5 CHECK (max_attempts >= 1 AND max_attempts <= 20),
  next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  last_error      TEXT NULL,
  result          JSONB NULL,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE (installation_id, job_key, idempotency_key)
);
CREATE INDEX IF NOT EXISTS idx_plugin_job_runs_due
  ON plugin_job_runs (status, next_attempt_at);
CREATE INDEX IF NOT EXISTS idx_plugin_job_runs_workspace_status
  ON plugin_job_runs (workspace_id, status);
CREATE INDEX IF NOT EXISTS idx_plugin_job_runs_installation_created
  ON plugin_job_runs (installation_id, created_at DESC);

CREATE TABLE IF NOT EXISTS payment_gateway_configs (
  id                   UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id         UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  project_id           UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  installation_id      UUID NULL REFERENCES installations(id) ON DELETE SET NULL,
  provider_key         VARCHAR(32) NOT NULL CHECK (provider_key IN ('stripe','adyen','wechat','alipay','mock')),
  display_name         VARCHAR(120) NOT NULL,
  supported_currencies TEXT[] NOT NULL DEFAULT ARRAY['USD']::TEXT[],
  supported_regions    TEXT[] NOT NULL DEFAULT ARRAY['global']::TEXT[],
  enabled              BOOLEAN NOT NULL DEFAULT true,
  webhook_secret_key   VARCHAR(64) NULL,
  config               JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(config) = 'object'),
  created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE (project_id, provider_key)
);
CREATE INDEX IF NOT EXISTS idx_payment_gateway_configs_workspace_provider
  ON payment_gateway_configs (workspace_id, provider_key);

-- Bind each form payment intent to its originating payment provider so a webhook from another
-- provider (e.g. sandbox/mock) can never settle a live stripe/adyen intent.
ALTER TABLE form_payment_intents
  ADD COLUMN IF NOT EXISTS provider_key VARCHAR(32) NOT NULL DEFAULT 'mock';
ALTER TABLE form_payment_intents DROP CONSTRAINT IF EXISTS form_payment_intents_provider_key_check;
ALTER TABLE form_payment_intents ADD CONSTRAINT form_payment_intents_provider_key_check
  CHECK (provider_key IN ('stripe','adyen','wechat','alipay','mock'));

CREATE TABLE IF NOT EXISTS payment_webhook_receipts (
  id                    UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id          UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  project_id            UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  provider_key          VARCHAR(32) NOT NULL,
  provider_event_id     VARCHAR(192) NOT NULL,
  intent_id             UUID NULL,
  verified_amount_minor BIGINT NOT NULL,
  currency              VARCHAR(8) NOT NULL,
  status                VARCHAR(24) NOT NULL
                          CHECK (status IN ('settled','rejected_mismatch','rejected_state','failed')),
  raw_summary           JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(raw_summary) = 'object'),
  received_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE (workspace_id, project_id, provider_key, provider_event_id)
);
CREATE INDEX IF NOT EXISTS idx_payment_webhook_receipts_intent
  ON payment_webhook_receipts (intent_id)
  WHERE intent_id IS NOT NULL;
