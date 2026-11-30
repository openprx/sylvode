CREATE TABLE form_payment_intents (
    id uuid PRIMARY KEY,
    record_id uuid NOT NULL REFERENCES form_records(id) ON DELETE CASCADE,
    field_id text NOT NULL,
    amount jsonb NOT NULL,
    provider_ref text NOT NULL UNIQUE,
    status text NOT NULL CHECK (status IN ('pending','succeeded','failed','expired','refunded')),
    expires_at timestamptz NOT NULL,
    paid_at timestamptz,
    UNIQUE (record_id,field_id)
);

-- Preserve existing text addresses, including records archived before the upgrade.
WITH addresses AS (
    SELECT r.id, jsonb_object_agg(k.name, jsonb_build_object('line1', r.values->k.name)) AS patch
    FROM project_forms f JOIN form_records r ON r.form_id=f.id
    CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d
    CROSS JOIN LATERAL (SELECT lower(trim(d->>'key')) AS name) k
    WHERE d->>'type'='address' AND jsonb_typeof(r.values->k.name)='string'
    GROUP BY r.id
)
UPDATE form_records r SET values=r.values || a.patch FROM addresses a WHERE r.id=a.id;
