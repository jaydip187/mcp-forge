//! Internal errors and crashes while serving: each request and job run has
//! a reference, in its log lines and in what the caller is told.

use std::future::Future;
use std::time::Duration;

use axum::extract::Request;
use axum::http::header::{ACCEPT, CACHE_CONTROL};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::Router;
use forge_mcp::fault::{catch, current_ref, with_ref, ErrorRef};
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tower_http::trace::TraceLayer;
use tracing::Instrument as _;

pub use forge_mcp::fault::internal_message;

/// Names the reference on every 500.
pub const REFERENCE_HEADER: &str = "x-error-reference";

/// How long a crashed job waits before it runs again.
const JOB_WAIT: Duration = Duration::from_secs(60);

/// Gives every request of `app` a reference and a log span, and answers a
/// crash with a 500. The outermost layer.
pub fn wrap(app: Router) -> Router {
    app.layer(TraceLayer::new_for_http().make_span_with(request_span))
        .layer(axum::middleware::from_fn(guard))
}

async fn guard(mut req: Request, next: Next) -> Response {
    let reference = ErrorRef::new();
    // Tool calls run in tasks of their own and find it here.
    req.extensions_mut().insert(reference.clone());
    let wants_page = req
        .headers()
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"));
    with_ref(reference.clone(), async move {
        let mut r = match catch(next.run(req)).await {
            Ok(r) => r,
            Err(_) if wants_page => crash_page(),
            Err(_) => crate::security::internal_error(),
        };
        if r.status() == StatusCode::INTERNAL_SERVER_ERROR {
            if let Ok(v) = HeaderValue::from_str(reference.as_str()) {
                r.headers_mut().insert(REFERENCE_HEADER, v);
            }
        }
        r
    })
    .await
}

/// Plain on purpose: what draws the real pages may be what crashed.
fn crash_page() -> Response {
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <title>Something went wrong</title>\
         <body style=\"font:16px/1.5 system-ui;margin:15vh auto;max-width:28rem;padding:0 1rem\">\
         <p>{}</p></body></html>",
        internal_message()
    );
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(CACHE_CONTROL, "no-store")],
        Html(page),
    )
        .into_response()
}

/// Adds the reference to the `error` object of an internal error's body.
pub(crate) fn add_reference(status: StatusCode, error: &mut Value) {
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        if let Some(r) = current_ref() {
            error["reference"] = r.as_str().into();
        }
    }
}

/// Each request's log span. The query is left out: it can carry one-time
/// link tokens (`/auth/link?token=`). These spans are at the error level so
/// that an error names its reference whatever `RUST_LOG` leaves out.
fn request_span<B>(req: &axum::http::Request<B>) -> tracing::Span {
    tracing::error_span!(
        "request",
        reference = %current_ref().map_or_else(String::new, |r| r.to_string()),
        method = %req.method(),
        path = %logged_path(req.uri()),
        tenant = tracing::field::Empty,
    )
}

/// What the request span shows of `uri`.
fn logged_path(uri: &axum::http::Uri) -> &str {
    uri.path()
}

/// Names the tenant in the log lines of the request running now.
pub(crate) fn note_tenant(slug: &str) {
    tracing::Span::current().record("tenant", slug);
}

/// Runs `work` to its end even if the caller is dropped, as a request is when
/// its client goes away. For work that must not stop halfway. It keeps the
/// request's log span and reference, and a crash carries on in the caller.
pub(crate) async fn run_to_end<F>(work: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let work = Box::pin(work).in_current_span();
    let task = match current_ref() {
        Some(r) => tokio::spawn(with_ref(r, work)),
        None => tokio::spawn(work),
    };
    match task.await {
        Ok(done) => done,
        Err(e) => match e.try_into_panic() {
            Ok(crash) => std::panic::resume_unwind(crash),
            // Nothing cancels it but the runtime, which ends the caller too.
            Err(_) => panic!("stopped with the server"),
        },
    }
}

/// Runs a background job that is started again 60 seconds after a crash.
/// It ends when the job returns, or when `stop` ends the wait.
pub fn supervised<F, Fut>(name: &'static str, stop: CancellationToken, make: F) -> JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    supervised_after(name, stop, JOB_WAIT, make)
}

/// [`supervised`] with another wait. With none the job is always started
/// again, also while stopping, so it can finish what is queued.
pub(crate) fn supervised_after<F, Fut>(
    name: &'static str,
    stop: CancellationToken,
    wait: Duration,
    mut make: F,
) -> JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        loop {
            let span = tracing::error_span!("job", name);
            let run = catch(make()).instrument(span);
            if with_ref(ErrorRef::new(), run).await.is_ok() {
                return;
            }
            tracing::error!(
                job = name,
                wait_secs = wait.as_secs(),
                "a background job crashed; starting it again"
            );
            if wait.is_zero() {
                continue;
            }
            tokio::select! {
                () = stop.cancelled() => return,
                () = tokio::time::sleep(wait) => {}
            }
        }
    })
}

#[cfg(test)]
#[path = "../tests/unit/faults.rs"]
mod tests;
