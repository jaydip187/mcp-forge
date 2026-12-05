-- Operator keys that sign identity assertions (ES256). Operator-only: no
-- tenant rows, no RLS, nothing granted to forge_app. The private key is
-- wrapped by the KEK provider; the public JWK is published.
CREATE TABLE signing_keys (
    kid              text PRIMARY KEY,
    private_key      bytea NOT NULL,
    private_key_kek  text NOT NULL,
    public_jwk       jsonb NOT NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    retired_at       timestamptz
);
-- At most one active key.
CREATE UNIQUE INDEX signing_keys_one_active ON signing_keys ((true)) WHERE retired_at IS NULL;
GRANT SELECT, INSERT, UPDATE, DELETE ON signing_keys TO forge_operator;
