//! An optional external authorization server (Phase 6b): MCP clients may
//! present a JWT the operator's own IdP issued. It must come from the
//! configured issuer, be meant for this MCP server (or the tenant's
//! origin), and name the tenant in a claim. The person becomes a member on
//! first use; their calls carry them upstream like any signed-in person.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use forge_core::{MemberRole, Tenant};
use forge_hosted::oidc::{verify_access_jwt, IdTokenError, Jwks};
use forge_mcp::KeyScope;
use forge_store::{StoreError, TenantStore};
use serde_json::Value;

use super::HostedState;

/// How long the key set is trusted before it is fetched again.
const KEYS_TTL: Duration = Duration::from_secs(600);
/// At most one extra fetch per this long for tokens signed with a key the
/// cached set doesn't have.
const UNKNOWN_KEY_REFETCH: Duration = Duration::from_secs(60);

/// The operator's settings (`MCP_FORGE_EXTERNAL_AS_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalAsConfig {
    pub issuer: String,
    pub jwks_url: String,
    pub tenant_claim: String,
    pub email_claim: String,
}

pub struct ExternalAs {
    pub cfg: ExternalAsConfig,
    http: reqwest::Client,
    keys: Mutex<Option<(Jwks, Instant)>>,
    last_refetch: Mutex<Option<Instant>>,
}

impl ExternalAs {
    pub fn new(cfg: ExternalAsConfig) -> Self {
        Self {
            cfg,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("static client config"),
            keys: Mutex::default(),
            last_refetch: Mutex::default(),
        }
    }

    async fn fetch(&self) -> Option<Jwks> {
        let got = async {
            self.http
                .get(&self.cfg.jwks_url)
                .send()
                .await?
                .error_for_status()?
                .json::<Jwks>()
                .await
        }
        .await;
        match got {
            Ok(k) => {
                *self.keys.lock().expect("keys poisoned") = Some((k.clone(), Instant::now()));
                Some(k)
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not fetch the external authorization server's keys");
                None
            }
        }
    }

    async fn keys(&self) -> Option<Jwks> {
        let cached = self.keys.lock().expect("keys poisoned").clone();
        match cached {
            Some((k, at)) if at.elapsed() < KEYS_TTL => Some(k),
            _ => self.fetch().await,
        }
    }

    /// The claims of a valid token for one of `audiences`.
    async fn verify(&self, token: &str, audiences: &[String]) -> Option<Value> {
        let now = chrono::Utc::now().timestamp();
        let keys = self.keys().await?;
        match verify_access_jwt(token, &keys, &self.cfg.issuer, audiences, now) {
            Ok(c) => Some(c),
            Err(IdTokenError::UnknownKey) => {
                // Maybe rotated: fetch again, but not on every bad token.
                {
                    let mut last = self.last_refetch.lock().expect("refetch poisoned");
                    if last.is_some_and(|t| t.elapsed() < UNKNOWN_KEY_REFETCH) {
                        return None;
                    }
                    *last = Some(Instant::now());
                }
                let keys = self.fetch().await?;
                verify_access_jwt(token, &keys, &self.cfg.issuer, audiences, now).ok()
            }
            Err(e) => {
                tracing::debug!(error = %e, "external token rejected");
                None
            }
        }
    }
}

/// Whether `token` looks like a JWT (three dot-separated parts).
pub fn looks_like_jwt(token: &str) -> bool {
    token.split('.').count() == 3
}

/// The project and person an external JWT grants on `project_slug` here,
/// or `None` (401) when it doesn't fit this tenant and server.
pub(crate) async fn scope(
    state: &HostedState,
    ext: &ExternalAs,
    tenant: &Tenant,
    origin: &str,
    project_slug: &str,
    ts: &TenantStore,
    token: &str,
) -> Result<Option<(uuid::Uuid, KeyScope)>, StoreError> {
    let audiences = [format!("{origin}/mcp/{project_slug}"), origin.to_owned()];
    let Some(c) = ext.verify(token, &audiences).await else {
        return Ok(None);
    };
    if c.get(&ext.cfg.tenant_claim).and_then(Value::as_str) != Some(tenant.slug.as_str()) {
        return Ok(None);
    }
    let project = match ts.get_project_by_slug(project_slug).await {
        Ok(p) => p,
        Err(StoreError::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let sub = c.get("sub").and_then(Value::as_str).unwrap_or_default();
    let email = c.get(&ext.cfg.email_claim).and_then(Value::as_str);
    let name = c.get("name").and_then(Value::as_str);
    let identity = state
        .store
        .operator()
        .upsert_identity(&ext.cfg.issuer, sub, email, name)
        .await?;
    // The operator's AS vouches for the email: a pending invite links up.
    let member = match ts
        .member_for_identity(&identity, Some(&ext.cfg.issuer), email)
        .await?
    {
        Some(m) => m,
        None => {
            ts.put_identity_member(&identity, MemberRole::Member, "external-as")
                .await?
        }
    };
    if !member.can_use(project.id) {
        return Ok(None);
    }
    Ok(Some((
        project.id,
        KeyScope {
            name: "external-as".into(),
            tools: None,
            person: Some(forge_mcp::Person {
                identity_id: identity.id,
                subject: super::mcp::upstream_subject(state, &identity.issuer, &identity.subject),
                email: identity.email.or(member.email),
                tenant_id: tenant.id.0,
                tenant: tenant.slug.clone(),
                project: project_slug.to_owned(),
            }),
        },
    )))
}
