-- Clients that ever connected are kept when their grants are revoked, so
-- they can reconnect with their client_id. Existing clients count as
-- connected.
ALTER TABLE oauth_clients ADD COLUMN granted boolean NOT NULL DEFAULT true;
