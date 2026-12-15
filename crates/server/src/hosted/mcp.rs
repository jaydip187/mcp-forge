//! Hosted MCP endpoints: `{tenant}.{base}/mcp/{project}` and
//! `{base}/t/{tenant}/mcp/{project}`. Each request must carry an access key
//! of that tenant's project.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Request, State};
use axum::http::header::{AUTHORIZATION, HOST, WWW_AUTHENTICATE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use forge_core::{Identity, Member, Tenant, TenantId, TenantStatus, TokenKind};
use forge_mcp::{ForgeMcp, KeyScope, Person, PersonKind};
use forge_store::{KeyOwner, StoreError};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::resolve::Resolved;
use super::{error, HostedState};

type Service = StreamableHttpService<ForgeMcp, LocalSessionManager>;

/// The same answer for every key problem, so it can't be used to probe
/// which keys, tenants or projects exist.
pub const BAD_KEY: &str = "invalid or missing access key";

/// One MCP service per (tenant, project), and a token per tenant that ends
/// its live sessions.
#[derive(Default)]
pub struct HostedMcp {
    services: Mutex<HashMap<(TenantId, Uuid), Service>>,
    tenants: Mutex<HashMap<TenantId, CancellationToken>>,
}

impl HostedMcp {
    fn tenant_token(&self, state: &HostedState, tenant: TenantId) -> CancellationToken {
        self.tenants
            .lock()
            .expect("tenant tokens poisoned")
            .entry(tenant)
            .or_insert_with(|| state.shutdown.child_token())
            .clone()
    }

    fn get_or_create(&self, state: &HostedState, tenant: TenantId, project_id: Uuid) -> Service {
        let token = self.tenant_token(state, tenant);
        let mut map = self.services.lock().expect("mcp service map poisoned");
        map.entry((tenant, project_id))
            .or_insert_with(|| {
                let (store, exec, changes) = (
                    state.store.tenant(tenant),
                    state.exec.clone(),
                    state.changes.clone(),
                );
                // Hosts are checked by the tenant resolver, not rmcp.
                let mut config = StreamableHttpServerConfig::default()
                    .with_cancellation_token(token.child_token())
                    .disable_allowed_hosts();
                // Legacy sessions survive this node: any node can restore them.
                if let Some(r) = &state.redis {
                    config.session_store = Some(Arc::new(super::sessions::RedisSessionStore::new(
                        r.clone(),
                        tenant,
                        project_id,
                    )));
                }
                StreamableHttpService::new(
                    move || {
                        Ok(ForgeMcp::new(
                            store.clone(),
                            project_id,
                            exec.clone(),
                            changes.clone(),
                        ))
                    },
                    Arc::new(LocalSessionManager::default()),
                    config,
                )
            })
            .clone()
    }

    /// Ends the tenant's live MCP sessions (on suspend or delete). New
    /// requests are refused by the status check.
    pub fn close_tenant(&self, tenant: TenantId) {
        if let Some(t) = self
            .tenants
            .lock()
            .expect("tenant tokens poisoned")
            .remove(&tenant)
        {
            t.cancel();
        }
        self.services
            .lock()
            .expect("mcp service map poisoned")
            .retain(|(t, _), _| *t != tenant);
    }
}

/// 401 naming where a client finds out how to sign in (RFC 9728).
fn deny(metadata: &str) -> Response {
    let mut r = error(StatusCode::UNAUTHORIZED, "unauthorized", BAD_KEY);
    let challenge = format!("Bearer resource_metadata=\"{metadata}\"");
    r.headers_mut().insert(
        WWW_AUTHENTICATE,
        HeaderValue::from_str(&challenge).unwrap_or(HeaderValue::from_static("Bearer")),
    );
    r
}

fn internal(e: &StoreError, what: &str) -> Response {
    tracing::error!(error = %e, "{what}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "internal error; see server logs",
    )
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}

/// `{tenant}.{base}/mcp/{project}`
pub async fn handle_subdomain(
    State(state): State<HostedState>,
    Path(slug): Path<String>,
    req: Request,
) -> Response {
    let hp = host_path(&req);
    match resolve(&state, hp).await {
        Resolved::Subdomain(t) => serve(state, &t, &slug, super::Via::Subdomain, req).await,
        Resolved::Custom { slug: t, domain } => {
            serve(state, &t, &slug, super::Via::Custom(domain), req).await
        }
        // `{base}/mcp/{project}` of an upgraded self-hosted install: its
        // default tenant, so clients configured before the upgrade work.
        Resolved::Base => match state.cfg.default_tenant.clone() {
            Some(t) => serve(state, &t, &slug, super::Via::Path, req).await,
            None => not_found(),
        },
        _ => not_found(),
    }
}

/// `{base}/t/{tenant}/mcp/{project}`
pub async fn handle_path(
    State(state): State<HostedState>,
    Path((tenant, slug)): Path<(String, String)>,
    req: Request,
) -> Response {
    let hp = host_path(&req);
    match resolve(&state, hp).await {
        Resolved::Path(t) if t == tenant => serve(state, &t, &slug, super::Via::Path, req).await,
        _ => not_found(),
    }
}

/// The request's host and path, owned (the request isn't `Sync`, so it
/// can't be held across the lookup).
fn host_path(req: &Request) -> (String, String) {
    let host = req
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .or_else(|| req.uri().authority().map(|a| a.as_str()))
        .unwrap_or_default()
        .to_owned();
    (host, req.uri().path().to_owned())
}

async fn resolve(state: &HostedState, (host, path): (String, String)) -> Resolved {
    super::resolve::resolve_host(state, &host, &path).await
}

/// The tenant a request is for, or the response refusing it.
pub(crate) async fn active_tenant(
    state: &HostedState,
    slug: &str,
) -> Result<Tenant, Box<Response>> {
    active_tenant_on(state, slug, false).await
}

/// Like [`active_tenant`]; with `on_subdomain`, a tenant whose subdomain is
/// switched off is refused exactly like one that doesn't exist.
pub(crate) async fn active_tenant_on(
    state: &HostedState,
    slug: &str,
    on_subdomain: bool,
) -> Result<Tenant, Box<Response>> {
    match state.store.operator().tenant_by_slug(slug).await {
        Ok(t) if on_subdomain && !t.subdomain_enabled => Err(Box::new(not_found())),
        Ok(t) if t.status == TenantStatus::Active => Ok(t),
        Ok(t) if t.status == TenantStatus::Suspended => Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "tenant_suspended",
            "this workspace is suspended",
        ))),
        Ok(_) | Err(StoreError::NotFound(_)) => Err(Box::new(not_found())),
        Err(e) => Err(Box::new(internal(&e, "resolving tenant"))),
    }
}

