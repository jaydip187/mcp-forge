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
use forge_core::SecretResolver;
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
}

impl Workspace {
    /// The refusal for self-hosted-only operations in hosted mode.
    pub fn self_hosted_only(&self) -> Result<(), ApiError> {
        match self.mode {
            Mode::SelfHosted => Ok(()),
            Mode::Hosted => Err(ApiError::NotAvailableInHostedMode),
        }
    }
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
