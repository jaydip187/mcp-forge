-- The call log, range-partitioned by month so retention drops whole
-- partitions instead of deleting rows. Same columns, policies and grants
-- as before; the primary key gains ts (a partition key must be in it).

ALTER TABLE call_log RENAME TO call_log_old;
ALTER INDEX call_log_project_ts RENAME TO call_log_old_project_ts;
ALTER INDEX call_log_project_tool_ts RENAME TO call_log_old_project_tool_ts;

CREATE TABLE call_log (
    tenant_id         text NOT NULL DEFAULT current_setting('app.tenant_id', true),
    id                text NOT NULL,
    project_id        text NOT NULL,
    ts                timestamptz NOT NULL,
    tool_id           text,
    tool_name         text NOT NULL,
    origin            text NOT NULL,
    client            text,
    arguments         text NOT NULL,
    status            text NOT NULL,
    duration_ms       bigint NOT NULL,
    response_chars    bigint NOT NULL,
    upstream_status   bigint,
    error             text,
    approval          text,
    approved_by       text,
    approval_wait_ms  bigint,
    api_key           text,
    parent_id         text,
    PRIMARY KEY (id, ts),
    FOREIGN KEY (tenant_id, project_id) REFERENCES projects (tenant_id, id) ON DELETE CASCADE
) PARTITION BY RANGE (ts);
CREATE INDEX call_log_project_ts ON call_log (project_id, ts);
CREATE INDEX call_log_project_tool_ts ON call_log (project_id, tool_name, ts);

-- Rows outside every monthly partition (far past or future) land here.
CREATE TABLE call_log_default PARTITION OF call_log DEFAULT;

-- Creates the monthly partitions from `from_month` for `months` months,
-- and drops whole months that end on or before `drop_before`. Runs as the
-- table owner (partitions need it); forge_operator may only call it.
CREATE FUNCTION forge_call_log_partitions(from_month date, months int, drop_before timestamptz)
RETURNS void
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
DECLARE
    m date := date_trunc('month', from_month)::date;
    part record;
    upper_bound timestamptz;
BEGIN
    FOR i IN 0 .. greatest(months, 0) - 1 LOOP
        EXECUTE format(
            'CREATE TABLE IF NOT EXISTS %I PARTITION OF call_log FOR VALUES FROM (%L) TO (%L)',
            'call_log_' || to_char(m + make_interval(months => i), 'YYYY_MM'),
            (m + make_interval(months => i))::timestamptz,
            (m + make_interval(months => i + 1))::timestamptz);
    END LOOP;
    IF drop_before IS NOT NULL THEN
        FOR part IN
            SELECT c.relname
            FROM pg_inherits i
            JOIN pg_class c ON c.oid = i.inhrelid
            JOIN pg_class p ON p.oid = i.inhparent
            WHERE p.relname = 'call_log' AND c.relname ~ '^call_log_[0-9]{4}_[0-9]{2}$'
        LOOP
            upper_bound := (to_date(substr(part.relname, 10), 'YYYY_MM') + interval '1 month')::timestamptz;
            IF upper_bound <= drop_before THEN
                EXECUTE format('DROP TABLE %I', part.relname);
            END IF;
        END LOOP;
    END IF;
END $$;
REVOKE ALL ON FUNCTION forge_call_log_partitions(date, int, timestamptz) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION forge_call_log_partitions(date, int, timestamptz) TO forge_operator;

-- The months the existing rows need, plus this month and the next.
DO $$
DECLARE
    first_month date := coalesce((SELECT min(date_trunc('month', ts))::date FROM call_log_old),
                                 date_trunc('month', now())::date);
    months int := (extract(year FROM age(date_trunc('month', now()), first_month)) * 12
                   + extract(month FROM age(date_trunc('month', now()), first_month)))::int + 2;
BEGIN
    PERFORM forge_call_log_partitions(first_month, months, NULL);
END $$;

INSERT INTO call_log SELECT * FROM call_log_old;
DROP TABLE call_log_old;

-- Row-level security and grants, as on every tenant-owned table. Only the
-- parent is granted: forge_app can't read a partition directly.
ALTER TABLE call_log ENABLE ROW LEVEL SECURITY;
ALTER TABLE call_log FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON call_log
    USING (tenant_id = current_setting('app.tenant_id', true))
    WITH CHECK (tenant_id = current_setting('app.tenant_id', true));
GRANT SELECT, INSERT, UPDATE, DELETE ON call_log TO forge_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON call_log TO forge_operator;
