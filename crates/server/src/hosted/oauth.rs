//! Each tenant's own OAuth 2.1 authorization server for its `/mcp`
//! endpoints (MCP authorization spec): issuer = the tenant's site,
//! clients registered per tenant, sign-in through [`super::signin`],
//! consent on a server-rendered page, grants bound to the person who
//! approved them. The protocol checks are shared with self-hosted mode
//! ([`crate::oauth_core`]); pending requests and codes live in Postgres.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration as StdDuration, Instant};

use axum::extract::{ConnectInfo, Form, Path, Query, RawPathParams, State};
use axum::http::header::{LOCATION, RETRY_AFTER};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Duration;
use forge_core::Tenant;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::branding::look;
use super::signin::{signed_in, Site};
use super::{error, pages, path_origin, HostedState};
use crate::oauth_core::{
    self, escape, problem_page, redirect_error, redirect_host, redirect_with, AuthorizeQuery,
    IssuedCode, TokenForm,
};
use crate::security::constant_time_eq;

/// Registrations allowed per client IP per minute, and per tenant per hour.
const REGISTER_PER_IP: (u32, StdDuration) = (10, StdDuration::from_secs(60));
const REGISTER_PER_TENANT: (u32, StdDuration) = (100, StdDuration::from_secs(3600));
/// Most counters kept before old windows are dropped.
const MAX_COUNTERS: usize = 10_000;

/// Fixed-window counters for `/oauth/register`.
#[derive(Default)]
pub struct RegisterLimits {
    windows: Mutex<HashMap<String, (Instant, u32)>>,
}

impl RegisterLimits {
    /// Counts one registration for each key; `Err(wait)` if any is over.
    fn take(&self, keys: &[(String, (u32, StdDuration))]) -> Result<(), StdDuration> {
        let now = Instant::now();
        let mut m = self.windows.lock().expect("register limits poisoned");
        if m.len() > MAX_COUNTERS {
            m.retain(|_, (start, _)| now.duration_since(*start) < REGISTER_PER_TENANT.1);
        }
        for (key, (max, window)) in keys {
            if let Some((start, n)) = m.get(key) {
                let age = now.duration_since(*start);
                if age < *window && *n >= *max {
                    return Err(*window - age);
                }
            }
        }
        for (key, (_, window)) in keys {
            let e = m.entry(key.clone()).or_insert((now, 0));
            if now.duration_since(e.0) >= *window {
                *e = (now, 0);
            }
            e.1 += 1;
        }
        Ok(())
    }
}

pub fn router() -> Router<HostedState> {
    let mut r = Router::new()
        // RFC 8414 / 9728 forms for path-routed tenants (the well-known
        // segment goes before the issuer's or resource's path).
        .route(
            "/.well-known/oauth-authorization-server/t/{tenant}",
            get(as_metadata_inserted),
        )
        .route(
            "/.well-known/oauth-protected-resource/t/{tenant}/mcp/{slug}",
            get(resource_metadata_inserted),
        );
    for prefix in ["", "/t/{tenant}"] {
        r = r
            .route(
                &format!("{prefix}/.well-known/oauth-authorization-server"),
                get(as_metadata),
            )
            .route(
                &format!("{prefix}/.well-known/oauth-protected-resource/mcp/{{slug}}"),
                get(resource_metadata),
            )
            .route(&format!("{prefix}/oauth/register"), post(register))
            .route(&format!("{prefix}/oauth/token"), post(token))
            .route(&format!("{prefix}/oauth/revoke"), post(revoke))
            .route(&format!("{prefix}/oauth/authorize"), get(authorize))
            .route(
                &format!("{prefix}/oauth/consent/{{id}}"),
                get(consent_page).post(consent_decide),
            );
    }
    r.layer(tower_http::cors::CorsLayer::permissive())
}

// ---- discovery ---------------------------------------------------------------

fn as_document(origin: &str) -> Json<Value> {
    Json(json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}/oauth/authorize"),
        "token_endpoint": format!("{origin}/oauth/token"),
        "registration_endpoint": format!("{origin}/oauth/register"),
        "revocation_endpoint": format!("{origin}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "revocation_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "scopes_supported": ["mcp"],
        "authorization_response_iss_parameter_supported": true,
    }))
}

