-- Whether the tenant put content of its own into the project (a self-service
-- import). Such a project never gets an operator-owned secret, whose value the
-- tenant's tools would receive.
ALTER TABLE projects ADD COLUMN tenant_changed boolean NOT NULL DEFAULT false;

-- Projects the audit log has a portal import of, under `/portal/api` or
-- `/t/{tenant}/portal/api`. It can't tell a dry run from a real import, so both
-- count: marking one too many only means sharing a new project. The slashes
-- around the slug keep `crm` from matching `crm-2`. Row-level security is
-- forced on `projects` and would hide every row from the migration's role.
ALTER TABLE projects NO FORCE ROW LEVEL SECURITY;
UPDATE projects p SET tenant_changed = true
WHERE EXISTS (
    SELECT 1 FROM admin_audit a
    WHERE a.tenant_id = p.tenant_id
      AND a.action = 'portal POST /portal/api/projects/{project}/import'
      AND right(a.target, length('/portal/api/projects/' || p.slug || '/import'))
          = '/portal/api/projects/' || p.slug || '/import'
);
ALTER TABLE projects FORCE ROW LEVEL SECURITY;
