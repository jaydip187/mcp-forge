//! Portal Connections: each member connects their own upstream accounts
//! for authorization-code auth configs (Phase 6a). Tokens are kept per
//! person ([`forge_hosted::tokens::PersonTokens`]).
//!
//! `POST …/connections/{auth}/start` stores a single-use pending value
//! (identity, auth config, PKCE verifier, redirect URI; 10 minutes) whose
//! id is the OAuth `state`; the provider sends the browser back to
//! `{site}/portal/oauth/callback`, which needs the same person signed in.

use axum::extract::{Query, RawPathParams, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use forge_core::{AuthConfig, AuthKind, Project};
use forge_exec_http::oauth::{authorize_url, pkce_pair};
use forge_store::{OAuthToken, StoreError, TenantStore};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::portal_api::{Portal, PortalResult};
use super::signin::{signed_in, Site};
use super::HostedState;
use crate::oauth::problem;

const PENDING_KIND: &str = "upstream_oauth";
const FLOW_MINUTES: i64 = 10;
const CALLBACK: &str = "/portal/oauth/callback";

pub fn router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api");
        r = r
            .route(&format!("{p}/connections"), get(list))
            .route(&format!("{p}/connections/{{auth}}/start"), post(start))
            .route(&format!("{p}/connections/{{auth}}"), delete(disconnect))
            .route(&format!("{prefix}{CALLBACK}"), get(callback));
    }
    r
}

/// Authorization-code configs in projects this person may use.
async fn reachable(p: &Portal, ts: &TenantStore) -> PortalResult<Vec<(Project, AuthConfig)>> {
    let mut out = Vec::new();
    for proj in ts.list_projects().await? {
        if !p.who.member.can_use(proj.id) {
            continue;
        }
        for a in ts.list_auth_configs(proj.id).await? {
            if matches!(a.kind, AuthKind::OAuth2AuthorizationCode { .. }) {
                out.push((proj.clone(), a));
            }
        }
    }
    Ok(out)
}

async fn config(p: &Portal, ts: &TenantStore, auth: Uuid) -> PortalResult<(Project, AuthConfig)> {
    reachable(p, ts)
        .await?
        .into_iter()
        .find(|(_, a)| a.id == auth)
        .ok_or_else(|| StoreError::NotFound("auth config").into())
}

