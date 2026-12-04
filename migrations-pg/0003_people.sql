-- People (hosted Phase 3a): identities, tenant members, portal sessions,
-- pending sign-in/OAuth state and the operator's admin audit log.

-- A person as an identity provider knows them; operator-level.
CREATE TABLE identities (
    id             text PRIMARY KEY,
    issuer         text NOT NULL,
    subject        text NOT NULL,
    email          text,
    name           text,
    created_at     timestamptz NOT NULL,
    last_login_at  timestamptz NOT NULL,
    UNIQUE (issuer, subject)
);

CREATE TABLE tenant_members (
    tenant_id    text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                 REFERENCES tenants (id) ON DELETE CASCADE,
    id           text PRIMARY KEY,
    identity_id  text REFERENCES identities (id) ON DELETE CASCADE,
    email        text,
    subject      text,
    role         text NOT NULL CHECK (role IN ('admin', 'member')),
    projects     text,
    created_at   timestamptz NOT NULL,
    created_by   text,
    CHECK (identity_id IS NOT NULL OR email IS NOT NULL OR subject IS NOT NULL),
    UNIQUE (tenant_id, identity_id)
);
CREATE UNIQUE INDEX tenant_members_email ON tenant_members (tenant_id, lower(email))
    WHERE email IS NOT NULL;
CREATE UNIQUE INDEX tenant_members_subject ON tenant_members (tenant_id, subject)
    WHERE subject IS NOT NULL;

CREATE TABLE portal_sessions (
    tenant_id     text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                  REFERENCES tenants (id) ON DELETE CASCADE,
    token_hash    text PRIMARY KEY,
    identity_id   text NOT NULL REFERENCES identities (id) ON DELETE CASCADE,
    csrf          text NOT NULL,
    created_at    timestamptz NOT NULL,
    last_seen_at  timestamptz NOT NULL
);
CREATE INDEX portal_sessions_identity ON portal_sessions (identity_id);

-- One-time values: sign-in in progress, handoff and embed codes, OAuth
-- authorize requests and codes. Stored by hash.
CREATE TABLE oauth_pending (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                REFERENCES tenants (id) ON DELETE CASCADE,
    id_hash     text PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('login', 'handoff', 'embed', 'authorize', 'code')),
    data        text NOT NULL,
    expires_at  timestamptz NOT NULL
);
CREATE INDEX oauth_pending_expiry ON oauth_pending (expires_at);

CREATE TABLE admin_audit (
    id         text PRIMARY KEY,
    at         timestamptz NOT NULL,
    actor      text NOT NULL,
    action     text NOT NULL,
    tenant_id  text,
    target     text,
    details    text NOT NULL
);
CREATE INDEX admin_audit_at ON admin_audit (at DESC);
CREATE INDEX admin_audit_tenant ON admin_audit (tenant_id, at DESC);

ALTER TABLE oauth_grants ADD COLUMN subject text REFERENCES identities (id) ON DELETE SET NULL;
CREATE INDEX oauth_grants_subject ON oauth_grants (subject);

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['tenant_members', 'portal_sessions', 'oauth_pending']
    LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY tenant_isolation ON %I '
            'USING (tenant_id = current_setting(''app.tenant_id'', true)) '
            'WITH CHECK (tenant_id = current_setting(''app.tenant_id'', true))', t);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO forge_app', t);
    END LOOP;
END $$;

GRANT SELECT ON identities TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identities, tenant_members, portal_sessions,
    oauth_pending, admin_audit TO forge_operator;
