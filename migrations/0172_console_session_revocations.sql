-- Console sign-out ends one sign-in, not the account: the session id of the signed-out tokens is
-- recorded here until every token of that session has expired. `users.session_version` (shared by
-- delegated grants and site operator sessions) is left alone.
SET LOCAL lock_timeout = '2s';

CREATE TABLE console_session_revocations (
    session_id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);

CREATE INDEX console_session_revocations_expiry ON console_session_revocations (expires_at);
