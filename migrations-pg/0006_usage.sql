-- Hourly usage rolled up from the call log, per tenant, project and tool.
-- Recomputed from call_log (upsert), so late rows are picked up. Latency
-- is a fixed histogram: b00 counts calls of at most 5 ms, then 10, 25, 50,
-- 100, 250, 500, 1000, 2500, 5000, 10000 ms, and b11 everything slower.
CREATE TABLE usage_rollups (
    tenant_id           text NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    project_id          text NOT NULL,
    tool_name           text NOT NULL,
    hour                timestamptz NOT NULL,
    calls               bigint NOT NULL,
    errors              bigint NOT NULL,
    denied              bigint NOT NULL,
    rate_limited        bigint NOT NULL,
    duration_ms_sum     bigint NOT NULL,
    response_chars_sum  bigint NOT NULL,
    b00 bigint NOT NULL, b01 bigint NOT NULL, b02 bigint NOT NULL, b03 bigint NOT NULL,
    b04 bigint NOT NULL, b05 bigint NOT NULL, b06 bigint NOT NULL, b07 bigint NOT NULL,
    b08 bigint NOT NULL, b09 bigint NOT NULL, b10 bigint NOT NULL, b11 bigint NOT NULL,
    PRIMARY KEY (tenant_id, project_id, tool_name, hour)
);
CREATE INDEX usage_rollups_hour ON usage_rollups (hour);

-- Rolling up reads an hour of every tenant's calls.
CREATE INDEX call_log_ts ON call_log (ts);

ALTER TABLE usage_rollups ENABLE ROW LEVEL SECURITY;
ALTER TABLE usage_rollups FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON usage_rollups
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT ON usage_rollups TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON usage_rollups TO forge_operator;
