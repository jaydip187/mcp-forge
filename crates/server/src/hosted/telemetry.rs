//! OpenTelemetry traces over OTLP/HTTP (protobuf), on when
//! `OTEL_EXPORTER_OTLP_ENDPOINT` is set. Spans come from `tracing`; each
//! logged tool call keeps the id of the trace it ran in.

use anyhow::Context as _;
use opentelemetry::trace::{TraceContextExt as _, TracerProvider as _};
use opentelemetry_otlp::{Protocol, SpanExporter, WithExportConfig as _};
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider};
use opentelemetry_sdk::Resource;
use tracing::Subscriber;
use tracing_opentelemetry::{OpenTelemetryLayer, OpenTelemetrySpanExt as _};
use tracing_subscriber::registry::LookupSpan;

/// The exporter; flush it before the process exits.
pub struct Telemetry {
    provider: SdkTracerProvider,
}

impl Telemetry {
    /// Sends the spans still buffered.
    pub fn flush(&self) {
        if let Err(e) = self.provider.force_flush() {
            tracing::warn!(error = %e, "could not flush traces");
        }
    }

    pub fn shutdown(self) {
        self.flush();
        let _ = self.provider.shutdown();
    }
}

fn current_trace_id() -> Option<String> {
    let cx = tracing::Span::current().context();
    let sc = cx.span().span_context().clone();
    sc.is_valid().then(|| sc.trace_id().to_string())
}

/// An exporter to the collector at `base` (traces go to
/// `{base}/v1/traces`) and the layer feeding it.
/// The collector as it may be logged: scheme, host and port only, never
/// credentials, path or query.
pub fn shown_endpoint(base: &str) -> String {
    match reqwest::Url::parse(base) {
        Ok(u) if u.host_str().is_some() => {
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!(
                "{}://{}{port}",
                u.scheme(),
                u.host_str().unwrap_or_default()
            )
        }
        _ => "(invalid URL)".into(),
    }
}

pub fn otlp<S>(base: &str) -> anyhow::Result<(Telemetry, OpenTelemetryLayer<S, SdkTracer>)>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let endpoint = format!("{}/v1/traces", base.trim_end_matches('/'));
    // The exporter's HTTP client is a blocking one: build it off the async
    // runtime.
    let exporter = std::thread::spawn(move || {
        SpanExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_endpoint(endpoint)
            .build()
    })
    .join()
    .map_err(|_| anyhow::anyhow!("the OTLP exporter setup panicked"))?
    .context("setting up OTLP trace export (OTEL_EXPORTER_OTLP_ENDPOINT)")?;
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(Resource::builder().with_service_name("mcp-forge").build())
        .build();
    let tracer = provider.tracer("mcp-forge");
    forge_core::set_trace_id_source(current_trace_id);
    Ok((
        Telemetry { provider },
        tracing_opentelemetry::layer().with_tracer(tracer),
    ))
}

#[cfg(test)]
mod tests {
    use super::shown_endpoint;

    #[test]
    fn endpoint_is_logged_without_credentials() {
        assert_eq!(
            shown_endpoint("https://user:s3cret@otel.example.com:4318/x?token=abc"),
            "https://otel.example.com:4318"
        );
        assert_eq!(
            shown_endpoint("http://collector:4318"),
            "http://collector:4318"
        );
        assert_eq!(shown_endpoint("not a url s3cret"), "(invalid URL)");
    }
}
