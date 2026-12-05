//! Redis for running several hosted nodes as one: shared limits, change
//! fan-out and MCP sessions. Redis is never the source of truth: every
//! call has a short timeout, and a caller that gets an error falls back to
//! its per-node equivalent. [`Redis::degraded`] counts those fallbacks and
//! warns at most once a minute.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use redis::aio::ConnectionManager;

/// Timeout for calls on the request path (limits).
pub const FAST: Duration = Duration::from_millis(50);
/// Timeout for everything else.
pub const SLOW: Duration = Duration::from_millis(500);
/// Time allowed for (re)connecting before a call gives up.
const CONNECT: Duration = Duration::from_millis(500);
/// Timeouts in a row after which the shared connection is replaced.
const RESET_AFTER: u32 = 3;
/// How often the change listener checks its subscription is alive.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// Least time between two "Redis degraded" warnings.
const WARN_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedisHealth {
    Ok,
    Degraded,
}

impl RedisHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Degraded => "degraded",
        }
    }
}

/// Why a Redis call didn't happen.
#[derive(Debug)]
pub enum RedisError {
    Timeout,
    Redis(redis::RedisError),
}

impl std::fmt::Display for RedisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => f.write_str("timed out"),
            Self::Redis(e) => write!(f, "{e}"),
        }
    }
}

impl From<redis::RedisError> for RedisError {
    fn from(e: redis::RedisError) -> Self {
        Self::Redis(e)
    }
}

struct Inner {
    client: redis::Client,
    node: String,
    conn: tokio::sync::Mutex<Option<ConnectionManager>>,
    degraded: AtomicU64,
    last_warn: Mutex<Option<Instant>>,
    /// Timeouts in a row on the shared connection.
    timeouts: std::sync::atomic::AtomicU32,
    /// A change listener was started, and whether it is subscribed now.
    listener: std::sync::atomic::AtomicBool,
    subscribed: std::sync::atomic::AtomicBool,
}

/// A shared handle; clones share one connection.
#[derive(Clone)]
pub struct Redis {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Redis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The URL can carry a password.
        f.debug_struct("Redis")
            .field("node", &self.inner.node)
            .finish_non_exhaustive()
    }
}

impl Redis {
    /// Parses `url`; connects on first use, so an unreachable Redis at
    /// startup is degraded, not fatal. `node` names this process.
    pub fn connect(url: &str, node: &str) -> Result<Self, redis::RedisError> {
        let client = redis::Client::open(url)?;
        Ok(Self {
            inner: Arc::new(Inner {
                client,
                node: node.to_owned(),
                conn: tokio::sync::Mutex::new(None),
                degraded: AtomicU64::new(0),
                last_warn: Mutex::new(None),
                timeouts: Default::default(),
                listener: Default::default(),
                subscribed: Default::default(),
            }),
        })
    }

    pub fn node(&self) -> &str {
        &self.inner.node
    }

    pub fn client(&self) -> &redis::Client {
        &self.inner.client
    }

    /// Fallbacks so far.
    pub fn degraded_count(&self) -> u64 {
        self.inner.degraded.load(Ordering::Relaxed)
    }

    /// Records a fallback: counts it and warns (throttled).
    pub fn degraded(&self, what: &str, err: &RedisError) {
        self.inner.degraded.fetch_add(1, Ordering::Relaxed);
        let mut last = self.inner.last_warn.lock().expect("warn lock");
        if last.is_none_or(|t| t.elapsed() >= WARN_EVERY) {
            *last = Some(Instant::now());
            tracing::warn!(what, error = %err, "Redis unavailable; using per-node fallback");
        }
    }

    async fn conn(&self) -> Result<ConnectionManager, RedisError> {
        let mut slot = self.inner.conn.lock().await;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        let c = tokio::time::timeout(CONNECT, ConnectionManager::new(self.inner.client.clone()))
            .await
            .map_err(|_| RedisError::Timeout)??;
        *slot = Some(c.clone());
        Ok(c)
    }

