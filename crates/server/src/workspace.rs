//! The request context every project handler takes: which tenant's data it
//! works on, the executors and change bus to use, who is asking and whether
//! they may write.
//!
//! Self-hosted builds it from [`AppState`] after `security::guard` has
//! already checked sign-in, CSRF and project access; this extractor only
//! reads what the guard established. Hosted mode adds its own extractor for
//! its state, so the same project routers mount under both.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use forge_core::{
    AuthConfigInput, DbConnectionInput, ProjectSettings, SecretResolver, TenantPolicy, ToolInput,
    ValidationErrors,
};
use forge_exec_http::egress::EgressPolicy;
use forge_mcp::{ChangeBus, Executors};
use forge_store::{Access, TenantStore};
use uuid::Uuid;

use crate::api::ApiError;
use crate::login::CurrentUser;
use crate::permissions::{self, Need};
use crate::AppState;

/// Which deployment the request is served by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    SelfHosted,
    Hosted,
}

/// Who is asking, for audit and the test console's caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// A signed-in self-hosted user: id and username.
    User(Uuid, String),
    /// A hosted operator token.
    Operator { token_id: Uuid, name: String },
    /// No user: the admin token was used, or sign-in is off.
    Anonymous,
}

impl Actor {
    /// The name shown as the caller of a test-console run.
    pub fn name(&self) -> Option<String> {
        match self {
            Actor::User(_, name) | Actor::Operator { name, .. } => Some(name.clone()),
            Actor::Anonymous => None,
        }
    }
}

/// One request's view of one tenant.
#[derive(Clone)]
pub struct Workspace {
    pub store: TenantStore,
    pub exec: Executors,
    pub changes: ChangeBus,
    pub secrets: Arc<dyn SecretResolver>,
    pub egress: EgressPolicy,
    pub actor: Actor,
    pub can_write: bool,
    pub mode: Mode,
    /// Base URL of the Anthropic API for "Improve with Claude" (self-hosted
    /// only; hosted refuses it).
    pub anthropic_url: String,
    /// The tenant's policy, which every write must pass (hosted only;
    /// `None` self-hosted, where nothing extra is checked).
    pub policy: Option<TenantPolicy>,
}

