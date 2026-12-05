//! Per-tenant rate limits (GCRA) and concurrency slots.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use forge_core::{Limits, Lru, TenantId};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::redis::Redis;

/// Generic cell rate algorithm: `burst` at once, then one per interval.
#[derive(Debug)]
pub struct RateLimiter {
    /// Emission interval (T).
    t: Duration,
    /// Burst tolerance minus one interval (tau − T).
    slack: Duration,
    /// Theoretical arrival time.
    tat: Mutex<Option<Instant>>,
}

impl RateLimiter {
    /// `rate_per_sec` steady rate, `burst` allowed at once (both at least 1).
    pub fn new(rate_per_sec: u32, burst: u32) -> Self {
        Self::with_interval(Duration::from_secs(1) / rate_per_sec.max(1), burst)
    }

    /// `count` per `period`, all of them allowed at once.
    pub fn per_period(count: u32, period: Duration) -> Self {
        Self::with_interval(period / count.max(1), count)
    }

    fn with_interval(t: Duration, burst: u32) -> Self {
        Self {
            t,
            slack: t * burst.max(1).saturating_sub(1),
            tat: Mutex::new(None),
        }
    }

    /// Ok, or how long until the next request would be allowed.
    pub fn check(&self, now: Instant) -> Result<(), Duration> {
        let mut tat = self.tat.lock().expect("rate limiter poisoned");
        let start = tat.map_or(now, |t| t.max(now));
        let ahead = start - now;
        if ahead > self.slack {
            return Err(ahead - self.slack);
        }
        *tat = Some(start + self.t);
        Ok(())
    }
}

struct Entry {
    /// The tenant's `updated_at` these were built for.
    version: DateTime<Utc>,
    requests: Arc<RateLimiter>,
    calls: Arc<RateLimiter>,
    slots: Arc<Semaphore>,
}

/// Limiters per tenant, rebuilt when the tenant changes. Holds at most
/// `cap` tenants (least recently used go; they start fresh).
pub struct TenantLimits {
    inner: Mutex<Lru<TenantId, Entry>>,
    /// Shares the limits across nodes; the local ones are the fallback.
    redis: Option<Redis>,
}

impl std::fmt::Debug for TenantLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantLimits").finish_non_exhaustive()
    }
}

/// Tenants tracked at once.
pub const MAX_TRACKED_TENANTS: usize = 10_000;

impl Default for TenantLimits {
    fn default() -> Self {
        Self::new(MAX_TRACKED_TENANTS)
    }
}

impl TenantLimits {
    pub fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(Lru::new(cap)),
            redis: None,
        }
    }

    fn with<R>(
        &self,
        t: TenantId,
        version: DateTime<Utc>,
        l: &Limits,
        f: impl FnOnce(&Entry) -> R,
    ) -> R {
        let mut map = self.inner.lock().expect("tenant limits poisoned");
        let fresh = map.get(&t).is_some_and(|e| e.version == version);
        if !fresh {
            map.insert(
                t,
                Entry {
                    version,
                    requests: Arc::new(RateLimiter::new(l.requests_per_sec, l.burst)),
                    calls: Arc::new(RateLimiter::per_period(
                        l.tool_calls_per_min,
                        Duration::from_secs(60),
                    )),
                    slots: Arc::new(Semaphore::new(l.concurrent_calls.max(1) as usize)),
                },
            );
        }
        f(map.get(&t).expect("just inserted"))
    }

    /// An MCP request from tenant `t` (whose `updated_at` is `version`).
    pub fn check_request(
        &self,
        t: TenantId,
        version: DateTime<Utc>,
        l: &Limits,
        now: Instant,
    ) -> Result<(), Duration> {
        let rl = self.with(t, version, l, |e| e.requests.clone());
        rl.check(now)
    }

    /// A tool call by tenant `t`.
    pub fn check_tool_call(
        &self,
        t: TenantId,
        version: DateTime<Utc>,
        l: &Limits,
        now: Instant,
    ) -> Result<(), Duration> {
        let rl = self.with(t, version, l, |e| e.calls.clone());
        rl.check(now)
    }

    /// A slot for a running tool call, if one is free right now.
    pub fn try_slot(
        &self,
        t: TenantId,
        version: DateTime<Utc>,
        l: &Limits,
    ) -> Option<OwnedSemaphorePermit> {
        let sem = self.with(t, version, l, |e| e.slots.clone());
        sem.try_acquire_owned().ok()
    }
}

