-- Tool calls waiting for a person's approval. The server holding a call
-- keeps its real arguments in memory and looks here for the answer, so any
-- server can take it. Times are the database's, never a server's own clock.

CREATE TABLE pending_approvals (
    tenant_id    text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                 REFERENCES tenants (id) ON DELETE CASCADE,
    id           text PRIMARY KEY,
    project_id   text NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    tool_id      text NOT NULL,
    tool_name    text NOT NULL,
    client       text,
    -- Who the call acts for, as shown to the person answering.
    asked_by     text NOT NULL,
    -- The signed-in person whose call it is; NULL for users' keys.
    identity_id  text,
    -- As the call log records them: secret-looking values hidden.
    arguments    text NOT NULL,
    asked_client boolean NOT NULL,
    created_at   timestamptz NOT NULL,
    expires_at   timestamptz NOT NULL,
    -- The holding server's "still here".
    renewed_at   timestamptz NOT NULL,
    decision     text CHECK (decision IN ('approved', 'denied', 'timed_out', 'cancelled')),
    decided_by   text,
    ended_at     timestamptz,
    CHECK ((decision IS NULL) = (ended_at IS NULL))
);
CREATE INDEX pending_approvals_waiting ON pending_approvals (tenant_id, created_at)
    WHERE decision IS NULL;

ALTER TABLE pending_approvals ENABLE ROW LEVEL SECURITY;
ALTER TABLE pending_approvals FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON pending_approvals
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON pending_approvals TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON pending_approvals TO forge_operator;
