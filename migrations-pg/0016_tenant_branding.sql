-- Tenant branding: product name, colours, operator-only "powered by"
-- switch, and an optional logo (PNG or WebP, checked by magic bytes).
CREATE TABLE tenant_branding (
    tenant_id    text PRIMARY KEY DEFAULT current_setting('app.tenant_id', true)
                 REFERENCES tenants (id) ON DELETE CASCADE,
    settings     jsonb NOT NULL DEFAULT '{}',
    logo_type    text,
    logo         bytea,
    updated_at   timestamptz NOT NULL
);

ALTER TABLE tenant_branding ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_branding FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON tenant_branding
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_branding TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_branding TO forge_operator;
