-- Dashboard operators are independent of tenants and their local accounts.
CREATE TABLE operator_accounts (
    id              text PRIMARY KEY,
    username        text COLLATE "C" NOT NULL CHECK (username ~ '^[a-zA-Z0-9._@-]{1,64}$'),
    password_hash   text NOT NULL,
    scopes          text[] NOT NULL CHECK (cardinality(scopes) > 0),
    disabled        boolean NOT NULL DEFAULT false,
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX operator_accounts_username ON operator_accounts (lower(username));

CREATE TABLE operator_sessions (
    session_hash    text PRIMARY KEY,
    operator_id     text NOT NULL REFERENCES operator_accounts (id) ON DELETE CASCADE,
    created_at      timestamptz NOT NULL DEFAULT now(),
    last_seen_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX operator_sessions_owner ON operator_sessions (operator_id);

-- As in self-hosted login_backoff, keys are user:<normalized name> or
-- addr:<client ip>. Unknown users must also be subject to backoff.
CREATE TABLE operator_backoff (
    key             text PRIMARY KEY,
    failures        bigint NOT NULL,
    last_failure_at timestamptz NOT NULL,
    locked_until    timestamptz
);
CREATE INDEX operator_backoff_last_failure ON operator_backoff (last_failure_at);

REVOKE ALL ON operator_accounts, operator_sessions, operator_backoff FROM PUBLIC, forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON operator_accounts, operator_sessions, operator_backoff
    TO forge_operator;
