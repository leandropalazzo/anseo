CREATE TABLE first_run_sessions (
    id         UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    code       UUID        NOT NULL UNIQUE,
    tier       SMALLINT    NOT NULL DEFAULT 0,
    project_id TEXT,
    used_at    TIMESTAMPTZ,
    expires_at TIMESTAMPTZ NOT NULL DEFAULT (now() + INTERVAL '30 minutes'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX first_run_sessions_code_idx ON first_run_sessions (code);
