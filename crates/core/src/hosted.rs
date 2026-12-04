//! Hosted mode: tenants and what each may do (policy, limits).

use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::project::is_valid_slug;
use crate::{TenantId, ValidationErrors};

/// Upstream response size a tenant can be allowed at most.
pub const MAX_TENANT_RESPONSE_BYTES: u32 = 5 * 1024 * 1024;

/// A hosted customer: owns projects, secrets and access keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tenant {
    pub id: TenantId,
    pub slug: String,
    pub name: String,
    pub status: TenantStatus,
    /// The operator's own id for this customer.
    pub external_ref: Option<String>,
    pub policy: TenantPolicy,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub suspended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantStatus {
    Active,
    /// MCP requests get 403 `tenant_suspended`; data and keys are kept.
    Suspended,
    /// Waiting to be purged after the grace period.
    Deleting,
}

impl TenantStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Deleting => "deleting",
        }
    }
}

impl FromStr for TenantStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "active" => Ok(Self::Active),
            "suspended" => Ok(Self::Suspended),
            "deleting" => Ok(Self::Deleting),
            other => Err(format!("unknown tenant status {other:?}")),
        }
    }
}

/// What a tenant may do. Everything optional is off by default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TenantPolicy {
    pub egress: EgressRule,
    pub capabilities: Capabilities,
    pub limits: Limits,
}

impl TenantPolicy {
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        self.limits.validate()
    }
}

/// Where tenant tools may connect. Private ranges are always blocked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EgressRule {
    pub mode: EgressMode,
    /// For `allowlist`: host names, `*.example.com` for any subdomain.
    pub hosts: Vec<String>,
}

impl EgressRule {
    /// Whether a tool may call `host` (lower-case, no port).
    pub fn allows(&self, host: &str) -> bool {
        match self.mode {
            EgressMode::Public => true,
            EgressMode::Allowlist => self.hosts.iter().any(|h| {
                let h = h.to_ascii_lowercase();
                match h.strip_prefix("*.") {
                    Some(base) => {
                        host.len() > base.len() + 1 && host.ends_with(&format!(".{base}"))
                    }
                    None => host == h,
                }
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressMode {
    /// Any public host.
    #[default]
    Public,
    /// Only the listed hosts.
    Allowlist,
}

/// Optional features, all off for a new tenant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    /// Database connections (network drivers only; never SQLite/DuckDB).
    pub db_connections: bool,
    /// `curated_write` access mode on connections (`full_access` never).
    pub curated_write: bool,
    /// The agent-written SQL exploration tool.
    pub run_sql: bool,
}

/// Per-tenant ceilings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_timeout_ms: u32,
    pub max_response_bytes: u32,
    pub requests_per_sec: u32,
    pub burst: u32,
    pub concurrent_calls: u32,
    pub tool_calls_per_min: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_timeout_ms: 30_000,
            max_response_bytes: MAX_TENANT_RESPONSE_BYTES,
            requests_per_sec: 20,
            burst: 40,
            concurrent_calls: 20,
            tool_calls_per_min: 600,
        }
    }
}

impl Limits {
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errs = ValidationErrors::default();
        for (f, v) in [
            ("max_timeout_ms", self.max_timeout_ms),
            ("max_response_bytes", self.max_response_bytes),
            ("requests_per_sec", self.requests_per_sec),
            ("burst", self.burst),
            ("concurrent_calls", self.concurrent_calls),
            ("tool_calls_per_min", self.tool_calls_per_min),
        ] {
            if v == 0 {
                errs.push(format!("limits.{f}"), "must be at least 1");
            }
        }
        if self.max_response_bytes > MAX_TENANT_RESPONSE_BYTES {
            errs.push(
                "limits.max_response_bytes",
                format!("must be at most {MAX_TENANT_RESPONSE_BYTES}"),
            );
        }
        errs.into_result()
    }
}

/// Tenant slugs follow project slug rules; they become a host label.
pub fn validate_tenant_slug(slug: &str) -> Result<(), ValidationErrors> {
    if is_valid_slug(slug) {
        Ok(())
    } else {
        Err(ValidationErrors::single(
            "slug",
            "must be lowercase letters and digits separated by single dashes, at most 64 characters",
        ))
    }
}

#[cfg(test)]
#[path = "../tests/unit/hosted.rs"]
mod tests;
