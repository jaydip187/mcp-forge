-- The email a tenant's administrator gave when adding someone. Kept apart
-- from tenant_members.email, which providers sign people in with. Empty for
-- people added before this.
ALTER TABLE tenant_users ADD COLUMN contact_email text;
ALTER TABLE tenant_members ADD COLUMN contact_email text;

-- The address of the tenant's own system that says whether a person exists,
-- asked before someone is added, and the secret its requests are signed with
-- (wrapped by the KEK provider, like webhook secrets).
CREATE TABLE tenant_user_check (
    tenant_id       text PRIMARY KEY DEFAULT current_setting('app.tenant_id', true)
                    REFERENCES tenants (id) ON DELETE CASCADE,
    url             text NOT NULL,
    secret_wrapped  bytea NOT NULL,
    secret_kek      text NOT NULL,
    updated_at      timestamptz NOT NULL
);

ALTER TABLE tenant_user_check ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_user_check FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON tenant_user_check
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_user_check TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_user_check TO forge_operator;
