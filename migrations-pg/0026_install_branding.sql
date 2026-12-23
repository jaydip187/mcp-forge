-- The operator's own branding of the whole install. Not tenant data, so no
-- row-level security: only the operator role may touch it.
CREATE TABLE install_branding (
    id         boolean PRIMARY KEY DEFAULT true CHECK (id),  -- one row
    settings   jsonb NOT NULL DEFAULT '{}',
    updated_at timestamptz NOT NULL
);
-- Apart, so reading the settings never loads the images.
CREATE TABLE install_brand_images (
    kind         text PRIMARY KEY CHECK (kind IN ('logo', 'icon', 'picture')),
    content_type text NOT NULL CHECK (content_type IN ('image/png', 'image/webp')),
    width        integer NOT NULL,
    height       integer NOT NULL,
    version      text NOT NULL,  -- first 16 hex characters of the SHA-256
    bytes        bytea NOT NULL,
    updated_at   timestamptz NOT NULL
);
REVOKE ALL ON install_branding, install_brand_images FROM PUBLIC, forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON install_branding, install_brand_images TO forge_operator;

-- Full administrators may also set the branding. Tokens don't gain it.
UPDATE operator_accounts SET scopes = array_append(scopes, 'branding:write')
 WHERE scopes @> ARRAY['tenants:read', 'tenants:write', 'secrets:write', 'keys:write',
    'calls:read', 'tokens:write', 'templates:read', 'templates:write', 'members:write',
    'grants:write', 'audit:read', 'usage:read', 'webhooks:write', 'signing-keys:write',
    'credentials:write', 'projects:write']
   AND NOT 'branding:write' = ANY (scopes);

-- Domains already added keep the TXT record their owners published.
ALTER TABLE tenant_domains ADD COLUMN neutral_record boolean NOT NULL DEFAULT false;

-- Who made the home tenant's own user. Row-level security is forced, so the
-- owner would otherwise update nothing.
ALTER TABLE tenant_users NO FORCE ROW LEVEL SECURITY;
UPDATE tenant_users SET created_by = 'setup' WHERE created_by = 'mcp-forge';
ALTER TABLE tenant_users FORCE ROW LEVEL SECURITY;
