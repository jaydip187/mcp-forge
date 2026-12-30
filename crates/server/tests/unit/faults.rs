use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::routing::get;
use axum::Router;
use tower::ServiceExt as _;

use super::*;

/// A router with a route that crashes, which the real ones never have.
fn app() -> Router {
    wrap(
        Router::new()
            .route("/ok", get(|| async { "fine" }))
            .route("/crash", get(crash))
            .route("/bad", get(|| async { StatusCode::BAD_REQUEST }))
            .route(
                "/broken",
                get(|| async { crate::security::internal_error() }),
            ),
    )
}

async fn crash() -> &'static str {
    panic!("on purpose")
}

async fn send(app: &Router, path: &str, accept: &str) -> (u16, Option<String>, String) {
    let req = Request::get(path)
        .header("accept", accept)
        .body(Body::empty())
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    let reference = r
        .headers()
        .get(REFERENCE_HEADER)
        .map(|v| v.to_str().unwrap().to_owned());
    let status = r.status().as_u16();
    let body = to_bytes(r.into_body(), 10_000).await.unwrap();
    (status, reference, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn a_crash_is_a_500_with_a_reference() {
    let app = app();
    for path in ["/crash", "/broken"] {
        let (status, reference, body) = send(&app, path, "*/*").await;
        let r = reference.expect("a reference");
        assert_eq!(status, 500);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["error"]["code"], "internal");
        assert_eq!(v["error"]["reference"], r);
        assert_eq!(
            v["error"]["message"],
            format!("Something went wrong. Reference {r}.")
        );
    }
}

#[tokio::test]
async fn a_browser_gets_a_page() {
    let (status, reference, body) = send(&app(), "/crash", "text/html,*/*").await;
    assert_eq!(status, 500);
    assert!(body.starts_with("<!doctype html>"), "{body}");
    let r = reference.unwrap();
    assert!(
        body.contains(&format!("Something went wrong. Reference {r}.")),
        "{body}"
    );
}

#[tokio::test]
async fn next_request_still_works_and_expected_errors_have_no_reference() {
    let app = app();
    send(&app, "/crash", "*/*").await;
    assert_eq!(
        send(&app, "/ok", "*/*").await,
        (200, None, "fine".to_owned())
    );
    assert_eq!(send(&app, "/bad", "*/*").await.1, None);
    assert_eq!(send(&app, "/nowhere", "*/*").await.1, None);
}

#[tokio::test]
async fn work_goes_on_when_the_request_is_dropped() {
    let (go, wait) = tokio::sync::oneshot::channel::<()>();
    let (done, end) = tokio::sync::oneshot::channel();
    let reference = ErrorRef::new();
    let mut request = Box::pin(with_ref(
        reference.clone(),
        run_to_end(async move {
            wait.await.unwrap();
            done.send(current_ref()).unwrap();
        }),
    ));
    tokio::select! {
        biased;
        () = &mut request => panic!("it waits for `go`"),
        () = std::future::ready(()) => {}
    }
    drop(request);
    go.send(()).unwrap();
    assert_eq!(end.await.unwrap(), Some(reference));
}

#[tokio::test]
async fn a_crash_in_it_is_the_requests_crash() {
    let app = wrap(Router::new().route(
        "/crash",
        get(|| async { run_to_end(async { crash().await }).await }),
    ));
    let (status, reference, body) = send(&app, "/crash", "*/*").await;
    assert_eq!(status, 500);
    assert!(body.contains(&reference.expect("a reference")), "{body}");
}

#[test]
fn logged_path_leaves_out_link_tokens() {
    for (uri, want) in [
        ("/auth/link?token=mcpl_secret123", "/auth/link"),
        (
            "https://acme.example.com/auth/embed?token=emb_secret123&next=/",
            "/auth/embed",
        ),
        ("/portal/api/session", "/portal/api/session"),
    ] {
        let uri: axum::http::Uri = uri.parse().unwrap();
        let got = logged_path(&uri);
        assert_eq!(got, want);
        assert!(!got.contains("secret123"), "{got}");
    }
}

#[tokio::test]
async fn crashed_job_runs_again() {
    let runs = Arc::new(AtomicUsize::new(0));
    let r = runs.clone();
    let job = supervised_after(
        "test",
        CancellationToken::new(),
        Duration::from_millis(5),
        move || {
            let r = r.clone();
            async move {
                assert!(r.fetch_add(1, Ordering::SeqCst) >= 2, "too early");
            }
        },
    );
    tokio::time::timeout(Duration::from_secs(5), job)
        .await
        .expect("the third run ends")
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn stopping_ends_supervised_jobs() {
    let stop = CancellationToken::new();
    let job = supervised_after("test", stop.clone(), Duration::from_secs(600), || async {
        panic!("always")
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!job.is_finished(), "it waits before running again");
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(5), job)
        .await
        .expect("stopped while waiting")
        .unwrap();
}

/// The call log's writer has no pause: rows keep coming, also while stopping.
#[tokio::test]
async fn a_queue_outlives_a_crash_of_its_reader() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (rx, stop) = (
        Arc::new(tokio::sync::Mutex::new(rx)),
        CancellationToken::new(),
    );
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    for n in 1..=4 {
        tx.send(n).unwrap();
    }
    drop(tx);
    stop.cancel();
    let out = seen.clone();
    supervised_after("test", stop, Duration::ZERO, move || {
        let (rx, out) = (rx.clone(), out.clone());
        async move {
            while let Some(n) = rx.lock().await.recv().await {
                assert!(n != 2, "a row it can't handle");
                out.lock().unwrap().push(n);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(*seen.lock().unwrap(), [1, 3, 4]);
}

/// Or a caller has a reference that nobody can find.
#[test]
fn spans_with_the_reference_are_kept_at_every_level() {
    let errors = tracing_subscriber::fmt()
        .with_env_filter("error")
        .with_writer(std::io::sink)
        .finish();
    tracing::subscriber::with_default(errors, || {
        let req = Request::get("/x").body(Body::empty()).unwrap();
        assert!(!request_span(&req).is_disabled());
    });
}
