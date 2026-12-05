-- How far a worker job got (e.g. the last hour the usage rollup covered),
-- so it can catch up after an outage.
CREATE TABLE job_watermarks (
    name text PRIMARY KEY,
    at   timestamptz NOT NULL
);
GRANT SELECT, INSERT, UPDATE, DELETE ON job_watermarks TO forge_operator;
