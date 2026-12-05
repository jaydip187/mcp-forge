-- Portal Connections: a member's started upstream OAuth flow (state,
-- PKCE verifier) is a pending value of its own kind.
ALTER TABLE oauth_pending DROP CONSTRAINT oauth_pending_kind_check;
ALTER TABLE oauth_pending ADD CONSTRAINT oauth_pending_kind_check
    CHECK (kind IN ('login', 'handoff', 'embed', 'authorize', 'code', 'upstream_oauth'));
