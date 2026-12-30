-- Who owns each secret a project uses: the tenant (the value stays in
-- tenant_secrets) or the operator (the value is the project's own, in
-- operator_secrets). A name without a row takes the project's owner for new
-- secrets. Existing projects stay tenant-owned.
ALTER TABLE projects ADD COLUMN new_secret_owner text NOT NULL DEFAULT 'tenant'
    CHECK (new_secret_owner IN ('tenant', 'operator'));

CREATE TABLE project_secret_owners (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    project_id  text NOT NULL,
    name        text NOT NULL,
    owner       text NOT NULL CHECK (owner IN ('tenant', 'operator')),
    PRIMARY KEY (project_id, name),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);

CREATE TABLE operator_secrets (
    tenant_id     text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                  REFERENCES tenants (id) ON DELETE CASCADE,
    id            text PRIMARY KEY,
    project_id    text NOT NULL,
    name          text NOT NULL,
    version       bigint NOT NULL,
    ciphertext    bytea NOT NULL,
    status        text NOT NULL,
    created_at    timestamptz NOT NULL,
    created_by    text,
    superseded_at timestamptz,
    UNIQUE (project_id, name, version),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);

ALTER TABLE project_secret_owners ENABLE ROW LEVEL SECURITY;
ALTER TABLE project_secret_owners FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON project_secret_owners
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON project_secret_owners TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON project_secret_owners TO forge_operator;

ALTER TABLE operator_secrets ENABLE ROW LEVEL SECURITY;
ALTER TABLE operator_secrets FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON operator_secrets
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON operator_secrets TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON operator_secrets TO forge_operator;

-- Both run with the caller's rights, so row-level security applies. The
-- arguments are numbered because `name` is also a column.

-- (project, name): the name's owner in the project.
CREATE FUNCTION project_secret_owner(project text, name text) RETURNS text
LANGUAGE sql STABLE AS $$
    SELECT COALESCE(
        (SELECT o.owner FROM project_secret_owners o
         WHERE o.project_id = $1 AND o.name = $2),
        (SELECT p.new_secret_owner FROM projects p WHERE p.id = $1),
        'tenant')
$$;

-- (tenant, project, name): whether the owner has set a value. Never looks at
-- the other owner's.
CREATE FUNCTION project_secret_set(tenant text, project text, name text) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT CASE project_secret_owner($2, $3)
        WHEN 'operator' THEN EXISTS (
            SELECT 1 FROM operator_secrets s
            WHERE s.tenant_id = $1 AND s.project_id = $2 AND s.name = $3 AND s.status = 'active')
        ELSE EXISTS (
            SELECT 1 FROM tenant_secrets s
            WHERE s.tenant_id = $1 AND s.name = $3 AND s.status = 'active')
    END
$$;
