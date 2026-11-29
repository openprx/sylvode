-- Objects survive record, form and tenant removal so the originating store can be reconciled.
CREATE TABLE form_signature_objects (
    id uuid PRIMARY KEY,
    workspace_id uuid NOT NULL,
    project_id uuid NOT NULL,
    form_id uuid NOT NULL,
    record_id uuid NOT NULL,
    field_id text NOT NULL,
    field_key text NOT NULL,
    store_id text NOT NULL,
    object_key text NOT NULL UNIQUE,
    url text NOT NULL UNIQUE,
    sha256 text NOT NULL,
    byte_size bigint NOT NULL CHECK (byte_size > 0),
    created_by uuid,
    state text NOT NULL DEFAULT 'staged' CHECK (state IN ('staged','attached','detached','deleting','deleted')),
    retention_days integer CHECK (retention_days >= 0),
    staged_at timestamptz NOT NULL DEFAULT now(),
    attached_at timestamptz,
    expires_at timestamptz,
    detached_at timestamptz,
    deleted_at timestamptz,
    confirmed_at timestamptz,
    due_at timestamptz DEFAULT now() + interval '1 hour',
    attempts integer NOT NULL DEFAULT 0
);

CREATE INDEX form_signature_objects_due ON form_signature_objects (store_id, due_at) WHERE due_at IS NOT NULL;
CREATE INDEX form_signature_objects_record ON form_signature_objects (record_id) WHERE state = 'attached';
CREATE INDEX form_signature_objects_expiry ON form_signature_objects (expires_at) WHERE state = 'attached';
