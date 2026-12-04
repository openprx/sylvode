-- Stage 4 Global Enterprise Readiness:
-- (1) Multi-Timezone (IANA) on users, workspaces, and sites,
-- (2) Multi-Currency (`fixed` | `dynamic`) and workspace FX rate snapshots,
-- (3) Enterprise SSO (OIDC PKCE/JWKS + SAML 2.0 providers, single-use auth states, linked identities),
-- (4) GDPR Compliance (structured export bundles and cryptographic erasure receipts).
-- Safe to run again.

SET LOCAL lock_timeout = '2s';

-- 1. Multi-Timezone (IANA)
ALTER TABLE users
  ADD COLUMN IF NOT EXISTS timezone VARCHAR(64) NOT NULL DEFAULT 'UTC';

ALTER TABLE workspaces
  ADD COLUMN IF NOT EXISTS default_timezone VARCHAR(64) NOT NULL DEFAULT 'UTC';

ALTER TABLE sites
  ADD COLUMN IF NOT EXISTS timezone VARCHAR(64) NOT NULL DEFAULT 'UTC';

-- 2. Multi-Currency & FX Snapshots
ALTER TABLE workspaces
  ADD COLUMN IF NOT EXISTS base_currency VARCHAR(8) NOT NULL DEFAULT 'USD';

ALTER TABLE workspaces
  ADD COLUMN IF NOT EXISTS currency_mode VARCHAR(16) NOT NULL DEFAULT 'fixed';

DO $$
BEGIN
  IF NOT EXISTS (
    SELECT 1
    FROM pg_constraint
    WHERE conname = 'workspaces_currency_mode_check'
  ) THEN
    ALTER TABLE workspaces
      ADD CONSTRAINT workspaces_currency_mode_check
      CHECK (currency_mode IN ('fixed', 'dynamic'));
  END IF;
END $$;

CREATE TABLE IF NOT EXISTS workspace_exchange_rates (
  id             UUID          PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id   UUID          NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  base_currency  VARCHAR(8)    NOT NULL,
  quote_currency VARCHAR(8)    NOT NULL,
  rate           NUMERIC(20,8) NOT NULL CHECK (rate > 0),
  effective_at   TIMESTAMPTZ   NOT NULL DEFAULT now(),
  updated_by     UUID          NULL REFERENCES users(id) ON DELETE SET NULL,
  UNIQUE (workspace_id, base_currency, quote_currency)
);

CREATE INDEX IF NOT EXISTS idx_workspace_exchange_rates_workspace
  ON workspace_exchange_rates (workspace_id, base_currency, quote_currency);

-- 3. Enterprise SSO (OIDC + SAML 2.0)
CREATE TABLE IF NOT EXISTS workspace_sso_providers (
  id                     UUID         PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id           UUID         NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  protocol               VARCHAR(16)  NOT NULL CHECK (protocol IN ('oidc', 'saml')),
  slug                   VARCHAR(64)  NOT NULL,
  display_name           VARCHAR(120) NOT NULL,
  enabled                BOOLEAN      NOT NULL DEFAULT true,
  enforce_sso            BOOLEAN      NOT NULL DEFAULT false,
  issuer_url             TEXT         NOT NULL,
  client_id              VARCHAR(255) NULL,
  jwks_uri               TEXT         NULL,
  authorization_endpoint TEXT         NULL,
  token_endpoint         TEXT         NULL,
  saml_idp_entity_id     TEXT         NULL,
  saml_sso_url           TEXT         NULL,
  saml_idp_cert_pem      TEXT         NULL,
  allowed_domains        TEXT[]       NOT NULL DEFAULT ARRAY[]::TEXT[],
  attribute_map          JSONB        NOT NULL DEFAULT '{}'::jsonb,
  created_at             TIMESTAMPTZ  NOT NULL DEFAULT now(),
  updated_at             TIMESTAMPTZ  NOT NULL DEFAULT now(),
  UNIQUE (workspace_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_workspace_sso_providers_workspace_enabled
  ON workspace_sso_providers (workspace_id, enabled);

CREATE TABLE IF NOT EXISTS sso_auth_states (
  state              VARCHAR(128) PRIMARY KEY,
  workspace_id       UUID         NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  provider_id        UUID         NOT NULL REFERENCES workspace_sso_providers(id) ON DELETE CASCADE,
  pkce_verifier      VARCHAR(128) NOT NULL,
  pkce_verifier_hash VARCHAR(128) NOT NULL,
  nonce              VARCHAR(128) NOT NULL,
  authn_request_id   VARCHAR(128) NULL,
  redirect_uri       TEXT         NULL,
  redirect_to        TEXT         NULL,
  expires_at         TIMESTAMPTZ  NOT NULL,
  consumed_at        TIMESTAMPTZ  NULL
);

CREATE INDEX IF NOT EXISTS idx_sso_auth_states_expires
  ON sso_auth_states (expires_at);

CREATE TABLE IF NOT EXISTS sso_verified_domains (
  domain       VARCHAR(255) PRIMARY KEY,
  workspace_id UUID         NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  provider_id  UUID         NOT NULL REFERENCES workspace_sso_providers(id) ON DELETE CASCADE,
  verified_by  UUID         NULL REFERENCES users(id) ON DELETE SET NULL,
  verified_at  TIMESTAMPTZ  NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_sso_verified_domains_provider
  ON sso_verified_domains (provider_id);

CREATE TABLE IF NOT EXISTS sso_consumed_assertions (
  provider_id  UUID         NOT NULL REFERENCES workspace_sso_providers(id) ON DELETE CASCADE,
  assertion_id VARCHAR(255) NOT NULL,
  expires_at   TIMESTAMPTZ  NOT NULL,
  consumed_at  TIMESTAMPTZ  NOT NULL DEFAULT now(),
  PRIMARY KEY (provider_id, assertion_id)
);

CREATE INDEX IF NOT EXISTS idx_sso_consumed_assertions_expires
  ON sso_consumed_assertions (expires_at);

CREATE TABLE IF NOT EXISTS sso_identities (
  id               UUID         PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id     UUID         NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  provider_id      UUID         NOT NULL REFERENCES workspace_sso_providers(id) ON DELETE CASCADE,
  user_id          UUID         NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  external_subject VARCHAR(255) NOT NULL,
  email            VARCHAR(255) NOT NULL,
  last_login_at    TIMESTAMPTZ  NOT NULL DEFAULT now(),
  UNIQUE (provider_id, external_subject)
);

CREATE INDEX IF NOT EXISTS idx_sso_identities_workspace_user
  ON sso_identities (workspace_id, user_id);

-- 4. GDPR Compliance
CREATE TABLE IF NOT EXISTS gdpr_requests (
  id              UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id    UUID        NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  subject_user_id UUID        NOT NULL,
  requested_by    UUID        NOT NULL,
  request_kind    VARCHAR(24) NOT NULL CHECK (request_kind IN ('export', 'erasure')),
  status          VARCHAR(24) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'processing', 'completed', 'failed')),
  export_payload  JSONB       NULL,
  summary         JSONB       NOT NULL DEFAULT '{}'::jsonb,
  created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
  completed_at    TIMESTAMPTZ NULL
);

CREATE INDEX IF NOT EXISTS idx_gdpr_requests_workspace_subject
  ON gdpr_requests (workspace_id, subject_user_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_gdpr_requests_export_ttl
  ON gdpr_requests (completed_at)
  WHERE export_payload IS NOT NULL;
