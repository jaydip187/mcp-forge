//! The hosted Redis client: works when Redis is there, degrades (never
//! errors or hangs) when it isn't.

use std::time::{Duration, Instant};

use forge_hosted::redis::{Redis, RedisHealth};

fn url() -> Option<String> {
    let u = std::env::var("MCP_FORGE_TEST_REDIS_URL").ok();
    if u.is_none() {
        eprintln!("skipped: MCP_FORGE_TEST_REDIS_URL not set");
    }
    u
}

#[tokio::test]
async fn connects_and_pings() {
    let Some(url) = url() else { return };
    let r = Redis::connect(&url, "node-a").unwrap();
    assert_eq!(r.health().await, RedisHealth::Ok);
    assert_eq!(r.node(), "node-a");
}

#[tokio::test]
async fn unreachable_is_degraded_not_error() {
    // Nothing listens on port 1.
    let r = Redis::connect("redis://127.0.0.1:1", "node-a").unwrap();
    let started = Instant::now();
    assert_eq!(r.health().await, RedisHealth::Degraded);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(r.degraded_count() >= 1);
}

#[test]
fn bad_url_is_an_error() {
    assert!(Redis::connect("not a url", "n").is_err());
}
