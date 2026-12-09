-- Password sign-in for tenant admins (local accounts) and the one-time
-- links that set or reset their password. Links are stored by hash.

CREATE TABLE local_accounts (
    tenant_id       text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                    REFERENCES tenants (id) ON DELETE CASCADE,
    member_id       text PRIMARY KEY,
    login           text NOT NULL,
    password_hash   text,
    failed_count    integer NOT NULL DEFAULT 0,
    locked_until    timestamptz,
    reset_by        text,
    reset_at        timestamptz,
    notice_pending  boolean NOT NULL DEFAULT false,
    FOREIGN KEY (tenant_id, member_id)
        REFERENCES tenant_members (tenant_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX local_accounts_login ON local_accounts (tenant_id, lower(login));

CREATE TABLE credential_links (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                REFERENCES tenants (id) ON DELETE CASCADE,
    id          text PRIMARY KEY,
    member_id   text NOT NULL,
    kind        text NOT NULL CHECK (kind IN ('invite', 'reset')),
    token_hash  text NOT NULL UNIQUE,
    expires_at  timestamptz NOT NULL,
    used_at     timestamptz,
    created_by  text NOT NULL,
    FOREIGN KEY (tenant_id, member_id)
        REFERENCES tenant_members (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX credential_links_member ON credential_links (member_id);

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['local_accounts', 'credential_links']
    LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY tenant_isolation ON %I '
            'USING (tenant_id = current_setting(''app.tenant_id'', true)) '
            'WITH CHECK (tenant_id = current_setting(''app.tenant_id'', true))', t);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO forge_app', t);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO forge_operator', t);
    END LOOP;
END $$;