    /// Runs `f` on the shared connection within `limit` (connecting
    /// included).
    pub async fn run<T, F, Fut>(&self, limit: Duration, f: F) -> Result<T, RedisError>
    where
        F: FnOnce(ConnectionManager) -> Fut,
        Fut: std::future::Future<Output = redis::RedisResult<T>>,
    {
        let work = async {
            let c = self.conn().await?;
            f(c).await.map_err(RedisError::from)
        };
        let r = tokio::time::timeout(limit, work)
            .await
            .unwrap_or(Err(RedisError::Timeout));
        match &r {
            // A flow that went silent (a failover, an idle-timeout drop)
            // never errors on its own: after a few timeouts in a row
            // (ours or the client's), start over on a new connection.
            Err(RedisError::Timeout) => self.timed_out(),
            Err(RedisError::Redis(e)) if e.is_timeout() || e.is_connection_dropped() => {
                self.timed_out()
            }
            _ => self.inner.timeouts.store(0, Ordering::Relaxed),
        }
        r
    }

    fn timed_out(&self) {
        if self.inner.timeouts.fetch_add(1, Ordering::Relaxed) + 1 >= RESET_AFTER {
            self.inner.timeouts.store(0, Ordering::Relaxed);
            if let Ok(mut slot) = self.inner.conn.try_lock() {
                *slot = None;
            }
        }
    }

    /// `run`, and on failure record the fallback and return `None`.
    pub async fn try_run<T, F, Fut>(&self, what: &str, limit: Duration, f: F) -> Option<T>
    where
        F: FnOnce(ConnectionManager) -> Fut,
        Fut: std::future::Future<Output = redis::RedisResult<T>>,
    {
        match self.run(limit, f).await {
            Ok(v) => Some(v),
            Err(e) => {
                self.degraded(what, &e);
                None
            }
        }
    }

    pub async fn health(&self) -> RedisHealth {
        let ping = self
            .try_run("ping", SLOW, |mut c| async move {
                redis::cmd("PING").query_async::<String>(&mut c).await
            })
            .await;
        let listening = !self.inner.listener.load(Ordering::Relaxed) || self.subscribed();
        if ping.is_some() && listening {
            RedisHealth::Ok
        } else {
            RedisHealth::Degraded
        }
    }
}

/// GCRA in one round trip, timed by Redis's own clock (nodes' clocks may
/// differ). ARGV: interval ms, burst. Returns -1 when allowed, else the ms
/// to wait.
const GCRA: &str = r"
local t = redis.call('TIME')
local now = tonumber(t[1]) * 1000 + math.floor(tonumber(t[2]) / 1000)
local interval = tonumber(ARGV[1])
local slack = interval * (tonumber(ARGV[2]) - 1)
local tat = tonumber(redis.call('GET', KEYS[1]) or now)
if tat < now then tat = now end
local ahead = tat - now
if ahead > slack then return ahead - slack end
local new = tat + interval
redis.call('SET', KEYS[1], new, 'PX', math.max(1, new - now))
return -1
";

/// A lease on one of `cap` slots: a sorted set scored by expiry, so a
/// crashed node's leases lapse. ARGV: cap, ttl ms, member. Returns 1 when
/// granted.
const LEASE: &str = r"
local t = redis.call('TIME')
local now = tonumber(t[1]) * 1000 + math.floor(tonumber(t[2]) / 1000)
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now)
if redis.call('ZCARD', KEYS[1]) >= tonumber(ARGV[1]) then return 0 end
local ttl = tonumber(ARGV[2])
redis.call('ZADD', KEYS[1], now + ttl, ARGV[3])
if redis.call('PTTL', KEYS[1]) < ttl then redis.call('PEXPIRE', KEYS[1], ttl) end
return 1
";

static GCRA_SCRIPT: std::sync::LazyLock<redis::Script> =
    std::sync::LazyLock::new(|| redis::Script::new(GCRA));
static LEASE_SCRIPT: std::sync::LazyLock<redis::Script> =
    std::sync::LazyLock::new(|| redis::Script::new(LEASE));

