//! Each tenant's own OAuth 2.1 authorization server for its `/mcp`
//! endpoints (MCP authorization spec): issuer = the tenant's site,
//! clients registered per tenant, sign-in through [`super::signin`],
//! consent on a server-rendered page, grants bound to the person who
//! approved them. The protocol checks are shared with self-hosted mode
//! ([`crate::oauth_core`]); pending requests and codes live in Postgres.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration as StdDuration;

use axum::extract::{ConnectInfo, Form, Path, Query, RawPathParams, State};
use axum::http::header::{LOCATION, RETRY_AFTER};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Duration;
use forge_core::Tenant;
use forge_store::StoreError;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::branding::look;
use super::signin::{signed_in, Signed, Site};
use super::{error, pages, path_origin, HostedState};
pub use crate::oauth_core::RegisterLimits;
use crate::oauth_core::{
    self, escape, is_local, redirect_error, redirect_host, redirect_with, AuthorizeQuery,
    Documents, IssuedCode, Refused, TokenForm,
};
use crate::security::constant_time_eq;

/// Registrations allowed per client IP per minute, and per tenant per hour.
const REGISTER_PER_IP: (u32, StdDuration) = (10, StdDuration::from_secs(60));
const REGISTER_PER_TENANT: (u32, StdDuration) = (100, StdDuration::from_secs(3600));
/// Client ID documents fetched, counted apart from registrations.
const DOCS_PER_IP: (u32, StdDuration) = (10, StdDuration::from_secs(60));
const DOCS_PER_TENANT: (u32, StdDuration) = (100, StdDuration::from_secs(3600));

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

fn as_document(s: &HostedState, origin: &str) -> Json<Value> {
    let mut doc = json!({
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
    });
    if s.client_docs.is_some() {
        doc["client_id_metadata_document_supported"] = json!(true);
    }
    Json(doc)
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
            super::internal_error()
        }
    }
}

async fn as_metadata(State(s): State<HostedState>, site: Site) -> Json<Value> {
    as_document(&s, &site.origin(&s))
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
        Ok(t) => as_document(&s, &path_origin(&s.cfg, &t.slug)).into_response(),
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
    /// The site of the app's client ID document, when it has one.
    #[serde(default)]
    app_site: Option<String>,
}

fn see_other(location: &str) -> Response {
    (StatusCode::SEE_OTHER, [(LOCATION, location.to_owned())]).into_response()
}

/// Where someone who isn't signed in goes to sign in and come back.
pub(crate) fn sign_in_first(site: &Site, back: &str) -> Response {
    see_other(&sign_in_for(site, back))
}

/// The sign-in page of `site`, coming back to `back`.
fn sign_in_for(site: &Site, back: &str) -> String {
    let mut u = format!("{}/auth/login?next=", site.prefix());
    u.extend(url::form_urlencoded::byte_serialize(back.as_bytes()));
    u
}

async fn authorize(
    State(s): State<HostedState>,
    site: Site,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<AuthorizeQuery>,
) -> Response {
    let iss = site.origin(&s);
    let ts = s.store.tenant(site.tenant.id);
    let from = client_ip(peer.ip(), &headers, &s.cfg.trusted_proxies);
    let mut counted = oauth_core::fetch_counters(
        Some(from),
        (format!("doc-tenant:{}", site.tenant.id.0), DOCS_PER_TENANT),
    );
    counted.push((format!("doc-ip:{from}"), DOCS_PER_IP));
    let docs = Documents {
        docs: s.client_docs.as_deref(),
        limits: &s.register_limits,
        counted: &counted,
        allowed_hosts: site.tenant.policy.oauth.redirect_hosts.as_deref(),
    };
    let c = match oauth_core::check_authorize(&ts, &q, &iss, &docs).await {
        Ok(c) => c,
        Err(Refused::Back(r)) => return *r,
        Err(Refused::Page(why)) => return cant_connect(&s, &site, &why).await,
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
        app_site: c.app_site,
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
            return pages::internal(look(&s, &site).await);
        }
    };
    let consent = consent_path(&site, &id);
    if signed_in(&s, &site, &headers).await.is_some() {
        see_other(&consent)
    } else {
        sign_in_first(&site, &consent)
    }
}

