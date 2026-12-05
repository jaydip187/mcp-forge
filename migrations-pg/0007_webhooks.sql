-- Operator webhooks: endpoints and an outbox of deliveries. Operator-only
-- (no tenant rows, no RLS, nothing granted to forge_app).
CREATE TABLE webhook_endpoints (
    id              text PRIMARY KEY,
    url             text NOT NULL,
    -- The signing secret, wrapped by the KEK provider like tenant keys.
    secret_wrapped  bytea NOT NULL,
    secret_kek      text NOT NULL,
    events          text[] NOT NULL,
    enabled         boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE webhook_outbox (
    id              text PRIMARY KEY,
    endpoint_id     text NOT NULL REFERENCES webhook_endpoints (id) ON DELETE CASCADE,
    event           text NOT NULL,
    -- The exact body sent on every attempt.
    body            text NOT NULL,
    idempotency_key text NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    attempts        integer NOT NULL DEFAULT 0,
    next_at         timestamptz NOT NULL,
    delivered_at    timestamptz,
    -- Set when retries are exhausted.
    failed_at       timestamptz,
    last_error      text,
    UNIQUE (endpoint_id, idempotency_key)
);
CREATE INDEX webhook_outbox_due ON webhook_outbox (next_at)
    WHERE delivered_at IS NULL AND failed_at IS NULL;

GRANT SELECT, INSERT, UPDATE, DELETE ON webhook_endpoints, webhook_outbox TO forge_operator;
