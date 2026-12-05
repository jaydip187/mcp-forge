-- The OpenTelemetry trace a call ran in (when tracing is on).
ALTER TABLE call_log ADD COLUMN trace_id text;
