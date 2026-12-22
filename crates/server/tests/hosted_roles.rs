//! `--role api|worker|all`, and background jobs that run on one node at a
//! time.

mod hosted_common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use hosted_common::{Hosted, BASE};
use mcp_forge::hosted::{jobs, Role};

async fn status(h: &Hosted, path: &str) -> u16 {
    h.http(BASE)
        .get(h.url(BASE, path))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn worker_serves_only_health() {
    let Some(w) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.role = Role::Worker
    })
    .await
    else {
        return;
    };
    assert_eq!(status(&w, "/healthz").await, 200);
    assert_eq!(status(&w, "/livez").await, 200);
    for p in [
        "/operator/v1/tenants",
        "/",
        "/console",
        "/mcp/x",
        "/t/x/mcp/y",
    ] {
        assert_eq!(status(&w, p).await, 404, "{p}");
    }
    // An api node serves the API.
    let Some(a) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.role = Role::Api
    })
    .await
    else {
        return;
    };
    assert_eq!(status(&a, "/operator/v1/tenants").await, 401);
}

#[tokio::test]
async fn job_runs_once_across_nodes() {
    let Some(a) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let Some(b) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let ran = Arc::new(AtomicUsize::new(0));
    let round = |h: &Hosted| {
        let (store, ran) = (h.state.store.clone(), ran.clone());
        async move {
            jobs::run_locked(&store, "test-job", || async {
                ran.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(300)).await;
            })
            .await
        }
    };
    let (x, y) = tokio::join!(round(&a), round(&b));
    assert_eq!(ran.load(Ordering::SeqCst), 1, "ran on both nodes");
    assert_ne!(x.unwrap(), y.unwrap(), "exactly one node got the lock");
    // Released afterwards: the next round runs.
    assert!(round(&a).await.unwrap());
    assert_eq!(ran.load(Ordering::SeqCst), 2);
}