async fn serve(
    state: HostedState,
    tenant_slug: &str,
    slug: &str,
    via: super::Via,
    req: Request,
) -> Response {
    use tracing::Instrument as _;
    let span = tracing::info_span!(
        "mcp.request",
        "tenant.slug" = %tenant_slug,
        "project.slug" = %slug,
        "http.method" = %req.method(),
    );
    serve_traced(state, tenant_slug, slug, via, req)
        .instrument(span)
        .await
}

async fn serve_traced(
    state: HostedState,
    tenant_slug: &str,
    slug: &str,
    via: super::Via,
    mut req: Request,
) -> Response {
    forge_core::metrics::MCP_REQUESTS.inc(&[req.method().as_str()]);
    let tenant = match active_tenant_on(&state, tenant_slug, via == super::Via::Subdomain).await {
        Ok(t) => t,
        Err(r) => return *r,
    };
    let origin = via.origin(&state.cfg, &tenant.slug);
    let metadata = format!("{origin}/.well-known/oauth-protected-resource/mcp/{slug}");
    let secret = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let ts = state.store.tenant(tenant.id);
    let external = state
        .external_as
        .as_ref()
        .filter(|_| super::external_as::looks_like_jwt(&secret));
    // An access key, recorded as used only once it is accepted.
    let mut used_key = None;
    // Each method must be allowed by the operator's ceiling and the
    // tenant's choice; a refusal looks exactly like a wrong secret.
    let scope = if let Some(ext) = external {
        // Checked before the token is accepted: accepting it records the
        // person as a member.
        match method_on(&ts, &tenant, TokenKind::ExternalJwt).await {
            Ok(true) => {}
            Ok(false) => return deny(&metadata),
            Err(e) => return internal(&e, "reading the sign-in methods"),
        }
        match super::external_as::scope(&state, ext, &tenant, &origin, slug, &ts, &secret).await {
            Ok(Some(s)) => s,
            Ok(None) => return deny(&metadata),
            Err(e) => return internal(&e, "accepting an external token"),
        }
    } else if secret.starts_with(forge_store::ACCESS_PREFIX) {
        let s = match oauth_scope(&state, &tenant, slug, &ts, &secret).await {
            Ok(Some(s)) => s,
            Ok(None) => return deny(&metadata),
            Err(e) => return internal(&e, "looking up OAuth token"),
        };
        match method_on(&ts, &tenant, TokenKind::OAuth).await {
            Ok(true) => s,
            Ok(false) => return deny(&metadata),
            Err(e) => return internal(&e, "reading the sign-in methods"),
        }
    } else {
        let key = match state.store.operator().resolve_api_key(&secret).await {
            Ok(Some((t, k))) if t == tenant.id && !k.expired(chrono::Utc::now()) => k,
            Ok(_) => return deny(&metadata),
            Err(e) => return internal(&e, "looking up access key"),
        };
        match method_on(&ts, &tenant, TokenKind::ApiKey).await {
            Ok(true) => {}
            Ok(false) => return deny(&metadata),
            Err(e) => return internal(&e, "reading the sign-in methods"),
        }
        used_key = Some(key.clone());
        match key_scope(&state, &tenant, slug, &ts, key).await {
            Ok(Some(s)) => s,
            Ok(None) => return deny(&metadata),
            Err(e) => return internal(&e, "checking the access key's owner"),
        }
    };
    let project = match ts.get_project_by_slug(slug).await {
        Ok(p) if p.id == scope.0 => p,
        Ok(_) | Err(StoreError::NotFound(_)) => return deny(&metadata),
        Err(e) => return internal(&e, "resolving MCP project"),
    };
    if let Some(k) = &used_key {
        if let Err(e) = state.store.operator().touch_api_key(k).await {
            return internal(&e, "recording an access key's use");
        }
    }
    // After the key: requests that can't authenticate don't spend the
    // tenant's budget.
    if let Err(wait) = state
        .limits
        .check_request_shared(tenant.id, tenant.updated_at, &tenant.policy.limits)
        .await
    {
        forge_core::metrics::RATE_LIMITED.inc(&["request"]);
        let mut r = error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            super::limits::rate_limited_text(wait),
        );
        r.headers_mut().insert(
            axum::http::header::RETRY_AFTER,
            HeaderValue::from(super::limits::retry_secs(wait)),
        );
        return r;
    }
    req.extensions_mut().insert(scope.1);
    let service = state.mcp.get_or_create(&state, tenant.id, project.id);
    service.handle(req).await.map(axum::body::Body::new)
}

