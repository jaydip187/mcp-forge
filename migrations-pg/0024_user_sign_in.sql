-- A tenant user's own sign-in: a member (role member) with a password
-- account under the user's login, linked from the user. The first
-- reference clears the link when the member goes. The second carries the
-- tenant, so the link can never point into another one; it is checked at
-- commit, after the first has done its work. (One reference could do both
-- from Postgres 15 on, but upgrades accept 14.)

ALTER TABLE tenant_users
    ADD COLUMN member_id text UNIQUE
        REFERENCES tenant_members (id) ON DELETE SET NULL,
    ADD CONSTRAINT tenant_users_member FOREIGN KEY (tenant_id, member_id)
        REFERENCES tenant_members (tenant_id, id) DEFERRABLE INITIALLY DEFERRED;

-- The shared sign-in page looks a login up in every tenant.
CREATE INDEX local_accounts_any_tenant ON local_accounts (lower(login));
