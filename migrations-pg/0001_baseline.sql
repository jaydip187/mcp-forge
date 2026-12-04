-- Postgres schema for hosted mode: the SQLite schema (migrations/0001-0016)
-- plus tenancy. Ids, JSON and enums are text so the store's SQL and binds are
-- the same on both backends; timestamps are timestamptz.
--
-- Every tenant-owned table has `tenant_id`, filled from the transaction's
-- `app.tenant_id` setting and enforced by a FORCE'd row-level security
-- policy. With the setting unset, no rows match and inserts fail.
--
-- Roles (created by the operator before migrating, see deploy/postgres-roles.sql):
--   forge_app       NOBYPASSRLS, all tenant traffic
--   forge_operator  BYPASSRLS, tenant admin and cross-tenant lookups

CREATE TABLE tenants (
    id            text PRIMARY KEY,
    slug          text NOT NULL UNIQUE,
    name          text NOT NULL,
    status        text NOT NULL,
    external_ref  text UNIQUE,
    policy        text NOT NULL DEFAULT '{}',
    data_key      bytea NOT NULL,
    data_key_kek  text NOT NULL,
    created_at    timestamptz NOT NULL,
    updated_at    timestamptz NOT NULL,
    suspended_at  timestamptz
);

CREATE TABLE tenant_domains (
    domain       text PRIMARY KEY,
    tenant_id    text NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    verify_token text NOT NULL,
    verified_at  timestamptz
);

CREATE TABLE operator_tokens (
    id            text PRIMARY KEY,
    name          text NOT NULL UNIQUE,
    prefix        text NOT NULL,
    token_hash    text NOT NULL UNIQUE,
    scopes        text NOT NULL,
    expires_at    timestamptz,
    created_at    timestamptz NOT NULL,
    last_used_at  timestamptz
);

CREATE TABLE projects (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                REFERENCES tenants (id) ON DELETE CASCADE,
    id          text PRIMARY KEY,
    name        text NOT NULL,
    slug        text NOT NULL,
    settings    text NOT NULL DEFAULT '{}',
    created_at  timestamptz NOT NULL,
    updated_at  timestamptz NOT NULL,
    UNIQUE (tenant_id, slug),
    UNIQUE (tenant_id, id)
);

