-- Custom domains: a tenant served on its own verified host name. Replaces
-- the unused placeholder from the baseline, now tenant data under RLS.
DROP TABLE tenant_domains;
CREATE TABLE tenant_domains (
    domain        text NOT NULL,
    tenant_id     text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                  REFERENCES tenants (id) ON DELETE CASCADE,
    verify_token  text NOT NULL,
    created_at    timestamptz NOT NULL,
    verified_at   timestamptz,
    checked_at    timestamptz,
    last_error    text,
    PRIMARY KEY (tenant_id, domain)
);
-- Several tenants may claim a name; only one can have it verified, so an
-- unverified claim never blocks the real owner.
CREATE UNIQUE INDEX tenant_domains_verified ON tenant_domains (domain) WHERE verified_at IS NOT NULL;
CREATE INDEX tenant_domains_domain ON tenant_domains (domain);

ALTER TABLE tenant_domains ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_domains FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON tenant_domains
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_domains TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_domains TO forge_operator;
