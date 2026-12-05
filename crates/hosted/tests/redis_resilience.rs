//! Redis misbehaving at the connection level: slow replies, cancelled
//! requests, and flows that go silent without closing.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{addr, redis_url, Proxy};
use forge_hosted::redis::{Redis, RedisHealth};
use tokio_util::sync::CancellationToken;

async fn zcard(direct: &Redis, key: &str) -> i64 {
    let k = key.to_owned();
    direct
        .run(Duration::from_secs(2), |mut c| async move {
            redis::cmd("ZCARD").arg(k).query_async(&mut c).await
        })
        .await
        .unwrap()
}

fn key() -> String {
    format!("forge:test:{}:slots", uuid::Uuid::new_v4().simple())
}

/// Redis grants the lease but the reply comes after the caller gave up:
/// the lease must not stay behind holding a slot.
#[tokio::test]
async fn late_lease_reply_leaks_nothing() {
    let Some(url) = redis_url() else { return };
    let proxy = Proxy::start(addr(&url)).await;
    let slow = Redis::connect(&proxy.url(), "slow").unwrap();
    let direct = Redis::connect(&url, "direct").unwrap();
    assert_eq!(slow.health().await, RedisHealth::Ok);
    proxy.delay(Duration::from_millis(150));
    let k = key();
    assert!(slow.lease(&k, 1, Duration::from_secs(30)).await.is_err());
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(zcard(&direct, &k).await, 0, "a lease nobody holds");
}

/// The request is cancelled (client gone) while the lease is in flight.
#[tokio::test]
async fn cancelled_lease_leaks_nothing() {
    let Some(url) = redis_url() else { return };
    let proxy = Proxy::start(addr(&url)).await;
    let slow = Redis::connect(&proxy.url(), "slow").unwrap();
    let direct = Redis::connect(&url, "direct").unwrap();
    assert_eq!(slow.health().await, RedisHealth::Ok);
    proxy.delay(Duration::from_millis(30));
    let k = key();
    let _ = tokio::time::timeout(
        Duration::from_millis(10),
        slow.lease(&k, 1, Duration::from_secs(30)),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(zcard(&direct, &k).await, 0, "a lease nobody holds");
}

/// The subscription's flow goes silent: the listener notices by its
/// heartbeat, resubscribes, and changes arrive again.
#[tokio::test]
async fn subscription_recovers_after_blackhole() {
    let Some(url) = redis_url() else { return };
    let proxy = Proxy::start(addr(&url)).await;
    let listener = Redis::connect(&proxy.url(), "listener").unwrap();
    let other = Redis::connect(&url, "other").unwrap();
    let got = Arc::new(AtomicUsize::new(0));
    let g = got.clone();
    let stop = CancellationToken::new();
    listener.listen_changes_every(
        move |_| {
            g.fetch_add(1, Ordering::SeqCst);
        },
        stop.clone(),
        Duration::from_millis(200),
    );
    let arrived = |n: usize| {
        let got = got.clone();
        async move {
            for _ in 0..40 {
                if got.load(Ordering::SeqCst) >= n {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        }
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    other.publish_change(uuid::Uuid::new_v4());
    assert!(arrived(1).await, "first change");
    proxy.blackhole_existing();
    // Past the heartbeat timeout the listener resubscribes.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    other.publish_change(uuid::Uuid::new_v4());
    assert!(arrived(2).await, "change after the flow went silent");
    assert!(listener.subscribed());
    stop.cancel();
}

/// The shared connection's flow goes silent: after a few timeouts it is
/// replaced and calls work again.
#[tokio::test]
async fn shared_connection_replaced_after_blackhole() {
    let Some(url) = redis_url() else { return };
    let proxy = Proxy::start(addr(&url)).await;
    let r = Redis::connect(&proxy.url(), "r").unwrap();
    assert_eq!(r.health().await, RedisHealth::Ok);
    proxy.blackhole_existing();
    let mut back = false;
    for _ in 0..10 {
        if r.health().await == RedisHealth::Ok {
            back = true;
            break;
        }
    }
    assert!(back, "still on the silent connection");
}
