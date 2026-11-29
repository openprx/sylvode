-- Shared by API instances so keyed receipts remain verifiable across restarts and JWT rotation.
CREATE TABLE IF NOT EXISTS extension_receipt_key (
    singleton boolean PRIMARY KEY CHECK (singleton),
    key bytea NOT NULL CHECK (octet_length(key) = 32)
);

INSERT INTO extension_receipt_key (singleton, key) VALUES (true, gen_random_bytes(32))
    ON CONFLICT (singleton) DO NOTHING;

CREATE TABLE IF NOT EXISTS extension_action_receipts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    installation_id uuid NOT NULL REFERENCES installations(id) ON DELETE CASCADE,
    generation integer NOT NULL,
    actor_id uuid NOT NULL,
    action text NOT NULL,
    idempotency_key text CHECK (idempotency_key COLLATE "C" ~ '^[A-Za-z0-9_.:-]{1,64}$'),
    request_digest bytea NOT NULL,
    status text NOT NULL CHECK (status IN ('running', 'ok', 'failed', 'partial', 'unknown')),
    lease_until timestamptz NOT NULL,
    invocation_id uuid,
    effects jsonb NOT NULL DEFAULT '[]' CHECK (jsonb_typeof(effects) = 'array'),
    response_status smallint,
    response jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz
);

CREATE UNIQUE INDEX IF NOT EXISTS extension_action_receipts_key
    ON extension_action_receipts (installation_id, actor_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS extension_action_receipts_created ON extension_action_receipts (created_at);
