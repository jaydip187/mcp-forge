-- Tenant users (key-holding accounts without admin rights), the owner of
-- an access key, and per-tenant switches for sign-in methods and the
-- project sub-domain.

CREATE TABLE tenant_users (
    tenant_id     text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                  REFERENCES tenants (id) ON DELETE CASCADE,
    id            text PRIMARY KEY,
    login         text NOT NULL,
    display_name  text NOT NULL,
    projects      text,
    created_at    timestamptz NOT NULL,
    created_by    text
);
CREATE UNIQUE INDEX tenant_users_login ON tenant_users (tenant_id, lower(login));

ALTER TABLE api_keys
    ADD COLUMN owner_member_id text REFERENCES tenant_members (id) ON DELETE CASCADE,
    ADD COLUMN owner_user_id text REFERENCES tenant_users (id) ON DELETE CASCADE,
    ADD CONSTRAINT api_keys_one_owner CHECK (owner_member_id IS NULL OR owner_user_id IS NULL);
CREATE INDEX api_keys_owner_member ON api_keys (owner_member_id) WHERE owner_member_id IS NOT NULL;
CREATE INDEX api_keys_owner_user ON api_keys (owner_user_id) WHERE owner_user_id IS NOT NULL;

ALTER TABLE tenants
    ADD COLUMN subdomain_enabled boolean NOT NULL DEFAULT true,
    ADD COLUMN inbound_choice text NOT NULL
        DEFAULT '{"oauth":true,"external_jwt":true,"api_key":true}';

-- Existing tenants keep every method they had; the new defaults apply to
-- tenants created from now on. All fields are written because a missing
-- one reads as its default (api_key off).
UPDATE tenants
SET policy = (policy::jsonb || '{"inbound":{"oauth":true,"external_jwt":true,"api_key":true}}'::jsonb)::text;

ALTER TABLE tenant_users ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_users FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON tenant_users
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_users TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_users TO forge_operator;