async fn list(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Vec<Value>>> {
    let ts = p.store(&s);
    let mut out = Vec::new();
    for (proj, a) in reachable(&p, &ts).await? {
        let mine = ts.person_token(a.id, p.who.identity.id).await?;
        let scopes = match &a.kind {
            AuthKind::OAuth2AuthorizationCode { scopes, .. } => scopes.clone(),
            _ => vec![],
        };
        out.push(json!({
            "id": a.id,
            "name": a.name,
            "project": proj.slug,
            "project_name": proj.name,
            "scopes": scopes,
            "connected": mine.is_some(),
            "connected_at": mine.as_ref().map(|t| t.connected_at),
            "expires_at": mine.as_ref().and_then(|t| t.expires_at),
        }));
    }
    Ok(Json(out))
}

/// `{auth}` by name: on the base domain the path also holds the tenant.
fn auth_id(params: &RawPathParams) -> PortalResult<Uuid> {
    params
        .iter()
        .find(|(k, _)| *k == "auth")
        .and_then(|(_, v)| v.parse().ok())
        .ok_or_else(|| StoreError::NotFound("auth config").into())
}

async fn start(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<Json<Value>> {
    p.write()?;
    let ts = p.store(&s);
    let (proj, cfg) = config(&p, &ts, auth_id(&params)?).await?;
    let redirect = format!("{}{CALLBACK}", p.site.origin(&s));
    let (verifier, challenge) = pkce_pair();
    let state = ts
        .put_pending(
            PENDING_KIND,
            &json!({
                "identity": p.who.identity.id,
                "project": proj.id,
                "auth": cfg.id,
                "verifier": verifier,
                "redirect_uri": redirect,
            }),
            chrono::Duration::minutes(FLOW_MINUTES),
        )
        .await?;
    let url = authorize_url(&cfg, &redirect, &state, &challenge)
        .map_err(|e| super::operator_api::OpError::BadRequest(e.to_string()))?;
    Ok(Json(
        json!({ "authorize_url": url.as_str(), "redirect_uri": redirect }),
    ))
}

async fn disconnect(
    State(s): State<HostedState>,
    p: Portal,
    params: RawPathParams,
) -> PortalResult<StatusCode> {
    p.write()?;
    let ts = p.store(&s);
    let (_, cfg) = config(&p, &ts, auth_id(&params)?).await?;
    let me = p.who.identity.id;
    s.exec.tokens.delete(&ts, cfg.id, Some(me)).await?;
    s.exec.http.tokens().forget_person(cfg.id, me);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

fn internal(e: impl std::fmt::Display, back: &str) -> Response {
    tracing::error!(error = %e, "upstream OAuth callback");
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal error; see the server log.",
        back,
    )
}

async fn callback(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let back = format!("{}/#/connections", site.prefix());
    let Some(who) = signed_in(&s, &site, &headers).await else {
        return problem(
            StatusCode::UNAUTHORIZED,
            "Sign in to this workspace first, then start again from Connections.",
            &back,
        );
    };
    let ts = s.store.tenant(site.tenant.id);
    let gone = || {
        problem(
            StatusCode::BAD_REQUEST,
            "This sign-in link is unknown, already used or older than 10 minutes. Start again from Connections.",
            &back,
        )
    };
    let Some(state) = q.state.as_deref().filter(|v| !v.is_empty()) else {
        return gone();
    };
    // Checked before it's taken, so another person's browser can't use
    // up someone's flow.
    let data = match ts.peek_pending(PENDING_KIND, state).await {
        Ok(Some(d)) => d,
        Ok(None) => return gone(),
        Err(e) => return internal(e, &back),
    };
    let field = |k: &str| data[k].as_str().unwrap_or_default().to_owned();
    if field("identity") != who.identity.id.to_string() {
        return problem(
            StatusCode::FORBIDDEN,
            "This connection was started by someone else. Start your own from Connections.",
            &back,
        );
    }
    let data = match ts.take_pending(PENDING_KIND, state).await {
        Ok(Some(d)) => d,
        Ok(None) => return gone(),
        Err(e) => return internal(e, &back),
    };
    let field = |k: &str| data[k].as_str().unwrap_or_default().to_owned();
    if let Some(err) = q.error {
        let detail = q
            .error_description
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        return problem(
            StatusCode::BAD_REQUEST,
            &format!("The provider didn't grant access: {err}{detail}."),
            &back,
        );
    }
    let Some(code) = q.code.filter(|c| !c.is_empty()) else {
        return problem(StatusCode::BAD_REQUEST, "The provider sent no code.", &back);
    };
    let (Ok(project), Ok(auth)) = (
        field("project").parse::<Uuid>(),
        field("auth").parse::<Uuid>(),
    ) else {
        return internal("malformed pending connection", &back);
    };
    let cfg = match ts.get_auth_config(project, auth).await {
        Ok(c) => c,
        Err(StoreError::NotFound(_)) => {
            return problem(
                StatusCode::NOT_FOUND,
                "The auth config was deleted meanwhile.",
                &back,
            )
        }
        Err(e) => return internal(e, &back),
    };
    // Reach may have changed since the flow started.
    if !who.member.can_use(project) {
        return problem(
            StatusCode::FORBIDDEN,
            "You no longer have access to this MCP server.",
            &back,
        );
    }
    let tokens = match s
        .exec
        .http
        .exchange_code(&cfg, &code, &field("verifier"), &field("redirect_uri"))
        .await
    {
        Ok(t) => t,
        Err(e) => return problem(StatusCode::BAD_GATEWAY, &e.to_string(), &back),
    };
    let token = OAuthToken {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_at: tokens.expires_at,
        scope: tokens.scope,
        connected_at: Utc::now(),
        connected_by: who.identity.email.clone(),
    };
    let me = who.identity.id;
    if let Err(e) = s.exec.tokens.put(&ts, cfg.id, Some(me), &token).await {
        return internal(e, &back);
    }
    s.exec.http.tokens().forget_person(cfg.id, me);
    if let Err(e) = s
        .store
        .operator()
        .record_audit(
            &format!("person:{me}"),
            "portal connect upstream account",
            Some(site.tenant.id),
            Some(&cfg.id.to_string()),
            &json!({ "auth_config": cfg.name }),
        )
        .await
    {
        tracing::error!(error = %e, "could not record an admin audit entry");
    }
    tracing::info!(auth = %cfg.name, refresh = token.refresh_token.is_some(), "upstream account connected");
    (StatusCode::SEE_OTHER, [(LOCATION, back)]).into_response()
}