async fn resource_document(s: &HostedState, tenant: &Tenant, origin: &str, slug: &str) -> Response {
    match s.store.tenant(tenant.id).get_project_by_slug(slug).await {
        Ok(_) => Json(json!({
            "resource": format!("{origin}/mcp/{slug}"),
            // The operator's own authorization server comes first.
            "authorization_servers": s
                .external_as
                .as_ref()
                .map(|e| vec![e.cfg.issuer.clone(), origin.to_owned()])
                .unwrap_or_else(|| vec![origin.to_owned()]),
            "bearer_methods_supported": ["header"],
            "scopes_supported": ["mcp"],
            "resource_name": format!("{} · {slug}", tenant.name),
        }))
        .into_response(),
        Err(forge_store::StoreError::NotFound(_)) => {
            error(StatusCode::NOT_FOUND, "not_found", "no such MCP server")
        }
        Err(e) => {
            tracing::error!(error = %e, "protected resource metadata");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            )
        }
    }
}

async fn as_metadata(State(s): State<HostedState>, site: Site) -> Json<Value> {
    as_document(&site.origin(&s))
}

async fn resource_metadata(
    State(s): State<HostedState>,
    site: Site,
    params: RawPathParams,
) -> Response {
    let slug = param(&params, "slug");
    resource_document(&s, &site.tenant, &site.origin(&s), &slug).await
}

/// The site for `/.well-known/…/t/{tenant}` on the base domain.
async fn inserted_site(
    s: &HostedState,
    headers: &HeaderMap,
    tenant: &str,
) -> Result<Tenant, Box<Response>> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    if super::resolve::resolve_tenant(host, "/", &s.cfg.base_domain)
        != super::resolve::Resolved::Base
    {
        return Err(Box::new(error(
            StatusCode::NOT_FOUND,
            "not_found",
            "no such endpoint",
        )));
    }
    super::mcp::active_tenant(s, tenant).await
}

async fn as_metadata_inserted(
    State(s): State<HostedState>,
    headers: HeaderMap,
    Path(tenant): Path<String>,
) -> Response {
    match inserted_site(&s, &headers, &tenant).await {
        Ok(t) => as_document(&path_origin(&s.cfg, &t.slug)).into_response(),
        Err(r) => *r,
    }
}

async fn resource_metadata_inserted(
    State(s): State<HostedState>,
    headers: HeaderMap,
    Path((tenant, slug)): Path<(String, String)>,
) -> Response {
    match inserted_site(&s, &headers, &tenant).await {
        Ok(t) => resource_document(&s, &t, &path_origin(&s.cfg, &t.slug), &slug).await,
        Err(r) => *r,
    }
}

fn param(params: &RawPathParams, name: &str) -> String {
    params
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
        .unwrap_or_default()
}

// ---- registration, token, revoke ---------------------------------------------

async fn register(
    State(s): State<HostedState>,
    site: Site,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let client = client_ip(peer.ip(), &headers, &s.cfg.trusted_proxies);
    let keys = [
        (format!("ip:{client}"), REGISTER_PER_IP),
        (format!("tenant:{}", site.tenant.id.0), REGISTER_PER_TENANT),
    ];
    if let Err(wait) = s.register_limits.take(&keys) {
        let mut r = oauth_core::oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_requests",
            "too many client registrations; try again later",
        );
        r.headers_mut().insert(
            RETRY_AFTER,
            (wait.as_secs().max(1)).to_string().parse().expect("number"),
        );
        return r;
    }
    let allowed = site.tenant.policy.oauth.redirect_hosts.as_deref();
    oauth_core::register(&s.store.tenant(site.tenant.id), &body, allowed).await
}

async fn token(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    let ts = s.store.tenant(site.tenant.id);
    let codes = ts.clone();
    oauth_core::token(&ts, &headers, &form, |code| async move {
        match codes.take_pending("code", &code).await {
            Ok(Some(v)) => serde_json::from_value::<IssuedCode>(v).ok(),
            Ok(None) => None,
            Err(e) => {
                tracing::error!(error = %e, "token: reading a code");
                None
            }
        }
    })
    .await
}

async fn revoke(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    oauth_core::revoke(&s.store.tenant(site.tenant.id), &headers, &form).await
}

