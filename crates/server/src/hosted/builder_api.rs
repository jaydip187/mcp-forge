//! `/operator/v1/tenants/{tenant}/api/...`: the self-hosted builder API
//! (`/api/...`, same sub-paths) for any tenant, for operators.
//!
//! Every request needs an operator identity: reads of the call log need
//! `calls:read`, of the project audit `audit:read`, other reads
//! `tenants:read`, and every write `projects:write`. A suspended or
//! deleting tenant can be read but not changed.
//! Features that read the server itself or act as a person of
//! the tenant are refused with 404 `not_available_in_hosted_mode`.

use std::sync::Arc;

use axum::extract::{FromRequest, FromRequestParts, MatchedPath, RawPathParams, Request, State};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Extension, Json, Router};
use forge_core::{SecretResolver, TenantStatus};
use forge_exec_http::egress::EgressPolicy;
use serde_json::{json, Value};
use uuid::Uuid;

use super::managed_projects;
use super::operator_api::{tenant, OpError, Operator};
use super::{error, HostedState};
use crate::api::{ApiError, ApiJson};
use crate::workspace::{Actor, Mode, Workspace};

/// The scope that lets a token change a tenant's projects.
const WRITE_SCOPE: &str = "projects:write";

/// What [`guard`] established for the handlers.
#[derive(Clone)]
struct Builder {
    tenant: forge_core::Tenant,
    actor: Actor,
    can_write: bool,
}

/// The builder routes for one tenant, behind the operator guard.
pub fn router(state: &HostedState) -> Router<HostedState> {
    let refused = || any(|| async { ApiError::NotAvailableInHostedMode });
    crate::api::router()
        .merge(crate::import::router())
        .merge(crate::reimport::router())
        .merge(crate::calls::router())
        .route("/info", get(info))
        // Self-hosted access keys, connected apps and upstream OAuth: the
        // tenant's own keys and people are managed elsewhere.
        .route("/projects/{project_id}/api-keys", refused())
        .route("/projects/{project_id}/api-keys/{*rest}", refused())
        .route("/projects/{project_id}/connected-apps", refused())
        .route("/projects/{project_id}/connected-apps/{*rest}", refused())
        .route("/projects/{project_id}/oauth", refused())
        .route(
            "/projects/{project_id}/auth-configs/{auth_id}/oauth",
            refused(),
        )
        .route(
            "/projects/{project_id}/auth-configs/{auth_id}/oauth/{*rest}",
            refused(),
        )
        // A route, not a fallback, so unknown paths also pass the guard.
        .route(
            "/{*rest}",
            any(|| async { ApiError::Store(forge_store::StoreError::NotFound("route")) }),
        )
        .layer(axum::middleware::from_fn_with_state(state.clone(), guard))
}

/// The scope a request needs, from its method and route template.
fn scope_for(method: &Method, route: Option<&str>) -> &'static str {
    if method != Method::GET && method != Method::HEAD {
        return WRITE_SCOPE;
    }
    let route = route.unwrap_or_default();
    if route.contains("/projects/{project_id}/calls") {
        "calls:read"
    } else if route.ends_with("/projects/{project_id}/audit") {
        "audit:read"
    } else {
        "tenants:read"
    }
}

