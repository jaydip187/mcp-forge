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

/// Who sets and manages a secret a project uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretOwner {
    #[default]
    Tenant,
    Operator,
}

impl SecretOwner {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tenant => "tenant",
            Self::Operator => "operator",
        }
    }
}

impl FromStr for SecretOwner {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "tenant" => Ok(Self::Tenant),
            "operator" => Ok(Self::Operator),
            other => Err(format!("unknown secret owner {other:?}")),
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
    #[serde(skip_serializing_if = "OAuthPolicy::is_default")]
    pub oauth: OAuthPolicy,
    pub inbound: InboundPolicy,
}

/// Which sign-in methods a tenant allows at all (the operator's ceiling).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InboundPolicy {
    pub oauth: bool,
    pub external_jwt: bool,
    pub api_key: bool,
    /// Longest lifetime, in days, a new API key may be given.
    pub key_max_days: Option<u32>,
}

impl Default for InboundPolicy {
    fn default() -> Self {
        Self {
            oauth: true,
            external_jwt: true,
            api_key: false,
            key_max_days: None,
        }
    }
}

/// The methods a tenant admin switched on, within the ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InboundChoice {
    pub oauth: bool,
    pub external_jwt: bool,
    pub api_key: bool,
}

impl Default for InboundChoice {
    fn default() -> Self {
        Self {
            oauth: true,
            external_jwt: true,
            api_key: false,
        }
    }
}

impl InboundChoice {
    pub fn all_on() -> Self {
        Self {
            oauth: true,
            external_jwt: true,
            api_key: true,
        }
    }
}

/// How a request proved who it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    OAuth,
    ExternalJwt,
    ApiKey,
}

/// A method works only when the operator ceiling and the tenant choice agree.
pub fn method_allowed(p: &InboundPolicy, c: &InboundChoice, k: TokenKind) -> bool {
    match k {
        TokenKind::OAuth => p.oauth && c.oauth,
        TokenKind::ExternalJwt => p.external_jwt && c.external_jwt,
        TokenKind::ApiKey => p.api_key && c.api_key,
    }
}

/// How MCP clients may sign in to a tenant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuthPolicy {
    /// Hosts clients may register redirect URIs on (https only); `None`
    /// allows any redirect URI the OAuth rules allow.
    pub redirect_hosts: Option<Vec<String>>,
}

impl OAuthPolicy {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

impl TenantPolicy {
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if let Err(e) = self.limits.validate() {
            errs.errors.extend(e.errors);
        }
        if let Some(d) = self.inbound.key_max_days {
            if !(1..=3650).contains(&d) {
                errs.push("inbound.key_max_days", "must be between 1 and 3650");
            }
        }
        errs.into_result()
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
    /// Tenant admins may build their own HTTP, GraphQL and chain tools (and
    /// auth configs) from the portal, within the egress policy.
    pub http_tools: bool,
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

/// Names a new tenant may not take, because they would shadow platform paths.
const RESERVED_SLUGS: [&str; 10] = [
    "admin", "api", "auth", "console", "mcp", "oauth", "operator", "static", "t", "www",
];

/// Creation-time slug rule: `validate_tenant_slug` plus the reserved names.
/// Existing tenants keep resolving under `validate_tenant_slug`.
pub fn validate_new_tenant_slug(slug: &str) -> Result<(), ValidationErrors> {
    validate_tenant_slug(slug)?;
    if RESERVED_SLUGS.contains(&slug) {
        return Err(ValidationErrors::single("slug", "is a reserved name"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/hosted.rs"]
mod tests;

/// How a template's new versions reach its instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rollout {
    /// The operator updates each instance.
    #[default]
    Manual,
    /// Publishing updates every instance in the background.
    Auto,
    /// Publishing updates the template's stage (canary tenants and a share
    /// of the rest) first; everyone else once the version is promoted.
    Staged,
}

/// Who gets a staged template's new version before it is promoted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    /// Tenant slugs updated first.
    #[serde(default)]
    pub canaries: Vec<String>,
    /// Share of the other tenants (0 to 100), picked by a stable hash.
    #[serde(default)]
    pub percent: u8,
}

impl Stage {
    pub fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if self.percent > 100 {
            errs.push("stage.percent", "must be 0 to 100");
        }
        for (i, c) in self.canaries.iter().enumerate() {
            if validate_tenant_slug(c).is_err() {
                errs.push(format!("stage.canaries[{i}]"), "isn't a workspace slug");
            }
        }
        errs.into_result()
    }
}

impl Rollout {
    pub fn as_str(self) -> &'static str {
        match self {
            Rollout::Manual => "manual",
            Rollout::Auto => "auto",
            Rollout::Staged => "staged",
        }
    }
}

impl FromStr for Rollout {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "manual" => Ok(Rollout::Manual),
            "auto" => Ok(Rollout::Auto),
            "staged" => Ok(Rollout::Staged),
            other => Err(format!("unknown rollout `{other}`")),
        }
    }
}

/// An operator template (hosted mode).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Template {
    pub id: uuid::Uuid,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub rollout: Rollout,
    /// With `staged` rollout.
    pub stage: Option<Stage>,
    /// The newest version a staged rollout has been promoted to everyone.
    pub promoted_version: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionStatus {
    Draft,
    Published,
}

/// One numbered version of a template; `document` is left out of listings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TemplateVersion {
    pub template_id: uuid::Uuid,
    pub version: i32,
    pub status: VersionStatus,
    pub label: Option<String>,
    pub changelog: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    pub created_at: DateTime<Utc>,
    pub published_at: Option<DateTime<Utc>>,
}