/// The project and scope an OAuth access token grants in this tenant: the
/// grant must exist here and its person must still be a member who may
/// use that project.
async fn oauth_scope(
    state: &HostedState,
    tenant: &Tenant,
    project_slug: &str,
    ts: &forge_store::TenantStore,
    token: &str,
) -> Result<Option<(uuid::Uuid, KeyScope)>, StoreError> {
    let Some(g) = ts.find_oauth_access(token).await? else {
        return Ok(None);
    };
    let Some(subject) = g.subject else {
        return Ok(None);
    };
    match ts.member_by_identity(subject).await? {
        Some(m) if m.can_use(g.project_id) => Ok(Some((
            g.project_id,
            KeyScope {
                name: format!("oauth:{}", g.client_name),
                tools: None,
                person: Some(member_person(state, tenant, project_slug, &m, subject).await?),
            },
        ))),
        _ => Ok(None),
    }
}

/// Whether the operator's ceiling and the tenant's choice both allow `kind`.
async fn method_on(
    ts: &forge_store::TenantStore,
    tenant: &Tenant,
    kind: TokenKind,
) -> Result<bool, StoreError> {
    let choice = ts.inbound_choice().await?;
    Ok(forge_core::method_allowed(
        &tenant.policy.inbound,
        &choice,
        kind,
    ))
}

