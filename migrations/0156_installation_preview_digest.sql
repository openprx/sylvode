-- The digest of the install preview the requester saw (`request_digest`) and of the review the approver
-- approved (`approved_digest`). Rows that predate it get '' (never equal to a computed digest).
ALTER TABLE installation_generations
    ADD COLUMN request_digest TEXT NOT NULL DEFAULT '',
    ADD COLUMN approved_digest TEXT;
ALTER TABLE installation_generations ALTER COLUMN request_digest DROP DEFAULT;
