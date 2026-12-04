-- Operator templates (Phase 2): versioned project designs, and the tenant
-- projects made from them.

CREATE TABLE templates (
    id           text PRIMARY KEY,
    slug         text NOT NULL UNIQUE,
    name         text NOT NULL,
    description  text,
    rollout      text NOT NULL DEFAULT 'manual' CHECK (rollout IN ('manual', 'auto')),
    created_at   timestamptz NOT NULL,
    updated_at   timestamptz NOT NULL
);

CREATE TABLE template_versions (
    template_id   text NOT NULL REFERENCES templates (id) ON DELETE CASCADE,
    version       integer NOT NULL,
    status        text NOT NULL CHECK (status IN ('draft', 'published')),
    label         text,
    changelog     text,
    document      text NOT NULL,
    created_at    timestamptz NOT NULL,
    published_at  timestamptz,
    PRIMARY KEY (template_id, version)
);

CREATE TABLE template_instances (
    tenant_id     text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id            text PRIMARY KEY,
    project_id    text NOT NULL UNIQUE,
    template_id   text NOT NULL REFERENCES templates (id),
    version       integer NOT NULL,
    variables     text NOT NULL,
    rollout       text CHECK (rollout IN ('manual', 'auto')),
    keep_removed  boolean NOT NULL DEFAULT false,
    created_at    timestamptz NOT NULL,
    updated_at    timestamptz NOT NULL,
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX template_instances_template ON template_instances (template_id, version);

CREATE TABLE instance_updates (
    tenant_id     text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id            text PRIMARY KEY,
    instance_id   text NOT NULL REFERENCES template_instances (id) ON DELETE CASCADE,
    from_version  integer,
    to_version    integer NOT NULL,
    ok            boolean NOT NULL,
    report        text NOT NULL,
    by_name       text NOT NULL,
    at            timestamptz NOT NULL
);
CREATE INDEX instance_updates_by_instance ON instance_updates (instance_id, at DESC);

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['template_instances', 'instance_updates']
    LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY tenant_isolation ON %I '
            'USING (tenant_id = current_setting(''app.tenant_id'', true)) '
            'WITH CHECK (tenant_id = current_setting(''app.tenant_id'', true))', t);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO forge_app', t);
    END LOOP;
END $$;

GRANT SELECT ON templates, template_versions TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON templates, template_versions, template_instances,
    instance_updates TO forge_operator;
