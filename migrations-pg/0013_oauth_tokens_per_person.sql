-- Upstream OAuth tokens belong to a person in hosted mode: one row per
-- (auth config, identity). Values are sealed with the tenant's data key.
ALTER TABLE oauth_tokens ADD COLUMN subject text NOT NULL DEFAULT '';
ALTER TABLE oauth_tokens DROP CONSTRAINT oauth_tokens_pkey;
ALTER TABLE oauth_tokens ADD PRIMARY KEY (auth_config_id, subject);
