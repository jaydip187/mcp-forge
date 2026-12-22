-- The dedicated template is the mapping. Retiring the source cascades to
-- its releases, but the existing instance FK prevents this while linked.
ALTER TABLE templates
    ADD COLUMN home_tenant_id text,
    ADD COLUMN managed_source_id text,
    ADD UNIQUE (home_tenant_id, managed_source_id),
    ADD UNIQUE (id, managed_source_id),
    ADD FOREIGN KEY (home_tenant_id, managed_source_id)
        REFERENCES projects (tenant_id, id) MATCH FULL ON DELETE CASCADE;

ALTER TABLE template_versions ADD COLUMN accepted_revision text,
    ADD UNIQUE (template_id, accepted_revision);

ALTER TABLE template_instances ADD COLUMN managed_source_id text,
    ADD FOREIGN KEY (template_id, managed_source_id)
        REFERENCES templates (id, managed_source_id);
CREATE UNIQUE INDEX one_assignment_per_tenant
    ON template_instances (tenant_id, managed_source_id)
    WHERE managed_source_id IS NOT NULL;

-- Like instances, tools already have forced tenant RLS and role grants.
ALTER TABLE tools ADD COLUMN setup_enabled boolean;
