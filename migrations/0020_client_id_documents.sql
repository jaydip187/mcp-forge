-- Apps known by a client ID document: until when the stored copy of the
-- document is fresh. NULL for apps that registered themselves.
ALTER TABLE oauth_clients ADD COLUMN document_until TEXT;
