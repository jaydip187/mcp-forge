-- Whether the tenant put content of its own into the project (a self-service
-- import). Such a project never gets an operator-owned secret, whose value the
-- tenant's tools would receive. Past imports can't be told apart from dry runs
-- in the audit log, so existing projects start unmarked.
ALTER TABLE projects ADD COLUMN tenant_changed boolean NOT NULL DEFAULT false;
