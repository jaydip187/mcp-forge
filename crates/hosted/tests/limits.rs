//! Per-tenant rate limits.

use std::time::{Duration, Instant};

use chrono::Utc;
use forge_core::{Limits, TenantId};
use forge_hosted::limits::{RateLimiter, TenantLimits};
use uuid::Uuid;

#[test]
fn gcra_allows_burst_then_paces() {
    let rl = RateLimiter::new(10, 5);
    let t0 = Instant::now();
    for i in 0..5 {
        assert!(rl.check(t0).is_ok(), "check {i}");
    }
    let wait = rl.check(t0).unwrap_err();
    assert_eq!(wait, Duration::from_millis(100));
    assert!(rl.check(t0 + Duration::from_millis(99)).is_err());
    assert!(rl.check(t0 + Duration::from_millis(100)).is_ok());
    assert!(rl.check(t0 + Duration::from_millis(100)).is_err());
}

#[test]
fn per_minute_limits_allow_the_whole_count_at_once() {
    let rl = RateLimiter::per_period(3, Duration::from_secs(60));
    let t0 = Instant::now();
    for _ in 0..3 {
        assert!(rl.check(t0).is_ok());
    }
    assert_eq!(rl.check(t0).unwrap_err(), Duration::from_secs(20));
}

#[test]
fn limits_rebuild_after_policy_change() {
    let tl = TenantLimits::new(100);
    let t = TenantId(Uuid::new_v4());
    let other = TenantId(Uuid::new_v4());
    let v1 = Utc::now();
    let tight = Limits {
        requests_per_sec: 1,
        burst: 1,
        ..Limits::default()
    };
    let now = Instant::now();
    assert!(tl.check_request(t, v1, &tight, now).is_ok());
    assert!(tl.check_request(t, v1, &tight, now).is_err());
    // Another tenant has its own budget.
    assert!(tl.check_request(other, v1, &tight, now).is_ok());
    // A policy change (new version) starts over with the new limits.
    let v2 = v1 + chrono::Duration::seconds(1);
    let loose = Limits {
        requests_per_sec: 5,
        burst: 5,
        ..Limits::default()
    };
    for _ in 0..5 {
        assert!(tl.check_request(t, v2, &loose, now).is_ok());
    }
    assert!(tl.check_request(t, v2, &loose, now).is_err());
}

#[test]
fn concurrency_slots_are_per_tenant() {
    let tl = TenantLimits::new(100);
    let t = TenantId(Uuid::new_v4());
    let v = Utc::now();
    let one = Limits {
        concurrent_calls: 1,
        ..Limits::default()
    };
    let slot = tl.try_slot(t, v, &one).expect("first slot");
    assert!(tl.try_slot(t, v, &one).is_none());
    assert!(tl.try_slot(TenantId(Uuid::new_v4()), v, &one).is_some());
    drop(slot);
    assert!(tl.try_slot(t, v, &one).is_some());
}
