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
-- PostgreSQL's locale-dependent space class may omit Unicode whitespace accepted by str::trim.
WITH whitespace(chars) AS (VALUES (U&'\0009\000a\000b\000c\000d\0020\0085\00a0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200a\2028\2029\202f\205f\3000')),
addresses AS (
    SELECT r.id, jsonb_object_agg(k.name, jsonb_build_object('line1', r.values->k.name)) AS patch
    FROM project_forms f JOIN form_records r ON r.form_id=f.id
    CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d
    CROSS JOIN whitespace w
    CROSS JOIN LATERAL (SELECT lower(btrim(d->>'key', w.chars)) AS name) k
    WHERE btrim(d->>'type', w.chars)='address' AND jsonb_typeof(r.values->k.name)='string'
    GROUP BY r.id
)
UPDATE form_records r SET values=r.values || a.patch FROM addresses a WHERE r.id=a.id;
