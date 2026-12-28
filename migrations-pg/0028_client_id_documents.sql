-- Apps known by a client ID document: until when the stored copy of the
-- document is fresh. NULL for apps that registered themselves.
ALTER TABLE oauth_clients ADD COLUMN document_until timestamptz;

-- A document's address is the same app for every tenant, so client IDs are
-- unique per tenant.
ALTER TABLE oauth_grants DROP CONSTRAINT oauth_grants_client_id_fkey;
ALTER TABLE oauth_clients DROP CONSTRAINT oauth_clients_pkey;
ALTER TABLE oauth_clients ADD PRIMARY KEY (tenant_id, client_id);
ALTER TABLE oauth_grants ADD FOREIGN KEY (tenant_id, client_id)
    REFERENCES oauth_clients (tenant_id, client_id) ON DELETE CASCADE;