/// A running tool call's slot: this node's permit and, with Redis, the
/// tenant-wide lease. Dropping it gives both back.
pub struct Slot {
    _local: OwnedSemaphorePermit,
    lease: Option<(Redis, String, String)>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some((redis, key, member)) = self.lease.take() {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move { redis.release(&key, &member).await });
            }
        }
    }
}

/// Extra time a lease outlives the longest allowed call.
const LEASE_GRACE: Duration = Duration::from_secs(5);

impl TenantLimits {
    /// Shares these limits with every node on `redis`.
    pub fn with_redis(mut self, redis: Redis) -> Self {
        self.redis = Some(redis);
        self
    }

    async fn shared_rate(
        &self,
        key: String,
        interval: Duration,
        burst: u32,
        local: impl FnOnce() -> Result<(), Duration>,
    ) -> Result<(), Duration> {
        let Some(r) = &self.redis else {
            return local();
        };
        match r.gcra(&key, interval, burst).await {
            Ok(v) => v,
            Err(e) => {
                r.degraded("rate limit", &e);
                local()
            }
        }
    }

    /// [`check_request`](Self::check_request) across every node.
    pub async fn check_request_shared(
        &self,
        t: TenantId,
        version: DateTime<Utc>,
        l: &Limits,
    ) -> Result<(), Duration> {
        let interval = Duration::from_secs(1) / l.requests_per_sec.max(1);
        // Keyed by policy version, like the local limiter: a new policy
        // starts clean.
        self.shared_rate(
            format!("forge:t:{}:rl:req:{}", t.0, version.timestamp_millis()),
            interval,
            l.burst,
            || self.check_request(t, version, l, Instant::now()),
        )
        .await
    }

    /// [`check_tool_call`](Self::check_tool_call) across every node.
    pub async fn check_tool_call_shared(
        &self,
        t: TenantId,
        version: DateTime<Utc>,
        l: &Limits,
    ) -> Result<(), Duration> {
        let n = l.tool_calls_per_min.max(1);
        let interval = Duration::from_secs(60) / n;
        self.shared_rate(
            format!("forge:t:{}:rl:call:{}", t.0, version.timestamp_millis()),
            interval,
            n,
            || self.check_tool_call(t, version, l, Instant::now()),
        )
        .await
    }

    /// A slot for a running call: this node's first, then the tenant-wide
    /// lease. Without Redis (or while it is away) only this node's count.
    pub async fn slot_shared(
        &self,
        t: TenantId,
        version: DateTime<Utc>,
        l: &Limits,
    ) -> Option<Slot> {
        let local = self.try_slot(t, version, l)?;
        let Some(r) = &self.redis else {
            return Some(Slot {
                _local: local,
                lease: None,
            });
        };
        let key = format!("forge:t:{}:slots", t.0);
        let ttl = Duration::from_millis(u64::from(l.max_timeout_ms)) + LEASE_GRACE;
        match r.lease(&key, l.concurrent_calls.max(1), ttl).await {
            Ok(Some(member)) => Some(Slot {
                _local: local,
                lease: Some((r.clone(), key, member)),
            }),
            Ok(None) => None,
            Err(e) => {
                r.degraded("concurrency lease", &e);
                Some(Slot {
                    _local: local,
                    lease: None,
                })
            }
        }
    }
}