/// The address a request came from: the peer, or, when the peer is a
/// trusted proxy, the last `X-Forwarded-For` address that isn't one.
pub(crate) fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr {
    if !trusted.contains(&peer) {
        return peer;
    }
    let forwarded: Vec<IpAddr> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|a| a.trim().parse().ok())
        .collect();
    forwarded
        .into_iter()
        .rev()
        .find(|a| !trusted.contains(a))
        .unwrap_or(peer)
}

// ---- authorize and consent -----------------------------------------------------

/// An authorize request waiting for consent (stored as `authorize`).
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
struct Pending {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    state: Option<String>,
    challenge: String,
    project_id: Uuid,
}

fn see_other(location: &str) -> Response {
    (StatusCode::SEE_OTHER, [(LOCATION, location.to_owned())]).into_response()
}

/// Where someone who isn't signed in goes to sign in and come back.
pub(crate) fn sign_in_first(site: &Site, back: &str) -> Response {
    let mut u = format!("{}/auth/login?next=", site.prefix());
    u.push_str(&url::form_urlencoded::byte_serialize(back.as_bytes()).collect::<String>());
    see_other(&u)
}

async fn authorize(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
    Query(q): Query<AuthorizeQuery>,
) -> Response {
    let iss = site.origin(&s);
    let ts = s.store.tenant(site.tenant.id);
    let c = match oauth_core::check_authorize(&ts, &q, &iss).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let project = match ts.get_project_by_slug(&c.slug).await {
        Ok(p) => p,
        Err(_) => {
            return redirect_error(&c.redirect_uri, "invalid_target", c.state.as_deref(), &iss)
        }
    };
    let pending = Pending {
        client_id: c.client.client_id,
        client_name: c.client.name,
        redirect_uri: c.redirect_uri,
        state: c.state,
        challenge: c.challenge,
        project_id: project.id,
    };
    let id = match ts
        .put_pending(
            "authorize",
            &serde_json::to_value(&pending).expect("serializes"),
            Duration::minutes(10),
        )
        .await
    {
        Ok(id) => id,
        Err(e) => {
            tracing::error!(error = %e, "authorize");
            return problem_page("Internal error; see the server log.");
        }
    };
    let consent = format!("{}/oauth/consent/{id}", site.prefix());
    if signed_in(&s, &site, &headers).await.is_some() {
        see_other(&consent)
    } else {
        sign_in_first(&site, &consent)
    }
}

async fn load(s: &HostedState, site: &Site, id: &str) -> Result<Pending, Box<Response>> {
    match s
        .store
        .tenant(site.tenant.id)
        .peek_pending("authorize", id)
        .await
    {
        Ok(Some(v)) => match serde_json::from_value(v) {
            Ok(p) => Ok(p),
            Err(_) => Err(Box::new(expired(s, site).await)),
        },
        Ok(None) => Err(Box::new(expired(s, site).await)),
        Err(e) => {
            tracing::error!(error = %e, "consent");
            Err(Box::new(pages::internal(look(s, site).await)))
        }
    }
}

/// The request being answered is gone: start again.
async fn expired(s: &HostedState, site: &Site) -> Response {
    let sign_in = format!("{}/auth/login", site.prefix());
    pages::expired(look(s, site).await, &sign_in)
}

async fn not_allowed(s: &HostedState, site: &Site) -> Response {
    pages::message(
        StatusCode::FORBIDDEN,
        look(s, site).await,
        "Not allowed",
        "You don't have access to this MCP server. Ask an administrator of this workspace.",
        None,
    )
}