impl Redis {
    /// One GCRA step on `key`: `Ok(Ok(()))` allowed, `Ok(Err(wait))` not
    /// yet, `Err` Redis unavailable (the caller falls back).
    pub async fn gcra(
        &self,
        key: &str,
        interval: Duration,
        burst: u32,
    ) -> Result<Result<(), Duration>, RedisError> {
        let ms = interval.as_millis().max(1) as u64;
        let r: i64 = self
            .run(FAST, |mut c| async move {
                GCRA_SCRIPT
                    .key(key)
                    .arg(ms)
                    .arg(burst.max(1))
                    .invoke_async(&mut c)
                    .await
            })
            .await?;
        Ok(if r < 0 {
            Ok(())
        } else {
            Err(Duration::from_millis(r as u64))
        })
    }

    /// Takes one of `cap` slots on `key` for `ttl`; the member to release,
    /// or `None` when all are taken.
    pub async fn lease(
        &self,
        key: &str,
        cap: u32,
        ttl: Duration,
    ) -> Result<Option<String>, RedisError> {
        let member = format!("{}:{}", self.node(), uuid::Uuid::new_v4().simple());
        let ms = ttl.as_millis().max(1) as u64;
        // If the reply is late (we time out but Redis granted it) or the
        // request is cancelled, nobody would hold the lease: give it back.
        let mut pending = PendingLease {
            redis: Some(self.clone()),
            key: key.to_owned(),
            member: member.clone(),
        };
        let m = member.clone();
        let got: i64 = self
            .run(FAST, |mut c| async move {
                LEASE_SCRIPT
                    .key(key)
                    .arg(cap)
                    .arg(ms)
                    .arg(m)
                    .invoke_async(&mut c)
                    .await
            })
            .await?;
        pending.redis = None;
        Ok((got == 1).then_some(member))
    }

    /// Gives a lease back (best effort: it expires anyway).
    pub async fn release(&self, key: &str, member: &str) {
        let r = self
            .run(SLOW, |mut c| async move {
                redis::cmd("ZREM")
                    .arg(key)
                    .arg(member)
                    .query_async::<i64>(&mut c)
                    .await
            })
            .await;
        if let Err(e) = r {
            self.degraded("lease release", &e);
        }
    }
}

/// A lease request whose outcome nobody has taken yet; dropped armed, it
/// releases the member (a no-op if it was never added).
struct PendingLease {
    redis: Option<Redis>,
    key: String,
    member: String,
}

impl Drop for PendingLease {
    fn drop(&mut self) {
        let Some(r) = self.redis.take() else { return };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (key, member) = (
            std::mem::take(&mut self.key),
            std::mem::take(&mut self.member),
        );
        rt.spawn(async move { r.release(&key, &member).await });
    }
}

/// Pub/sub channel for "project X changed".
pub const CHANGES: &str = "forge:changes";

#[derive(serde::Serialize, serde::Deserialize)]
struct ChangeMsg {
    node: String,
    project: uuid::Uuid,
}

impl Redis {
    /// Tells the other nodes that `project` changed (in the background;
    /// a lost message is bounded by the snapshot re-check).
    pub fn publish_change(&self, project: uuid::Uuid) {
        let msg = serde_json::to_string(&ChangeMsg {
            node: self.node().to_owned(),
            project,
        })
        .expect("serializes");
        let r = self.clone();
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        rt.spawn(async move {
            let sent = r
                .run(SLOW, |mut c| async move {
                    redis::cmd("PUBLISH")
                        .arg(CHANGES)
                        .arg(msg)
                        .query_async::<i64>(&mut c)
                        .await
                })
                .await;
            if let Err(e) = sent {
                r.degraded("change publish", &e);
            }
        });
    }

    /// Calls `on_change` for every project another node says changed,
    /// until `stop`. Reconnects after errors, and after its heartbeat goes
    /// unanswered (a silent flow).
    pub fn listen_changes(
        &self,
        on_change: impl Fn(uuid::Uuid) + Send + Sync + 'static,
        stop: tokio_util::sync::CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        self.listen_changes_every(on_change, stop, HEARTBEAT)
    }

