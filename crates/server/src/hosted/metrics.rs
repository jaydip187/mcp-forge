//! `/metrics` in Prometheus text, on `MCP_FORGE_METRICS_BIND` only.

use axum::extract::{MatchedPath, Request, State};
use axum::http::header;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use forge_core::metrics;

use super::HostedState;

pub fn router(state: HostedState) -> Router {
    let app = Router::new()
        .route("/metrics", get(serve_metrics))
        .with_state(state);
    crate::faults::wrap(app)
}

async fn serve_metrics(State(s): State<HostedState>) -> impl IntoResponse {
    let mut out = String::new();
    metrics::render(&mut out);
    metrics::render_value(
        &mut out,
        "forge_redis_degraded_total",
        "counter",
        "Times this node fell back to its own state because Redis was away.",
        "",
        s.redis.as_ref().map_or(0, |r| r.degraded_count()),
    );
    metrics::render_value(
        &mut out,
        "forge_call_log_dropped_total",
        "counter",
        "Tool call rows dropped because the call log's queue was full.",
        "",
        s.store.calls_dropped(),
    );
    metrics::render_value(
        &mut out,
        "forge_build_info",
        "gauge",
        "This build.",
        &format!("version=\"{}\"", env!("CARGO_PKG_VERSION")),
        1,
    );
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        out,
    )
}

/// Counts a request by its route pattern (never the concrete path, so
/// tenant and project slugs stay out of labels) and status class.
pub async fn count_request(req: Request, next: Next) -> Response {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |m| m.as_str().to_owned());
    let r = next.run(req).await;
    let class = match r.status().as_u16() {
        100..=199 => "1xx",
        200..=299 => "2xx",
        300..=399 => "3xx",
        400..=499 => "4xx",
        _ => "5xx",
    };
    metrics::HTTP_REQUESTS.inc(&[&route, class]);
    r
}

/// Serves `/metrics` on `listener` until the node shuts down.
pub fn spawn(listener: tokio::net::TcpListener, state: HostedState) {
    let stop = state.shutdown.clone();
    let app = router(state);
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
        {
            tracing::error!(error = %e, "the metrics listener stopped");
        }
    });
}