/// Something about to be saved, for [`Workspace::check_write`].
#[derive(Clone, Copy)]
pub enum Write<'a> {
    Tool(&'a ToolInput),
    AuthConfig(&'a AuthConfigInput),
    Connection(&'a DbConnectionInput),
    Settings(&'a ProjectSettings),
    /// A project update: its current slug and the one asked for.
    ProjectSlug {
        current: &'a str,
        new: Option<&'a str>,
    },
}

/// Where a write's problems are reported.
enum At<'a> {
    /// Under this prefix (`operations[0]` → `operations[0].kind.base_url`).
    Under(&'a str),
    /// All on this one field.
    On(&'a str),
}

impl Workspace {
    /// The refusal for self-hosted-only operations in hosted mode.
    pub fn self_hosted_only(&self) -> Result<(), ApiError> {
        match self.mode {
            Mode::SelfHosted => Ok(()),
            Mode::Hosted => Err(ApiError::NotAvailableInHostedMode),
        }
    }

    /// Checks `w` against the tenant's policy before it is saved; 422 on
    /// the offending field. Nothing is checked self-hosted.
    pub fn check_write(&self, w: Write<'_>) -> Result<(), ApiError> {
        self.check(At::Under(""), w)
    }

    /// [`Self::check_write`] for an item of a request, with fields under `at`.
    pub fn check_write_at(&self, at: &str, w: Write<'_>) -> Result<(), ApiError> {
        self.check(At::Under(at), w)
    }

    /// [`Self::check_write`] with every problem reported on `field`.
    pub fn check_write_on(&self, field: &str, w: Write<'_>) -> Result<(), ApiError> {
        self.check(At::On(field), w)
    }

    /// A bundle about to be imported, checked the way operator imports are
    /// (`forge_hosted::policy::check_bundle`): secret references become
    /// `sealed:` ones and tools whose secret isn't set are imported
    /// disabled. Nothing is checked self-hosted.
    pub async fn check_bundle(&self, bundle: &mut crate::bundle::Bundle) -> Result<(), ApiError> {
        let Some(policy) = self.policy.as_ref().filter(|_| self.mode == Mode::Hosted) else {
            return Ok(());
        };
        bundle_problems(&self.store, policy, bundle).await
    }

    /// A URL the server is about to fetch for the builder (a spec URL or a
    /// GraphQL endpoint to introspect): with a tenant egress allowlist, its
    /// host must be on it; 422 on `field`. Upstream calls outside a tool
    /// run don't get the per-call allowlist, so it's checked here.
    pub fn check_fetch_url(&self, field: &str, url: &str) -> Result<(), ApiError> {
        let Some(policy) = self.policy.as_ref().filter(|_| self.mode == Mode::Hosted) else {
            return Ok(());
        };
        if policy.egress.mode != forge_core::EgressMode::Allowlist {
            return Ok(());
        }
        let host = reqwest::Url::parse(url).ok().and_then(|u| {
            u.host_str().map(|h| {
                h.trim_start_matches('[')
                    .trim_end_matches(']')
                    .trim_end_matches('.')
                    .to_ascii_lowercase()
            })
        });
        let message = match host {
            Some(h) if policy.egress.allows(&h) => return Ok(()),
            Some(h) => format!("{h} isn't on this workspace's egress allowlist"),
            None => "isn't a valid URL".into(),
        };
        Err(ApiError::Store(
            ValidationErrors::single(field, message).into(),
        ))
    }

    fn check(&self, at: At<'_>, w: Write<'_>) -> Result<(), ApiError> {
        if self.mode != Mode::Hosted {
            return Ok(());
        }
        let (prefix, on) = match at {
            At::Under(p) => (p, None),
            At::On(f) => ("", Some(f)),
        };
        let mut errs = ValidationErrors::default();
        for (path, message) in self.problems(prefix, w) {
            let field = on.map(str::to_owned).unwrap_or(path);
            if !errs
                .errors
                .iter()
                .any(|e| e.field == field && e.message == message)
            {
                errs.push(field, message);
            }
        }
        errs.into_result().map_err(|e| ApiError::Store(e.into()))
    }

    /// `(field, message)` for each way `w` breaks hosted rules.
    fn problems(&self, at: &str, w: Write<'_>) -> Vec<(String, String)> {
        let field = |f: &str| {
            if at.is_empty() {
                f.to_owned()
            } else {
                format!("{at}.{f}")
            }
        };
        if let Write::ProjectSlug { current, new } = w {
            // Live MCP URLs carry the slug.
            return match new {
                Some(n) if n != current => vec![(
                    field("slug"),
                    "a project's slug can't be changed in hosted mode; its MCP URLs use it"
                        .to_owned(),
                )],
                _ => vec![],
            };
        }
        let Some(policy) = &self.policy else {
            return vec![];
        };
        policy_problems(policy, at, w)
            .into_iter()
            .map(|e| (e.path, e.message))
            .collect()
    }
}

#[cfg(feature = "hosted")]
fn policy_problems(
    policy: &TenantPolicy,
    at: &str,
    w: Write<'_>,
) -> Vec<forge_hosted::policy::PolicyError> {
    use forge_hosted::policy as p;
    let path = |f: &str| {
        if at.is_empty() {
            f.to_owned()
        } else {
            format!("{at}.{f}")
        }
    };
    match w {
        Write::Tool(t) => p::check_tool(t, policy, at),
        Write::AuthConfig(a) => {
            let mut e: Vec<_> = p::check_sealed(a.secret_ref.as_str(), &path("secret_ref"))
                .into_iter()
                .collect();
            e.extend(p::check_auth_config(a, policy, at));
            e
        }
        Write::Connection(c) => {
            let mut e: Vec<_> = p::check_sealed(c.dsn_ref.as_str(), &path("dsn_ref"))
                .into_iter()
                .collect();
            e.extend(p::check_connection(c, policy, at));
            e
        }
        Write::Settings(s) => s
            .anthropic_key_ref
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .and_then(|r| p::check_sealed(r, &path("anthropic_key_ref")))
            .into_iter()
            .collect(),
        Write::ProjectSlug { .. } => vec![],
    }
}

#[cfg(feature = "hosted")]
async fn bundle_problems(
    store: &TenantStore,
    policy: &TenantPolicy,
    bundle: &mut crate::bundle::Bundle,
) -> Result<(), ApiError> {
    let set: std::collections::BTreeSet<String> = store
        .list_secrets()
        .await?
        .into_iter()
        .map(|x| x.name)
        .collect();
    forge_hosted::policy::check_bundle(
        &mut bundle.auth_configs,
        &mut bundle.db_connections,
        &mut bundle.tools,
        policy,
        &set,
    )
    .map(drop)
    .map_err(|errs| {
        let mut v = ValidationErrors::default();
        for e in errs {
            v.push(e.path, e.message);
        }
        ApiError::Store(v.into())
    })
}

#[cfg(not(feature = "hosted"))]
async fn bundle_problems(
    _: &TenantStore,
    _: &TenantPolicy,
    _: &mut crate::bundle::Bundle,
) -> Result<(), ApiError> {
    Ok(())
}

/// Self-hosted builds have no tenant policy.
#[cfg(not(feature = "hosted"))]
fn policy_problems(_: &TenantPolicy, _: &str, _: Write<'_>) -> Vec<NoProblem> {
    vec![]
}

#[cfg(not(feature = "hosted"))]
struct NoProblem {
    path: String,
    message: String,
}

impl FromRequestParts<AppState> for Workspace {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, ApiError> {
        let user = parts.extensions.get::<CurrentUser>().cloned();
        let can_write = can_write(s, user.as_ref(), parts).await?;
        Ok(Self {
            store: s.store.local(),
            exec: s.exec.clone(),
            changes: s.changes.clone(),
            secrets: s.secrets.clone(),
            egress: s.egress,
            actor: match user {
                Some(u) => Actor::User(u.user.id, u.user.username),
                None => Actor::Anonymous,
            },
            can_write,
            mode: Mode::SelfHosted,
            anthropic_url: s.anthropic_url.clone(),
            policy: None,
        })
    }
}

/// Whether the caller may write here. The guard has already refused what
/// the caller may not do; this only answers the question for reads.
async fn can_write(
    s: &AppState,
    user: Option<&CurrentUser>,
    parts: &Parts,
) -> Result<bool, ApiError> {
    if permissions::is_admin(user) {
        return Ok(true);
    }
    let path = parts.uri.path();
    match permissions::need(&parts.method, path.strip_prefix("/api").unwrap_or(path)) {
        // Passed the guard, so the member has write on the project.
        Need::Write(_) => Ok(true),
        Need::Read(pid) => {
            Ok(permissions::access(&s.store, user, pid).await? == Some(Access::Write))
        }
        Need::SignedIn | Need::Admin => Ok(false),
    }
}