CREATE TABLE auth_configs (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id          text PRIMARY KEY,
    project_id  text NOT NULL,
    name        text NOT NULL,
    kind        text NOT NULL,
    secret_ref  text NOT NULL,
    created_at  timestamptz NOT NULL,
    updated_at  timestamptz NOT NULL,
    UNIQUE (project_id, name),
    UNIQUE (tenant_id, id),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX auth_configs_project_id ON auth_configs (project_id);

CREATE TABLE db_connections (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id          text PRIMARY KEY,
    project_id  text NOT NULL,
    name        text NOT NULL,
    driver      text NOT NULL,
    dsn_ref     text NOT NULL,
    settings    text NOT NULL,
    created_at  timestamptz NOT NULL,
    updated_at  timestamptz NOT NULL,
    UNIQUE (project_id, name),
    UNIQUE (tenant_id, id),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX db_connections_project_id ON db_connections (project_id);

CREATE TABLE tools (
    tenant_id         text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id                text PRIMARY KEY,
    project_id        text NOT NULL,
    name              text NOT NULL,
    description       text NOT NULL,
    kind              text NOT NULL,
    auth_ref          text,
    connection_ref    text,
    enabled           boolean NOT NULL,
    tags              text NOT NULL DEFAULT '[]',
    source            text NOT NULL,
    overrides         text NOT NULL,
    response_shape    text,
    require_approval  boolean NOT NULL DEFAULT false,
    created_at        timestamptz NOT NULL,
    updated_at        timestamptz NOT NULL,
    UNIQUE (project_id, name),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, auth_ref) REFERENCES auth_configs (tenant_id, id),
    FOREIGN KEY (tenant_id, connection_ref) REFERENCES db_connections (tenant_id, id)
);
CREATE INDEX tools_project_id ON tools (project_id);
CREATE INDEX tools_auth_ref ON tools (auth_ref);
CREATE INDEX tools_connection_ref ON tools (connection_ref);

CREATE TABLE specs (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id          text PRIMARY KEY,
    project_id  text NOT NULL,
    kind        text NOT NULL,
    title       text NOT NULL,
    version     text NOT NULL,
    source_url  text,
    filename    text,
    raw         text NOT NULL,
    created_at  timestamptz NOT NULL,
    options     text NOT NULL DEFAULT '{}',
    updated_at  timestamptz,
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX specs_project_id ON specs (project_id);

CREATE TABLE audit_log (
    tenant_id        text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id               text PRIMARY KEY,
    project_id       text NOT NULL,
    ts               timestamptz NOT NULL,
    tool_id          text,
    tool_name        text NOT NULL,
    connection_id    text,
    connection_name  text NOT NULL,
    origin           text NOT NULL,
    statement_class  text NOT NULL,
    sql              text NOT NULL,
    params           text NOT NULL,
    rows_affected    bigint,
    outcome          text NOT NULL,
    error            text,
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX audit_log_project_ts ON audit_log (project_id, ts DESC);

CREATE TABLE call_log (
    tenant_id         text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id                text PRIMARY KEY,
    project_id        text NOT NULL,
    ts                timestamptz NOT NULL,
    tool_id           text,
    tool_name         text NOT NULL,
    origin            text NOT NULL,
    client            text,
    arguments         text NOT NULL,
    status            text NOT NULL,
    duration_ms       bigint NOT NULL,
    response_chars    bigint NOT NULL,
    upstream_status   bigint,
    error             text,
    approval          text,
    approved_by       text,
    approval_wait_ms  bigint,
    api_key           text,
    parent_id         text,
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX call_log_project_ts ON call_log (project_id, ts);
CREATE INDEX call_log_project_tool_ts ON call_log (project_id, tool_name, ts);

CREATE TABLE oauth_tokens (
    tenant_id       text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    auth_config_id  text PRIMARY KEY,
    access_token    text NOT NULL,
    refresh_token   text,
    expires_at      timestamptz,
    scope           text,
    connected_at    timestamptz NOT NULL,
    connected_by    text,
    updated_at      timestamptz NOT NULL,
    FOREIGN KEY (tenant_id, auth_config_id) REFERENCES auth_configs (tenant_id, id) ON DELETE CASCADE
);

CREATE TABLE api_keys (
    tenant_id     text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id            text PRIMARY KEY,
    project_id    text NOT NULL,
    name          text NOT NULL,
    prefix        text NOT NULL,
    key_hash      text NOT NULL UNIQUE,
    tools         text,
    expires_at    timestamptz,
    created_at    timestamptz NOT NULL,
    created_by    text,
    last_used_at  timestamptz,
    UNIQUE (project_id, name),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX api_keys_project ON api_keys (project_id);

CREATE TABLE oauth_clients (
    tenant_id      text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                   REFERENCES tenants (id) ON DELETE CASCADE,
    client_id      text PRIMARY KEY,
    secret_hash    text,
    name           text NOT NULL,
    redirect_uris  text NOT NULL,
    auth_method    text NOT NULL,
    created_at     timestamptz NOT NULL
);

CREATE TABLE oauth_grants (
    tenant_id           text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id                  text PRIMARY KEY,
    client_id           text NOT NULL REFERENCES oauth_clients (client_id) ON DELETE CASCADE,
    project_id          text NOT NULL,
    approved_by         text,
    access_hash         text NOT NULL UNIQUE,
    access_expires_at   timestamptz NOT NULL,
    refresh_hash        text NOT NULL UNIQUE,
    refresh_expires_at  timestamptz NOT NULL,
    created_at          timestamptz NOT NULL,
    last_used_at        timestamptz,
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);
CREATE INDEX oauth_grants_project ON oauth_grants (project_id);

CREATE TABLE resources (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id          text PRIMARY KEY,
    project_id  text NOT NULL,
    name        text NOT NULL,
    description text NOT NULL DEFAULT '',
    mime_type   text NOT NULL,
    content     text NOT NULL,
    created_at  timestamptz NOT NULL,
    updated_at  timestamptz NOT NULL,
    UNIQUE (project_id, name),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);

CREATE TABLE prompts (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id          text PRIMARY KEY,
    project_id  text NOT NULL,
    name        text NOT NULL,
    description text NOT NULL DEFAULT '',
    arguments   text NOT NULL,
    template    text NOT NULL,
    created_at  timestamptz NOT NULL,
    updated_at  timestamptz NOT NULL,
    UNIQUE (project_id, name),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);

CREATE TABLE tenant_secrets (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true)
                REFERENCES tenants (id) ON DELETE CASCADE,
    id          text PRIMARY KEY,
    name        text NOT NULL,
    version     bigint NOT NULL,
    ciphertext  bytea NOT NULL,
    status      text NOT NULL,
    created_at  timestamptz NOT NULL,
    created_by  text,
    UNIQUE (tenant_id, name, version)
);

-- UI accounts stay operator-level (break-glass); unused in hosted Phase 1.
CREATE TABLE users (
    id                   text PRIMARY KEY,
    username             text NOT NULL,
    password_hash        text NOT NULL,
    created_at           timestamptz NOT NULL,
    password_changed_at  timestamptz NOT NULL,
    role                 text NOT NULL DEFAULT 'admin'
);
CREATE UNIQUE INDEX users_username ON users (lower(username));
CREATE TABLE sessions (
    token_hash    text PRIMARY KEY,
    user_id       text NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at    timestamptz NOT NULL,
    last_seen_at  timestamptz NOT NULL
);
CREATE TABLE login_backoff (
    key              text PRIMARY KEY,
    failures         bigint NOT NULL,
    last_failure_at  timestamptz NOT NULL,
    locked_until     timestamptz
);
CREATE TABLE project_access (
    tenant_id   text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    user_id     text NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id  text NOT NULL,
    level       text NOT NULL,
    PRIMARY KEY (user_id, project_id),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
);

-- Row-level security on every tenant-owned table.
DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['projects', 'auth_configs', 'db_connections', 'tools', 'specs',
        'audit_log', 'call_log', 'oauth_tokens', 'api_keys', 'oauth_clients', 'oauth_grants',
        'resources', 'prompts', 'tenant_secrets', 'project_access']
    LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY tenant_isolation ON %I '
            'USING (tenant_id = current_setting(''app.tenant_id'', true)) '
            'WITH CHECK (tenant_id = current_setting(''app.tenant_id'', true))', t);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON %I TO forge_app', t);
    END LOOP;
END $$;

GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO forge_operator;
