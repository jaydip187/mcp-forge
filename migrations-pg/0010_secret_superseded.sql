-- When a secret version stopped being the active one; previous versions
-- can be restored for 7 days after that, then they are deleted.
ALTER TABLE tenant_secrets ADD COLUMN superseded_at timestamptz;
UPDATE tenant_secrets SET superseded_at = created_at WHERE status = 'previous';