/// A request that can't be sent back to the app: unknown app or address.
async fn cant_connect(s: &HostedState, site: &Site, why: &str) -> Response {
    pages::message(
        StatusCode::BAD_REQUEST,
        look(s, site).await,
        "This app can't connect",
        why,
        None,
    )
}

/// The app waiting to be allowed at `next`, and the host it is at; only
/// when `next` is the path of a live request on `site`.
pub(crate) async fn waiting_app(
    s: &HostedState,
    site: &Site,
    next: Option<&str>,
) -> Option<(String, String)> {
    let id = next?.strip_prefix(&consent_path(site, ""))?;
    let ts = s.store.tenant(site.tenant.id);
    let waiting = match ts.peek_pending("authorize", id).await {
        Ok(v) => v?,
        Err(e) => {
            tracing::error!(error = %e, "reading a waiting app");
            return None;
        }
    };
    let p: Pending = serde_json::from_value(waiting).ok()?;
    let host = redirect_host(&p.redirect_uri);
    Some((p.client_name, host))
}

fn consent_path(site: &Site, id: &str) -> String {
    format!("{}/oauth/consent/{id}", site.prefix())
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

/// The button to the portal, when there is one.
fn to_portal(s: &HostedState, site: &Site) -> String {
    if s.cfg.portal {
        pages::go("Go to your portal", &format!("{}/", site.prefix()))
    } else {
        String::new()
    }
}

/// The request being answered is gone: start again.
async fn expired(s: &HostedState, site: &Site) -> Response {
    let body = format!(
        "<ul class=\"st\"><li><b>Go back to your app</b>\
         Open Claude, ChatGPT or the app you use and connect again.</li></ul>{}",
        to_portal(s, site)
    );
    let help = [(
        "Already connected?",
        "Check Connected apps in your portal.".to_owned(),
    )];
    pages::screen(
        StatusCode::BAD_REQUEST,
        look(s, site).await,
        pages::Screen {
            title: "This request has expired",
            intro: "Requests last 10 minutes and work once.",
            alert: None,
            body: &body,
            help: if s.cfg.portal { &help } else { &[] },
            script: false,
        },
    )
}

/// Who is signed in, the way they know themselves: their username, or
/// their email or name at an identity provider.
async fn known_as(s: &HostedState, site: &Site, who: &Signed) -> Result<String, StoreError> {
    let ts = s.store.tenant(site.tenant.id);
    let account = ts.account_for_member(who.member.id).await?;
    Ok(account
        .map(|a| a.login)
        .or_else(|| who.identity.email.clone())
        .or_else(|| who.member.email.clone())
        .or_else(|| who.identity.name.clone())
        .unwrap_or_else(|| who.identity.subject.clone()))
}

/// The signed-in person can't use the server `p` asks for.
async fn not_allowed(
    s: &HostedState,
    site: &Site,
    who: &Signed,
    p: &Pending,
    id: &str,
) -> Response {
    let ts = s.store.tenant(site.tenant.id);
    let found = async {
        let project = ts.get_project(p.project_id).await?;
        Ok::<_, StoreError>((project.name, known_as(s, site, who).await?))
    };
    let (server, person) = match found.await {
        Ok(x) => x,
        Err(StoreError::NotFound(_)) => return expired(s, site).await,
        Err(e) => {
            tracing::error!(error = %e, "consent");
            return pages::internal(look(s, site).await);
        }
    };
    let intro = format!(
        "You're signed in as <b>{}</b>, but you don't have access to <b>{}</b>.",
        escape(&person),
        escape(&server)
    );
    let body = format!(
        "<ul class=\"st\"><li><b>Ask your administrator</b>They can give you access on the Users page.</li>\
         <li><b>Then connect again</b>Start from {}.</li></ul>{}\
         <p class=\"alt\"><a href=\"{}\">Switch account</a></p>",
        escape(&p.client_name),
        to_portal(s, site),
        escape(&sign_in_for(site, &consent_path(site, id))),
    );
    pages::screen(
        StatusCode::FORBIDDEN,
        look(s, site).await,
        pages::Screen {
            title: "You can't use this server",
            intro: &intro,
            alert: None,
            body: &body,
            help: &[(
                "Wrong account?",
                "Switch to the one your administrator set up.".into(),
            )],
            script: false,
        },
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
    let back = consent_path(&site, &id);
    let Some(who) = signed_in(&s, &site, &headers).await else {
        return sign_in_first(&site, &back);
    };
    if !who.member.can_use(p.project_id) {
        return not_allowed(&s, &site, &who, &p, &id).await;
    }
    let ts = s.store.tenant(site.tenant.id);
    let Ok(project) = ts.get_project(p.project_id).await else {
        return expired(&s, &site).await;
    };
    let person = match known_as(&s, &site, &who).await {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(error = %e, "consent");
            return pages::internal(look(&s, &site).await);
        }
    };
    let body = format!(
        "{local}<dl class=\"facts\"><div><dt>Signed in as</dt><dd><a href=\"{switch}\">Switch account</a>{person}</dd></div>\
         <div><dt>Server</dt><dd>{project} <small>in {tenant}</small></dd></div>\
         {app_site}<div><dt>Sends you back to</dt><dd>{host}</dd></div></dl>\
         <ul class=\"can\"><li>It can use the tools on this server that you can use.</li>\
         <li>Tools that need approval still wait for one.</li></ul>\
         <form method=\"post\">{csrf}<div class=\"two\">\
         <button class=\"go\" name=\"decision\" value=\"approve\">Allow</button>\
         <button class=\"no\" name=\"decision\" value=\"deny\">Deny</button></div></form>",
        local = if is_local(&p.redirect_uri) {
            "<p class=\"note\" role=\"note\">This sends you back to an app on this computer. \
             Allow it only if you just started connecting it.</p>"
        } else {
            ""
        },
        switch = escape(&sign_in_for(&site, &back)),
        project = escape(&project.name),
        tenant = escape(&site.tenant.name),
        app_site = p.app_site.as_deref().map_or_else(String::new, |a| format!(
            "<div><dt>App's site</dt><dd>{}</dd></div>",
            escape(a)
        )),
        host = escape(&redirect_host(&p.redirect_uri)),
        person = escape(&person),
        csrf = pages::hidden("csrf", &who.csrf),
    );
    let mut help = vec![(
        "Don't know this app?",
        "Choose Deny. Nothing is shared.".to_owned(),
    )];
    if s.cfg.portal {
        help.push((
            "Changed your mind later?",
            "Disconnect it in your portal, under Connected apps.".into(),
        ));
    }
    pages::screen(
        StatusCode::OK,
        look(&s, &site).await,
        pages::Screen {
            title: &format!("Allow {} to use your tools?", p.client_name),
            intro: &format!("It wants to use <b>{}</b> as you.", escape(&project.name)),
            alert: None,
            body: &body,
            help: &help,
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
    let back = consent_path(&site, &id);
    let Some(who) = signed_in(&s, &site, &headers).await else {
        return pages::message(
            StatusCode::FORBIDDEN,
            look(&s, &site).await,
            "You're signed out",
            "Nothing was allowed. Sign in to answer this request.",
            Some(("Sign in", &sign_in_for(&site, &back))),
        );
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
            "You may have switched accounts. Nothing was allowed yet; check the request again.",
            Some(("Check the request", &back)),
        );
    }
    let p = match load(&s, &site, &id).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    // Checked now, not when the page was shown: access may have changed.
    if !who.member.can_use(p.project_id) {
        return not_allowed(&s, &site, &who, &p, &id).await;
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
        None => cant_connect(&s, &site, "The app's redirect URI is invalid.").await,
    }
}