/// A tenant project made from a template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Instance {
    pub id: uuid::Uuid,
    pub tenant_id: TenantId,
    pub project_id: uuid::Uuid,
    pub template_id: uuid::Uuid,
    pub version: i32,
    pub variables: std::collections::BTreeMap<String, String>,
    /// `None` follows the template's setting.
    pub rollout: Option<Rollout>,
    pub keep_removed: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One attempt to move an instance to a version.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceUpdate {
    pub id: uuid::Uuid,
    pub instance_id: uuid::Uuid,
    pub from_version: Option<i32>,
    pub to_version: i32,
    pub ok: bool,
    pub report: serde_json::Value,
    pub by: String,
    pub at: DateTime<Utc>,
}

/// A person, as an identity provider (or the operator's app, issuer
/// `embed`) knows them. Global: one identity can belong to several tenants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Identity {
    pub id: uuid::Uuid,
    pub issuer: String,
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
}

/// What a tenant member may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    /// Every project of the tenant.
    Admin,
    /// The projects the membership lists (all when it lists none).
    Member,
}

impl MemberRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }
}

impl FromStr for MemberRole {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "admin" => Ok(Self::Admin),
            "member" => Ok(Self::Member),
            other => Err(format!("unknown member role {other:?}")),
        }
    }
}

/// A person's membership in a tenant. Provisioned by email or IdP subject;
/// `identity_id` is set once that person signs in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Member {
    pub id: uuid::Uuid,
    pub tenant_id: TenantId,
    pub identity_id: Option<uuid::Uuid>,
    pub email: Option<String>,
    pub subject: Option<String>,
    pub role: MemberRole,
    /// For `member`: the projects they may connect apps to (`None` = all).
    pub projects: Option<Vec<uuid::Uuid>>,
    pub created_at: DateTime<Utc>,
    /// The email given when an administrator with a password was invited.
    /// Nobody signs in with it, and upstreams never see it.
    pub contact_email: Option<String>,
}

impl Member {
    /// Whether this member may approve apps for `project`.
    pub fn can_use(&self, project: uuid::Uuid) -> bool {
        match (self.role, &self.projects) {
            (MemberRole::Admin, _) | (MemberRole::Member, None) => true,
            (MemberRole::Member, Some(p)) => p.contains(&project),
        }
    }
}

/// One entry in the operator's admin audit log.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AdminAuditEntry {
    pub id: uuid::Uuid,
    pub at: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub tenant_id: Option<TenantId>,
    pub target: Option<String>,
    pub details: serde_json::Value,
}

/// Most custom domains one tenant may add.
pub const MAX_TENANT_DOMAINS: usize = 5;

/// A custom domain as stored (lower case, no trailing dot), or why it can't
/// be one: a public host name with at least two labels, not an IP address
/// and not the base domain or a name under it.
pub fn normalize_custom_domain(raw: &str, base_domain: &str) -> Result<String, ValidationErrors> {
    let bad = |m: &str| Err(ValidationErrors::single("domain", m));
    let d = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if d.len() < 4 || d.len() > 253 {
        return bad("must be 4 to 253 characters");
    }
    let labels: Vec<&str> = d.split('.').collect();
    if labels.len() < 2 {
        return bad("must be a full host name such as mcp.example.com");
    }
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if !labels.iter().all(|l| label_ok(l)) {
        return bad("must be a host name: letters, digits and dashes in dot-separated labels");
    }
    if labels
        .last()
        .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
    {
        return bad("must be a host name, not an IP address");
    }
    let base = base_domain.trim_end_matches('.').to_ascii_lowercase();
    if d == base || d.ends_with(&format!(".{base}")) {
        return bad("can't be under this service's own address");
    }
    Ok(d)
}

/// A product name, trimmed: 1 to 60 characters.
pub(crate) fn product_name(name: &str, errs: &mut ValidationErrors) -> String {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 60 {
        errs.push("product_name", "must be 1 to 60 characters");
    }
    n.to_owned()
}

/// A `#rrggbb` colour, lower-cased.
pub(crate) fn hex_color(field: &str, color: &str, errs: &mut ValidationErrors) -> String {
    let ok = color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|ch| ch.is_ascii_hexdigit());
    if !ok {
        errs.push(field, "must be a colour like #3b4cca");
    }
    color.to_ascii_lowercase()
}

/// Largest logo a tenant may upload.
pub const MAX_LOGO_BYTES: usize = 256 * 1024;

/// A tenant's look on the portal and the sign-in and consent pages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Branding {
    /// Shown instead of the workspace name; at most 60 characters.
    pub product_name: Option<String>,
    /// `#rrggbb`.
    pub primary_color: Option<String>,
    /// `#rrggbb`.
    pub accent_color: Option<String>,
    /// Drops the "Powered by mcp-forge" line. Operator-only.
    pub hide_powered_by: bool,
}

impl Branding {
    /// Checks the settings and lower-cases the colours.
    pub fn normalized(mut self) -> Result<Self, ValidationErrors> {
        let mut errs = ValidationErrors::default();
        if let Some(n) = &mut self.product_name {
            *n = product_name(n, &mut errs);
        }
        for (field, c) in [
            ("primary_color", &mut self.primary_color),
            ("accent_color", &mut self.accent_color),
        ] {
            if let Some(v) = c {
                *v = hex_color(field, v, &mut errs);
            }
        }
        errs.into_result().map(|()| self)
    }
}

/// The logo's content type from its first bytes: PNG or WebP only (never
/// SVG, which can carry script).
pub fn logo_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}
