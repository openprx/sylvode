-- Console sign-ins. Sign-out ends one sign-in, not the account: `users.session_version` (shared by
-- delegated grants and site operator sessions) is left alone. `expires_at` is the latest `exp`
-- signed for the sign-in (login and every refresh raise it), so a row outlives every token of its
-- sign-in whatever TTL any server is configured with; the worker deletes rows past it.
SET LOCAL lock_timeout = '2s';

CREATE TABLE console_sessions (
    session_id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz
);

CREATE INDEX console_sessions_expiry ON console_sessions (expires_at);
