-- Staged template rollouts: a third rollout mode for templates, its stage
-- (canary tenant slugs and a percentage), and the version promoted to
-- everyone.
ALTER TABLE templates DROP CONSTRAINT templates_rollout_check;
ALTER TABLE templates ADD CONSTRAINT templates_rollout_check
    CHECK (rollout IN ('manual', 'auto', 'staged'));
ALTER TABLE templates ADD COLUMN stage jsonb;
ALTER TABLE templates ADD COLUMN promoted_version integer;
