-- A reversal belongs to the original transition subject even if a line is later
-- archived or linked to another order. Recording and consuming a receipt are
-- part of the same transaction as the counter write.
CREATE TABLE form_counter_applications (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    subject_id uuid NOT NULL REFERENCES form_records(id) ON DELETE CASCADE,
    -- The original line can be removed while its order still owns the application.
    source_id uuid NOT NULL,
    relation_field_id text NOT NULL,
    target_id uuid NOT NULL REFERENCES form_records(id) ON DELETE CASCADE,
    target_field_id text NOT NULL,
    delta bigint NOT NULL,
    reverse_states text[] NOT NULL,
    reversed boolean NOT NULL DEFAULT false
);
CREATE INDEX form_counter_applications_open ON form_counter_applications(subject_id) WHERE NOT reversed;