    /// [`listen_changes`](Self::listen_changes) with a heartbeat every
    /// `heartbeat`; three missed in a row mean resubscribing.
    pub fn listen_changes_every(
        &self,
        on_change: impl Fn(uuid::Uuid) + Send + Sync + 'static,
        stop: tokio_util::sync::CancellationToken,
        heartbeat: Duration,
    ) -> tokio::task::JoinHandle<()> {
        use futures_util::StreamExt;
        let r = self.clone();
        r.inner.listener.store(true, Ordering::Relaxed);
        let beat = format!("forge:hb:{}:{}", r.node(), uuid::Uuid::new_v4().simple());
        tokio::spawn(async move {
            loop {
                let sub = async {
                    let mut ps = tokio::time::timeout(SLOW, r.client().get_async_pubsub())
                        .await
                        .map_err(|_| RedisError::Timeout)??;
                    tokio::time::timeout(SLOW, ps.subscribe(&[CHANGES, beat.as_str()]))
                        .await
                        .map_err(|_| RedisError::Timeout)??;
                    Ok::<_, RedisError>(ps)
                };
                match sub.await {
                    Err(e) => r.degraded("change subscribe", &e),
                    Ok(ps) => {
                        r.inner.subscribed.store(true, Ordering::Relaxed);
                        let mut stream = ps.into_on_message();
                        let mut heard = Instant::now();
                        let mut tick = tokio::time::interval(heartbeat);
                        loop {
                            tokio::select! {
                                () = stop.cancelled() => {
                                    r.inner.subscribed.store(false, Ordering::Relaxed);
                                    return;
                                }
                                _ = tick.tick() => {
                                    if heard.elapsed() > heartbeat * 3 {
                                        r.degraded("change subscription", &RedisError::Timeout);
                                        break;
                                    }
                                    let (r2, ch) = (r.clone(), beat.clone());
                                    tokio::spawn(async move {
                                        let _ = r2
                                            .run(SLOW, |mut c| async move {
                                                redis::cmd("PUBLISH").arg(ch).arg("1").query_async::<i64>(&mut c).await
                                            })
                                            .await;
                                    });
                                }
                                m = stream.next() => match m {
                                    // Connection gone: resubscribe.
                                    None => break,
                                    Some(m) => {
                                        if m.get_channel_name() == beat {
                                            heard = Instant::now();
                                            continue;
                                        }
                                        let Ok(body) = m.get_payload::<String>() else { continue };
                                        match serde_json::from_str::<ChangeMsg>(&body) {
                                            Ok(c) if c.node != r.node() => on_change(c.project),
                                            Ok(_) => {}
                                            Err(e) => tracing::warn!(error = %e, "ignoring a malformed change message"),
                                        }
                                    }
                                },
                            }
                        }
                        r.inner.subscribed.store(false, Ordering::Relaxed);
                    }
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(heartbeat.min(Duration::from_secs(1))) => {}
                }
            }
        })
    }

    /// Whether the change listener is subscribed right now.
    pub fn subscribed(&self) -> bool {
        self.inner.subscribed.load(Ordering::Relaxed)
    }
}

impl Redis {
    pub async fn get(&self, key: &str) -> Result<Option<String>, RedisError> {
        self.run(SLOW, |mut c| async move {
            redis::cmd("GET").arg(key).query_async(&mut c).await
        })
        .await
    }

    pub async fn set_ex(&self, key: &str, value: &str, ttl: Duration) -> Result<(), RedisError> {
        self.run(SLOW, |mut c| async move {
            redis::cmd("SET")
                .arg(key)
                .arg(value)
                .arg("EX")
                .arg(ttl.as_secs().max(1))
                .query_async::<()>(&mut c)
                .await
        })
        .await
    }

    pub async fn del(&self, key: &str) -> Result<(), RedisError> {
        self.run(SLOW, |mut c| async move {
            redis::cmd("DEL").arg(key).query_async::<i64>(&mut c).await
        })
        .await
        .map(|_| ())
    }
}