async fn consent_page(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
    params: RawPathParams,
) -> Response {
    let id = param(&params, "id");
    let p = match load(&s, &site, &id).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let Some(who) = signed_in(&s, &site, &headers).await else {
        return sign_in_first(&site, &format!("{}/oauth/consent/{id}", site.prefix()));
    };
    if !who.member.can_use(p.project_id) {
        return not_allowed(&s, &site).await;
    }
    let project = match s
        .store
        .tenant(site.tenant.id)
        .get_project(p.project_id)
        .await
    {
        Ok(pr) => pr,
        Err(_) => return expired(&s, &site).await,
    };
    let person = who
        .identity
        .email
        .clone()
        .or(who.identity.name.clone())
        .unwrap_or_else(|| who.identity.subject.clone());
    let body = format!(
        "<dl class=\"facts\"><div><dt>Signed in as</dt><dd>{person}</dd></div>\
         <div><dt>Server</dt><dd>{project} <small>in {tenant}</small></dd></div>\
         <div><dt>Sends you back to</dt><dd>{host}</dd></div></dl>\
         <form method=\"post\">{csrf}<div class=\"two\">\
         <button class=\"go\" name=\"decision\" value=\"approve\">Allow</button>\
         <button class=\"no\" name=\"decision\" value=\"deny\">Deny</button></div></form>",
        project = escape(&project.name),
        tenant = escape(&site.tenant.name),
        host = escape(&redirect_host(&p.redirect_uri)),
        person = escape(&person),
        csrf = pages::hidden("csrf", &who.csrf),
    );
    let intro = format!(
        "<b>{}</b> wants to use <b>{}</b> as you.",
        escape(&p.client_name),
        escape(&project.name)
    );
    pages::screen(
        StatusCode::OK,
        look(&s, &site).await,
        pages::Screen {
            title: "Allow access?",
            intro: &intro,
            alert: None,
            body: &body,
            help: &[],
            script: false,
        },
    )
}

#[derive(Deserialize)]
struct Decision {
    csrf: Option<String>,
    decision: Option<String>,
}

async fn consent_decide(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
    params: RawPathParams,
    Form(f): Form<Decision>,
) -> Response {
    let id = param(&params, "id");
    let Some(who) = signed_in(&s, &site, &headers).await else {
        return not_allowed(&s, &site).await;
    };
    let csrf_ok = f
        .csrf
        .as_deref()
        .is_some_and(|c| constant_time_eq(c.as_bytes(), who.csrf.as_bytes()));
    if !csrf_ok {
        return pages::message(
            StatusCode::FORBIDDEN,
            look(&s, &site).await,
            "Try again",
            "This form expired. Go back to your app and connect again.",
            None,
        );
    }
    let p = match load(&s, &site, &id).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    // Checked now, not when the page was shown: access may have changed.
    if !who.member.can_use(p.project_id) {
        return not_allowed(&s, &site).await;
    }
    let ts = s.store.tenant(site.tenant.id);
    match ts.take_pending("authorize", &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return expired(&s, &site).await,
        Err(e) => {
            tracing::error!(error = %e, "consent");
            return pages::internal(look(&s, &site).await);
        }
    }
    let iss = site.origin(&s);
    let approve = f.decision.as_deref() == Some("approve");
    let actor = format!("person:{}", who.identity.id);
    let audit = |action: &'static str| {
        let (op, tenant, target) = (s.store.operator(), site.tenant.id, p.client_name.clone());
        let details =
            json!({ "project": p.project_id, "redirect_host": redirect_host(&p.redirect_uri) });
        let actor = actor.clone();
        async move {
            if let Err(e) = op
                .record_audit(&actor, action, Some(tenant), Some(&target), &details)
                .await
            {
                tracing::error!(error = %e, "could not record an audit entry");
            }
        }
    };
    if !approve {
        audit("oauth.deny").await;
        return redirect_error(&p.redirect_uri, "access_denied", p.state.as_deref(), &iss);
    }
    let code = IssuedCode {
        client_id: p.client_id.clone(),
        redirect_uri: p.redirect_uri.clone(),
        challenge: p.challenge.clone(),
        project_id: p.project_id,
        approved_by: who
            .identity
            .email
            .clone()
            .or_else(|| Some(who.identity.subject.clone())),
        subject: Some(who.identity.id),
    };
    let code = match ts
        .put_pending(
            "code",
            &serde_json::to_value(&code).expect("serializes"),
            Duration::seconds(60),
        )
        .await
    {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "issuing a code");
            return pages::internal(look(&s, &site).await);
        }
    };
    audit("oauth.approve").await;
    let mut params = vec![("code", code.as_str())];
    if let Some(st) = p.state.as_deref() {
        params.push(("state", st));
    }
    match redirect_with(&p.redirect_uri, &params, &iss) {
        Some(u) => see_other(&u),
        None => problem_page("The app's redirect URI is invalid."),
    }
}
