//! Tenant limits shared across nodes through Redis, and the per-node
//! fallback when Redis is away.

use std::time::Duration;

use chrono::Utc;
use forge_core::{Limits, TenantId};
use forge_hosted::limits::TenantLimits;
use forge_hosted::redis::Redis;
use uuid::Uuid;

fn url() -> Option<String> {
    let u = std::env::var("MCP_FORGE_TEST_REDIS_URL").ok();
    if u.is_none() {
        eprintln!("skipped: MCP_FORGE_TEST_REDIS_URL not set");
    }
    u
}

/// Two "nodes": separate limiters on one Redis.
fn nodes(url: &str) -> (TenantLimits, TenantLimits) {
    (
        TenantLimits::default().with_redis(Redis::connect(url, "a").unwrap()),
        TenantLimits::default().with_redis(Redis::connect(url, "b").unwrap()),
    )
}

fn limits() -> Limits {
    Limits {
        requests_per_sec: 1,
        burst: 5,
        tool_calls_per_min: 3,
        concurrent_calls: 1,
        max_timeout_ms: 1_000,
        ..Limits::default()
    }
}

#[tokio::test]
async fn gcra_shared_across_nodes() {
    let Some(url) = url() else { return };
    let (a, b) = nodes(&url);
    let (t, v, l) = (TenantId(Uuid::new_v4()), Utc::now(), limits());
    for i in 0..5 {
        let node = if i % 2 == 0 { &a } else { &b };
        assert!(
            node.check_request_shared(t, v, &l).await.is_ok(),
            "request {i}"
        );
    }
    let wait = b.check_request_shared(t, v, &l).await.unwrap_err();
    assert!(
        wait > Duration::ZERO && wait <= Duration::from_secs(1),
        "{wait:?}"
    );
    assert!(a.check_request_shared(t, v, &l).await.is_err());
    // Tool calls have their own budget: 3 a minute.
    for _ in 0..3 {
        assert!(a.check_tool_call_shared(t, v, &l).await.is_ok());
    }
    assert!(b.check_tool_call_shared(t, v, &l).await.is_err());
}

#[tokio::test]
async fn leases_shared_and_released() {
    let Some(url) = url() else { return };
    let (a, b) = nodes(&url);
    let (t, v, l) = (TenantId(Uuid::new_v4()), Utc::now(), limits());
    let held = a.slot_shared(t, v, &l).await.expect("first slot");
    assert!(
        b.slot_shared(t, v, &l).await.is_none(),
        "cap 1 holds across nodes"
    );
    drop(held);
    // Release is sent in the background.
    let mut got = None;
    for _ in 0..50 {
        if let Some(s) = b.slot_shared(t, v, &l).await {
            got = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(got.is_some(), "slot freed after release");
}

#[tokio::test]
async fn leases_expire() {
    let Some(url) = url() else { return };
    let (a, b) = nodes(&url);
    let (t, v) = (TenantId(Uuid::new_v4()), Utc::now());
    // Lease = max_timeout_ms + 5 s; a node that dies never releases it.
    let l = Limits {
        max_timeout_ms: 0,
        ..limits()
    };
    let held = a.slot_shared(t, v, &l).await.expect("first slot");
    std::mem::forget(held);
    assert!(b.slot_shared(t, v, &l).await.is_none());
    tokio::time::sleep(Duration::from_millis(5_300)).await;
    assert!(
        b.slot_shared(t, v, &l).await.is_some(),
        "expired lease freed"
    );
}

#[tokio::test]
async fn redis_down_falls_back() {
    // Nothing listens on port 1: per-node limits apply, nothing errors.
    let down = Redis::connect("redis://127.0.0.1:1", "a").unwrap();
    let a = TenantLimits::default().with_redis(down.clone());
    let (t, v, l) = (TenantId(Uuid::new_v4()), Utc::now(), limits());
    for _ in 0..5 {
        assert!(a.check_request_shared(t, v, &l).await.is_ok());
    }
    assert!(a.check_request_shared(t, v, &l).await.is_err());
    let s = a.slot_shared(t, v, &l).await.expect("local slot");
    assert!(a.slot_shared(t, v, &l).await.is_none());
    drop(s);
    assert!(a.slot_shared(t, v, &l).await.is_some());
    assert!(down.degraded_count() >= 1);
}

/// Raising a tenant's limits takes effect at once on every node, as it
/// does with per-node limits: the old policy's debt isn't carried over.
#[tokio::test]
async fn policy_change_resets_shared_rates() {
    let Some(url) = url() else { return };
    let (a, b) = nodes(&url);
    let (t, v, l) = (TenantId(Uuid::new_v4()), Utc::now(), limits());
    for _ in 0..5 {
        assert!(a.check_request_shared(t, v, &l).await.is_ok());
    }
    for _ in 0..3 {
        assert!(a.check_tool_call_shared(t, v, &l).await.is_ok());
    }
    assert!(b.check_request_shared(t, v, &l).await.is_err());
    assert!(b.check_tool_call_shared(t, v, &l).await.is_err());
    let raised = Limits {
        requests_per_sec: 100,
        burst: 200,
        tool_calls_per_min: 600,
        ..l
    };
    let v2 = v + chrono::Duration::seconds(1);
    assert!(b.check_request_shared(t, v2, &raised).await.is_ok());
    assert!(b.check_tool_call_shared(t, v2, &raised).await.is_ok());
}
