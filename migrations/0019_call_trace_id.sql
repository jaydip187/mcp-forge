-- The OpenTelemetry trace a call ran in (hosted mode with tracing on).
ALTER TABLE call_log ADD COLUMN trace_id TEXT;
