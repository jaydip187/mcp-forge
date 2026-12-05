-- After a tenant's data key is rotated, the one before it stays here so
-- secrets sealed with it (by a node that hadn't heard yet) still open.
ALTER TABLE tenants ADD COLUMN previous_data_key bytea;
ALTER TABLE tenants ADD COLUMN previous_data_key_kek text;
