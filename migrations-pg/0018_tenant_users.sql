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
    created_by    text,
    UNIQUE (tenant_id, id)
);
CREATE UNIQUE INDEX tenant_users_login ON tenant_users (tenant_id, lower(login));

-- Owner references carry the tenant, so a key can never belong to a person
-- of another tenant (foreign key checks bypass row-level security).
ALTER TABLE tenant_members ADD CONSTRAINT tenant_members_tenant_id_id UNIQUE (tenant_id, id);

ALTER TABLE api_keys
    ADD COLUMN owner_member_id text,
    ADD COLUMN owner_user_id text,
    ADD CONSTRAINT api_keys_owner_member FOREIGN KEY (tenant_id, owner_member_id)
        REFERENCES tenant_members (tenant_id, id) ON DELETE CASCADE,
    ADD CONSTRAINT api_keys_owner_user FOREIGN KEY (tenant_id, owner_user_id)
        REFERENCES tenant_users (tenant_id, id) ON DELETE CASCADE,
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
