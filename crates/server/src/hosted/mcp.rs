//! Hosted MCP endpoints: `{tenant}.{base}/mcp/{project}` and
//! `{base}/t/{tenant}/mcp/{project}`. Each request must carry an access key
//! of that tenant's project.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Request, State};
use axum::http::header::{AUTHORIZATION, HOST, WWW_AUTHENTICATE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use forge_core::{Tenant, TenantId, TenantStatus};
use forge_mcp::{ForgeMcp, KeyScope};
use forge_store::StoreError;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::resolve::{resolve_tenant, Resolved};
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
                let config = StreamableHttpServerConfig::default()
                    .with_cancellation_token(token.child_token())
                    .disable_allowed_hosts();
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

fn deny() -> Response {
    let mut r = error(StatusCode::UNAUTHORIZED, "unauthorized", BAD_KEY);
    r.headers_mut()
        .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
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
    match resolve(&state, &req) {
        Resolved::Subdomain(t) => serve(state, &t, &slug, req).await,
        _ => not_found(),
    }
}

/// `{base}/t/{tenant}/mcp/{project}`
pub async fn handle_path(
    State(state): State<HostedState>,
    Path((tenant, slug)): Path<(String, String)>,
    req: Request,
) -> Response {
    match resolve(&state, &req) {
        Resolved::Path(t) if t == tenant => serve(state, &t, &slug, req).await,
        _ => not_found(),
    }
}

fn resolve(state: &HostedState, req: &Request) -> Resolved {
    let host = req
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .or_else(|| req.uri().authority().map(|a| a.as_str()))
        .unwrap_or_default();
    resolve_tenant(host, req.uri().path(), &state.cfg.base_domain)
}

/// The tenant a request is for, or the response refusing it.
pub(crate) async fn active_tenant(state: &HostedState, slug: &str) -> Result<Tenant, Response> {
    match state.store.operator().tenant_by_slug(slug).await {
        Ok(t) if t.status == TenantStatus::Active => Ok(t),
        Ok(t) if t.status == TenantStatus::Suspended => Err(error(
            StatusCode::FORBIDDEN,
            "tenant_suspended",
            "this workspace is suspended",
        )),
        Ok(_) | Err(StoreError::NotFound(_)) => Err(not_found()),
        Err(e) => Err(internal(&e, "resolving tenant")),
    }
}

async fn serve(state: HostedState, tenant_slug: &str, slug: &str, mut req: Request) -> Response {
    let tenant = match active_tenant(&state, tenant_slug).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let secret = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let key = match state.store.operator().resolve_api_key(&secret).await {
        Ok(Some((t, k))) if t == tenant.id && !k.expired(chrono::Utc::now()) => k,
        Ok(_) => return deny(),
        Err(e) => return internal(&e, "looking up access key"),
    };
    let project = match state
        .store
        .tenant(tenant.id)
        .get_project_by_slug(slug)
        .await
    {
        Ok(p) if p.id == key.project_id => p,
        Ok(_) | Err(StoreError::NotFound(_)) => return deny(),
        Err(e) => return internal(&e, "resolving MCP project"),
    };
    // After the key: requests that can't authenticate don't spend the
    // tenant's budget.
    if let Err(wait) = state.limits.check_request(
        tenant.id,
        tenant.updated_at,
        &tenant.policy.limits,
        std::time::Instant::now(),
    ) {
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
    req.extensions_mut().insert(KeyScope {
        name: key.name,
        tools: key.tools,
    });
    let service = state.mcp.get_or_create(&state, tenant.id, project.id);
    service.handle(req).await.map(axum::body::Body::new)
}
