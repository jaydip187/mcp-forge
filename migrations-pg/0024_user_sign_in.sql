-- A tenant user's own sign-in: a member (role member) with a password
-- account under the user's login, linked from the user. The reference
-- carries the tenant, so it can never point into another one.

ALTER TABLE tenant_users
    ADD COLUMN member_id text UNIQUE,
    ADD CONSTRAINT tenant_users_member FOREIGN KEY (tenant_id, member_id)
        REFERENCES tenant_members (tenant_id, id) ON DELETE SET NULL (member_id);

-- The shared sign-in page looks a login up in every tenant.
CREATE INDEX local_accounts_any_tenant ON local_accounts (lower(login));