/// The scope an access key grants, or `None` when its owner is gone or may
/// no longer use the key's project. A user's key acts as that user; a
/// member's key as that member's identity (none until they sign in, like
/// keys without an owner).
async fn key_scope(
    state: &HostedState,
    tenant: &Tenant,
    project_slug: &str,
    ts: &forge_store::TenantStore,
    k: forge_store::ApiKey,
) -> Result<Option<(Uuid, KeyScope)>, StoreError> {
    let person = match k.owner {
        None => None,
        Some(KeyOwner::User(id)) => match ts.get_user(id).await {
            Ok(u)
                if u.projects
                    .as_ref()
                    .is_none_or(|p| p.contains(&k.project_id)) =>
            {
                Some(Person::key_user(
                    u.id,
                    u.login,
                    tenant.id.0,
                    tenant.slug.clone(),
                    project_slug.to_owned(),
                ))
            }
            Ok(_) | Err(StoreError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        },
        Some(KeyOwner::Member(id)) => match ts.get_member(id).await {
            Ok(m) if m.can_use(k.project_id) => match m.identity_id {
                Some(identity) => {
                    Some(member_person(state, tenant, project_slug, &m, identity).await?)
                }
                None => None,
            },
            Ok(_) | Err(StoreError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        },
    };
    Ok(Some((
        k.project_id,
        KeyScope {
            name: k.name,
            tools: k.tools,
            person,
        },
    )))
}

/// The person a member with `identity` acts as.
async fn member_person(
    state: &HostedState,
    tenant: &Tenant,
    project_slug: &str,
    m: &Member,
    identity: Uuid,
) -> Result<Person, StoreError> {
    let identity = state.store.operator().get_identity(identity).await?;
    Ok(identity_person(
        state,
        tenant,
        project_slug,
        identity,
        m.email.clone(),
    ))
}

/// The person a signed-in `identity` acts as; `member_email` when the
/// identity has none.
pub(crate) fn identity_person(
    state: &HostedState,
    tenant: &Tenant,
    project_slug: &str,
    identity: Identity,
    member_email: Option<String>,
) -> Person {
    Person {
        kind: PersonKind::Identity(identity.id),
        subject: upstream_subject(state, &identity.issuer, &identity.subject),
        email: identity.email.or(member_email),
        tenant_id: tenant.id.0,
        tenant: tenant.slug.clone(),
        project: project_slug.to_owned(),
    }
}

/// The subject named to upstreams (assertions, token exchange). Only people
/// from the operator's own IdP keep the bare `sub`; anyone else (embed
/// sign-ins, whose subject a tenant chooses) is `{issuer}|{sub}`, so they
/// can never pass for someone at the real IdP.
pub(crate) fn upstream_subject(state: &HostedState, issuer: &str, subject: &str) -> String {
    let trusted = state.oidc.as_ref().is_some_and(|o| o.issuer == issuer)
        || state
            .external_as
            .as_ref()
            .is_some_and(|e| e.cfg.issuer == issuer);
    if trusted {
        subject.to_owned()
    } else {
        format!("{issuer}|{subject}")
    }
}