/// Operator authentication, the route's scope, the tenant from the path and
/// its status.
async fn guard(State(s): State<HostedState>, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    let op = match Operator::from_request_parts(&mut parts, &s).await {
        Ok(op) => op,
        Err(e) => return e.into_response(),
    };
    let route = parts.extensions.get::<MatchedPath>().map(|m| m.as_str());
    if let Err(e) = op.need(scope_for(&parts.method, route)) {
        return e.into_response();
    }
    let key = RawPathParams::from_request_parts(&mut parts, &s)
        .await
        .ok()
        .and_then(|p| {
            p.iter()
                .find(|(k, _)| *k == "tenant")
                .map(|(_, v)| v.to_owned())
        });
    let Some(key) = key else {
        return OpError::Store(forge_store::StoreError::NotFound("tenant")).into_response();
    };
    let t = match tenant(&s, &key).await {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    let reading = parts.method == Method::GET || parts.method == Method::HEAD;
    if !reading && t.status != TenantStatus::Active {
        return error(
            StatusCode::CONFLICT,
            "tenant_not_active",
            "this workspace is suspended or being deleted; its projects can't be changed",
        );
    }
    let linked = match linked_project(&s, &t, &mut parts).await {
        Ok(found) => found,
        Err(e) => return e.into_response(),
    };
    if let Some((project, source, route)) = linked {
        let ts = s.store.tenant(t.id);
        if let Err(e) = managed_projects::check_edit(&parts.method, &route) {
            return e.into_response();
        }
        if !reading && managed_projects::is_reset(&route) {
            if let Err(e) = managed_projects::need_override(&op) {
                return e.into_response();
            }
            return match reset_linked(&s, &ts, project, Request::from_parts(parts, body)).await {
                Ok(tool) => Json(tool).into_response(),
                Err(r) => r,
            };
        }
        if reading && route.ends_with("/projects/{project_id}") {
            match managed_projects::metadata(&s, &ts, project, source).await {
                Ok(v) => parts.extensions.insert(crate::api::Linked(v)),
                Err(e) => return e.into_response(),
            };
        }
    }
    let can_write =
        t.status == TenantStatus::Active && op.scope_list().iter().any(|sc| sc == WRITE_SCOPE);
    parts.extensions.insert(crate::api::UnderTenantParam);
    parts.extensions.insert(Builder {
        tenant: t,
        actor: Actor::Operator {
            id: op.id,
            name: op.name,
        },
        can_write,
    });
    next.run(Request::from_parts(parts, body)).await
}

/// The linked project a request names: its id, its source's and the route.
async fn linked_project(
    s: &HostedState,
    t: &forge_core::Tenant,
    parts: &mut Parts,
) -> Result<Option<(Uuid, Uuid, String)>, OpError> {
    let Some(route) = parts.extensions.get::<MatchedPath>().cloned() else {
        return Ok(None);
    };
    let Some(project) = path_uuid(s, parts, "project_id").await else {
        return Ok(None);
    };
    let source = s.store.tenant(t.id).managed_source(project).await?;
    Ok(source.map(|source| (project, source, route.as_str().to_owned())))
}

async fn path_uuid(s: &HostedState, parts: &mut Parts, name: &str) -> Option<Uuid> {
    let params = RawPathParams::from_request_parts(parts, s).await.ok()?;
    let found = params.iter().find(|(k, _)| *k == name)?.1.parse().ok();
    found
}

// The error is the finished answer, sent as it is.
#[allow(clippy::result_large_err)]
async fn reset_linked(
    s: &HostedState,
    ts: &forge_store::TenantStore,
    project: Uuid,
    req: Request,
) -> Result<forge_core::ToolDef, Response> {
    let (mut parts, body) = req.into_parts();
    let tool = path_uuid(s, &mut parts, "tool_id")
        .await
        .ok_or_else(|| OpError::BadRequest("the tool id isn't valid".into()).into_response())?;
    let ApiJson(body) = ApiJson::from_request(Request::from_parts(parts, body), s)
        .await
        .map_err(IntoResponse::into_response)?;
    managed_projects::reset(s, ts, project, tool, body)
        .await
        .map_err(IntoResponse::into_response)
}

impl FromRequestParts<HostedState> for Workspace {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &HostedState) -> Result<Self, ApiError> {
        // Only the guard sets this; without it, refuse.
        let b = parts
            .extensions
            .get::<Builder>()
            .cloned()
            .ok_or(ApiError::Forbidden)?;
        let secrets: Arc<dyn SecretResolver> = s.secrets.clone();
        Ok(Self {
            store: s.store.tenant(b.tenant.id),
            // The hosted executors: private addresses and file databases
            // refused, sealed secrets, the tenant gate.
            exec: s.exec.clone(),
            changes: s.changes.clone(),
            secrets,
            egress: EgressPolicy {
                block_private: true,
            },
            actor: b.actor,
            can_write: b.can_write,
            mode: Mode::Hosted,
            anthropic_url: String::new(),
            policy: Some(b.tenant.policy),
        })
    }
}

/// The hosted counterpart of `/api/info`: nothing about the server's files.
async fn info(State(s): State<HostedState>, Extension(b): Extension<Builder>) -> Json<Value> {
    // What an upstream needs to verify the tenant's identity assertions;
    // sample tokens come from the tenant portal's Verify page.
    let issuer = s.signer.issuer();
    let identity = json!({
        "issuer": issuer,
        "jwks_url": format!("{issuer}/.well-known/jwks.json"),
        "claims": super::identity::claims_json(),
        "verify_url": format!("{}/#/verify", super::tenant_origin(&s.cfg, &b.tenant)),
    });
    let operator = match &b.actor {
        Actor::Operator { id, name } => {
            let mut value = json!(id);
            value["name"] = json!(name);
            value
        }
        _ => Value::Null,
    };
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "mode": "hosted",
        "auth_required": true,
        "client_id_documents": s.client_docs.is_some(),
        "tenant": { "id": b.tenant.id, "slug": b.tenant.slug, "status": b.tenant.status },
        "operator": operator,
        "can_write": b.can_write,
        "identity": identity,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_follow_method_and_route() {
        let r = |p: &str| format!("/operator/v1/tenants/{{tenant}}/api{p}");
        let cases = [
            (Method::GET, r("/projects/{project_id}/calls"), "calls:read"),
            (
                Method::GET,
                r("/projects/{project_id}/calls/summary"),
                "calls:read",
            ),
            (
                Method::GET,
                r("/projects/{project_id}/calls/{call_id}"),
                "calls:read",
            ),
            (Method::GET, r("/projects/{project_id}/audit"), "audit:read"),
            (
                Method::GET,
                r("/projects/{project_id}/tools"),
                "tenants:read",
            ),
            (Method::HEAD, r("/projects"), "tenants:read"),
            (Method::POST, r("/projects/{project_id}/tools"), WRITE_SCOPE),
            (
                Method::DELETE,
                r("/projects/{project_id}/audit"),
                WRITE_SCOPE,
            ),
        ];
        for (m, route, want) in cases {
            assert_eq!(scope_for(&m, Some(&route)), want, "{m} {route}");
        }
        assert_eq!(scope_for(&Method::GET, None), "tenants:read");
        assert_eq!(scope_for(&Method::PUT, None), WRITE_SCOPE);
    }
}
