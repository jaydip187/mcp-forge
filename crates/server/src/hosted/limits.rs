//! Each tenant's limits applied to its MCP requests and tool calls.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use forge_core::{Limits, Lru, TenantId, ToolDef};
use forge_exec_http::CallLimits;
use forge_hosted::limits::TenantLimits;
use forge_mcp::{CallGate, CallPermit, GateFuture, Refusal};
use forge_store::Store;
use uuid::Uuid;

/// Whole seconds to wait, at least one.
pub fn retry_secs(d: Duration) -> u64 {
    d.as_millis().div_ceil(1000).max(1) as u64
}

pub fn rate_limited_text(wait: Duration) -> String {
    format!(
        "Rate limit for this workspace reached; retry in {} s",
        retry_secs(wait)
    )
}

pub const TOO_MANY_RUNNING: &str =
    "Too many tool calls are running for this workspace; retry shortly";

/// A project's tenant and that tenant's limits as last read.
#[derive(Clone)]
struct Seen {
    tenant: TenantId,
    limits: Limits,
    egress: forge_core::EgressRule,
    rights: forge_core::Capabilities,
}

/// Admits tool calls by their tenant's limits.
pub struct HostedGate {
    store: Store,
    limits: Arc<TenantLimits>,
    /// Project → its tenant and that tenant's last seen limits.
    projects: Mutex<Lru<Uuid, Seen>>,
}

impl HostedGate {
    pub fn new(store: Store, limits: Arc<TenantLimits>) -> Self {
        Self {
            store,
            limits,
            projects: Mutex::new(Lru::new(forge_hosted::limits::MAX_TRACKED_TENANTS)),
        }
    }

    async fn admit(&self, project_id: Uuid) -> Result<CallPermit, Refusal> {
        let internal = || Refusal {
            text: "internal error; see server logs".to_owned(),
            retry_after: None,
        };
        let op = self.store.operator();
        let known = self
            .projects
            .lock()
            .expect("gate cache poisoned")
            .get(&project_id)
            .map(|s| s.tenant);
        let tenant_id = match known {
            Some(t) => t,
            None => op.project_tenant(project_id).await.map_err(|e| {
                tracing::error!(error = %e, "resolving a project's tenant");
                internal()
            })?,
        };
        // Read fresh: a policy change applies to the next call.
        let t = op.get_tenant(tenant_id).await.map_err(|e| {
            tracing::error!(error = %e, "reading tenant limits");
            internal()
        })?;
        let l = t.policy.limits;
        self.projects.lock().expect("gate cache poisoned").insert(
            project_id,
            Seen {
                tenant: t.id,
                limits: l,
                egress: t.policy.egress.clone(),
                rights: t.policy.capabilities.clone(),
            },
        );
        self.limits
            .check_tool_call_shared(t.id, t.updated_at, &l)
            .await
            .map_err(|wait| {
                forge_core::metrics::RATE_LIMITED.inc(&["tool_call"]);
                Refusal {
                    text: rate_limited_text(wait),
                    retry_after: Some(wait),
                }
            })?;
        let slot = self
            .limits
            .slot_shared(t.id, t.updated_at, &l)
            .await
            .ok_or_else(|| {
                forge_core::metrics::RATE_LIMITED.inc(&["concurrency"]);
                Refusal {
                    text: TOO_MANY_RUNNING.to_owned(),
                    // Slots free as calls finish; try again shortly.
                    retry_after: Some(Duration::from_secs(1)),
                }
            })?;
        Ok(CallPermit::holding(slot))
    }
}

impl CallGate for HostedGate {
    fn enter<'a>(&'a self, project_id: Uuid, _tool: &'a ToolDef) -> GateFuture<'a> {
        Box::pin(self.admit(project_id))
    }

    fn clamp(&self, project_id: Uuid) -> Option<CallLimits> {
        self.projects
            .lock()
            .expect("gate cache poisoned")
            .get(&project_id)
            .map(|s| CallLimits {
                max_timeout_ms: s.limits.max_timeout_ms,
                max_response_bytes: s.limits.max_response_bytes as usize,
                allowed_hosts: Some(s.egress.clone()),
                rights: s.rights.clone(),
            })
    }
}

/// At most `max` events per key in each fixed `window`, counted in this
/// process (operator-issued reset links per tenant, password sign-ins).
pub struct WindowLimit<K = TenantId> {
    max: u32,
    window: Duration,
    counts: Mutex<std::collections::HashMap<K, (std::time::Instant, u32)>>,
}

impl<K: Eq + std::hash::Hash> WindowLimit<K> {
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max,
            window,
            counts: Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Counts one event for `key`; `Err(wait)` when its window is full.
    pub fn take(&self, key: K) -> Result<(), Duration> {
        let now = std::time::Instant::now();
        let mut m = self.counts.lock().expect("window limit poisoned");
        if m.len() > forge_hosted::limits::MAX_TRACKED_TENANTS {
            m.retain(|_, (start, _)| now.duration_since(*start) < self.window);
        }
        let e = m.entry(key).or_insert((now, 0));
        if now.duration_since(e.0) >= self.window {
            *e = (now, 0);
        }
        if e.1 >= self.max {
            return Err(self.window - now.duration_since(e.0));
        }
        e.1 += 1;
        Ok(())
    }
}

/// Password sign-in attempts allowed per client address, and per login,
/// in each minute.
pub const SIGN_IN_PER_MINUTE: u32 = 10;

/// Password sign-in attempts, counted per client address and per login
/// (in this process).
pub struct SignInLimits {
    per_ip: WindowLimit<std::net::IpAddr>,
    per_login: WindowLimit<(TenantId, String)>,
}

impl Default for SignInLimits {
    fn default() -> Self {
        let minute = Duration::from_secs(60);
        Self {
            per_ip: WindowLimit::new(SIGN_IN_PER_MINUTE, minute),
            per_login: WindowLimit::new(SIGN_IN_PER_MINUTE, minute),
        }
    }
}

impl SignInLimits {
    /// Counts one attempt from `ip` for `login` at `tenant`; `Err(wait)`
    /// when either is over its limit.
    pub fn take(
        &self,
        ip: std::net::IpAddr,
        tenant: TenantId,
        login: &str,
    ) -> Result<(), Duration> {
        self.per_ip.take(ip)?;
        // Logins are at most 254 characters; longer input is cut so it
        // can't grow the table.
        let key: String = login.trim().to_lowercase().chars().take(256).collect();
        self.per_login.take((tenant, key))
    }
}
