//! Signing people in to a tenant.
//!
//! - Through the operator's OIDC provider: `/auth/login` on the tenant
//!   host starts an authorization-code + PKCE sign-in whose single redirect
//!   URI is `{base}/auth/oidc/callback` (providers want exact redirect
//!   URIs). The callback checks the ID token, finds the membership, and
//!   sends the browser to the tenant host with a one-time handoff code;
//!   that host sets its own session cookie.
//! - Through a one-time embed link the operator's app got from
//!   `/operator/v1/tenants/{t}/embed-sessions`.
//!
//! Every route here exists on the tenant's subdomain and under `/t/{tenant}`
//! on the base domain. Sessions live in the tenant's rows, so a session
//! from one tenant is unknown at any other.

use std::sync::RwLock;

use anyhow::{bail, Context};
use axum::extract::{FromRequestParts, Query, State};
use axum::http::header::{COOKIE, HOST, LOCATION, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Duration;
use forge_core::{Identity, Member, MemberRole, Tenant, TenantStatus};
use forge_exec_http::oauth::{pkce_challenge, random_token};
use forge_hosted::oidc::{authorize_url, verify_id_token, IdClaims, IdTokenError, Jwks};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::resolve::{resolve_host, resolve_tenant, Resolved};
use super::{error, pages, path_origin, public_origin, safe_path, HostedState};
use crate::security::constant_time_eq;

/// Issuer recorded for people signed in through an embed link.
pub const EMBED_ISSUER: &str = "embed";
/// Issuer of password-signing admins' identities; their subject is
/// `{tenant_id}:{member_id}`.
pub const LOCAL_ISSUER: &str = "local";
const SUBDOMAIN_COOKIE: &str = "__Host-forge_session";
const PATH_COOKIE: &str = "forge_session";

// ---- the identity provider ---------------------------------------------------

/// The operator's OpenID provider, discovered at startup.
pub struct Oidc {
    pub issuer: String,
    pub client_id: String,
    client_secret: String,
    pub scopes: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    jwks: RwLock<Jwks>,
    http: reqwest::Client,
}

impl std::fmt::Debug for Oidc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Oidc")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
}

impl Oidc {
    /// Reads the provider's discovery document and keys.
    pub async fn discover(
        issuer: &str,
        client_id: &str,
        client_secret: &str,
        scopes: &str,
    ) -> anyhow::Result<Self> {
        let issuer = issuer.trim_end_matches('/');
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let d: Discovery = http
            .get(format!("{issuer}/.well-known/openid-configuration"))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .context("fetching the OIDC discovery document")?
            .json()
            .await
            .context("reading the OIDC discovery document")?;
        if d.issuer.trim_end_matches('/') != issuer {
            bail!(
                "the OIDC provider calls itself {:?}, not {issuer:?} (MCP_FORGE_OIDC_ISSUER)",
                d.issuer
            );
        }
        let me = Self {
            issuer: d.issuer,
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            scopes: scopes.into(),
            authorization_endpoint: d.authorization_endpoint,
            token_endpoint: d.token_endpoint,
            jwks_uri: d.jwks_uri,
            jwks: RwLock::default(),
            http,
        };
        me.refresh_keys().await?;
        Ok(me)
    }

    async fn refresh_keys(&self) -> anyhow::Result<()> {
        let k: Jwks = self
            .http
            .get(&self.jwks_uri)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .context("fetching the OIDC provider's keys")?
            .json()
            .await
            .context("reading the OIDC provider's keys")?;
        *self.jwks.write().expect("jwks lock") = k;
        Ok(())
    }

    fn check(&self, id_token: &str, nonce: &str) -> Result<IdClaims, IdTokenError> {
        let jwks = self.jwks.read().expect("jwks lock").clone();
        verify_id_token(
            id_token,
            &jwks,
            &self.issuer,
            &self.client_id,
            nonce,
            chrono::Utc::now().timestamp(),
        )
    }

    /// Checks an ID token, fetching the keys again once for an unknown key
    /// (the provider rotated them).
    async fn verify(&self, id_token: &str, nonce: &str) -> Result<IdClaims, String> {
        match self.check(id_token, nonce) {
            Err(IdTokenError::UnknownKey) => {
                self.refresh_keys().await.map_err(|e| e.to_string())?;
                self.check(id_token, nonce).map_err(|e| e.to_string())
            }
            r => r.map_err(|e| e.to_string()),
        }
    }

    /// Exchanges an authorization code for the ID token.
    async fn exchange(
        &self,
        code: &str,
        redirect_uri: &str,
        verifier: &str,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct TokenResponse {
            id_token: Option<String>,
        }
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("client_id", &self.client_id)
            .append_pair("client_secret", &self.client_secret)
            .append_pair("code_verifier", verifier)
            .finish();
        let r = self
            .http
            .post(&self.token_endpoint)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| format!("token request failed: {e}"))?;
        if !r.status().is_success() {
            return Err(format!("the provider refused the code ({})", r.status()));
        }
        r.json::<TokenResponse>()
            .await
            .map_err(|e| format!("bad token response: {e}"))?
            .id_token
            .ok_or_else(|| "the provider sent no ID token".into())
    }
}

// ---- which tenant site a request is on ----------------------------------------

/// The tenant whose site (subdomain, or `/t/{slug}` on the base domain) a
/// request is on.
pub(crate) struct Site {
    pub tenant: Tenant,
    pub path_routed: bool,
    /// The verified custom domain the request came in on.
    pub domain: Option<String>,
}

impl Site {
    /// The site's public origin, including `/t/{slug}` with path routing.
    pub fn origin(&self, s: &HostedState) -> String {
        if let Some(d) = &self.domain {
            format!("{}://{d}", s.cfg.public_scheme)
        } else if self.path_routed {
            path_origin(&s.cfg, &self.tenant.slug)
        } else {
            public_origin(&s.cfg, &self.tenant.slug)
        }
    }

    /// The prefix site paths start with (`""` or `/t/{slug}`).
    pub fn prefix(&self) -> String {
        if self.path_routed {
            format!("/t/{}", self.tenant.slug)
        } else {
            String::new()
        }
    }

    fn cookie_name(&self) -> &'static str {
        if self.path_routed {
            PATH_COOKIE
        } else {
            SUBDOMAIN_COOKIE
        }
    }

    /// `Set-Cookie` for a new session (or clearing it, with `None`).
    fn session_cookie(&self, token: Option<&str>) -> HeaderValue {
        let path = if self.path_routed {
            self.prefix()
        } else {
            "/".into()
        };
        let (value, age) = match token {
            Some(t) => (t, String::new()),
            None => ("", "; Max-Age=0".into()),
        };
        HeaderValue::from_str(&format!(
            "{}={value}; Path={path}; HttpOnly; Secure; SameSite=Lax{age}",
            self.cookie_name()
        ))
        .expect("cookie header is ASCII")
    }
}

impl FromRequestParts<HostedState> for Site {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, s: &HostedState) -> Result<Self, Response> {
        let host = parts
            .headers
            .get(HOST)
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default();
        let (slug, path_routed, domain) = match resolve_host(s, host, parts.uri.path()).await {
            Resolved::Subdomain(slug) => (slug, false, None),
            Resolved::Path(slug) => (slug, true, None),
            Resolved::Custom { slug, domain } => (slug, false, Some(domain)),
            _ => {
                return Err(error(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "no such endpoint",
                ))
            }
        };
        let tenant = super::mcp::active_tenant(s, &slug).await.map_err(|r| *r)?;
        Ok(Self {
            tenant,
            path_routed,
            domain,
        })
    }
}

/// Someone signed in on this site.
pub(crate) struct Signed {
    pub identity: Identity,
    pub member: Member,
    pub csrf: String,
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// The person signed in on `site`, if any.
pub(crate) async fn signed_in(s: &HostedState, site: &Site, headers: &HeaderMap) -> Option<Signed> {
    let token = cookie(headers, site.cookie_name())?;
    match s.store.tenant(site.tenant.id).session(token).await {
        Ok(Some((identity, member, csrf))) => Some(Signed {
            identity,
            member,
            csrf,
        }),
        Ok(None) => None,
        Err(e) => {
            tracing::error!(error = %e, "reading a session");
            None
        }
    }
}

/// Where someone lands after signing in without a `next`: the portal, or
/// a plain "signed in" page when the portal is off.
fn home(s: &HostedState, site: &Site) -> Response {
    if s.cfg.portal {
        see_other(&format!("{}/", site.prefix()))
    } else {
        pages::signed_in(&site.tenant.name)
    }
}

fn see_other(location: &str) -> Response {
    (StatusCode::SEE_OTHER, [(LOCATION, location.to_owned())]).into_response()
}

// ---- routes ------------------------------------------------------------------

pub fn router() -> Router<HostedState> {
    let mut r = Router::new().route("/auth/oidc/callback", get(callback));
    for prefix in ["", "/t/{tenant}"] {
        r = r
            .route(&format!("{prefix}/auth/login"), get(login))
            .route(&format!("{prefix}/auth/handoff"), get(handoff))
            .route(&format!("{prefix}/auth/embed"), get(embed))
            .route(&format!("{prefix}/auth/logout"), post(logout))
            .route(&format!("{prefix}/auth/me"), get(me));
    }
    r
}

#[derive(Deserialize)]
struct LoginQuery {
    next: Option<String>,
    /// Set when a sign-in started on a custom domain (which can't set the
    /// base domain's login cookie) moved to the subdomain to begin.
    domain: Option<String>,
}

/// Where a sign-in started on `site` lands: `next` when it's a path on the
/// site, else the signed-in page.
fn landing(site: &Site, next: Option<&str>) -> Option<String> {
    let next = next.and_then(safe_path)?;
    (next.starts_with(&format!("{}/", site.prefix())) || site.prefix().is_empty())
        .then(|| next.to_owned())
}

async fn login(State(s): State<HostedState>, site: Site, Query(q): Query<LoginQuery>) -> Response {
    let Some(oidc) = s.oidc.as_ref() else {
        return pages::message(
            StatusCode::NOT_FOUND,
            super::branding::look(&s, &site).await,
            "Sign in through your app",
            "Signing in here isn't set up. Open this workspace from your app instead.",
        );
    };
    // A custom domain can't set the login cookie for the base domain: begin
    // on the tenant's subdomain, and come back to the domain at the end.
    if let Some(d) = &site.domain {
        let mut u = match url::Url::parse(&format!(
            "{}/auth/login",
            public_origin(&s.cfg, &site.tenant.slug)
        )) {
            Ok(u) => u,
            Err(_) => return pages::internal(&site.tenant.name),
        };
        u.query_pairs_mut().append_pair("domain", d);
        if let Some(n) = landing(&site, q.next.as_deref()) {
            u.query_pairs_mut().append_pair("next", &n);
        }
        return see_other(u.as_str());
    }
    // Only one of this tenant's verified domains is a place to return to.
    let back_to = match q.domain.as_deref().filter(|_| !site.path_routed) {
        Some(d) => match forge_core::normalize_custom_domain(d, &s.cfg.base_domain) {
            Ok(d) if s.domains.owner(&s, &d).await.as_deref() == Some(&site.tenant.slug) => Some(d),
            _ => None,
        },
        None => None,
    };
    let (nonce, verifier) = (random_token(24), random_token(32));
    let pending = s
        .store
        .tenant(site.tenant.id)
        .put_pending(
            "login",
            &json!({
                "next": landing(&site, q.next.as_deref()),
                "nonce": nonce,
                "verifier": verifier,
                "path_routed": site.path_routed,
                "domain": back_to,
            }),
            Duration::minutes(10),
        )
        .await;
    let state = match pending {
        Ok(id) => id,
        Err(e) => {
            tracing::error!(error = %e, "starting a sign-in");
            return pages::internal(&site.tenant.name);
        }
    };
    let mut r = see_other(&authorize_url(
        &oidc.authorization_endpoint,
        &oidc.client_id,
        &callback_uri(&s),
        &oidc.scopes,
        &state,
        &nonce,
        &pkce_challenge(&verifier),
    ));
    // Binds the state to this browser: the callback only finishes a sign-in
    // started here, so nobody can sign someone else in as themselves.
    r.headers_mut().append(
        SET_COOKIE,
        login_cookie(&s, site.path_routed, Some(&forge_store::key_hash(&state))),
    );
    r
}

const LOGIN_COOKIE: &str = "forge_login";

/// The cookie that ties a sign-in to the browser that started it, sent only
/// to the callback on the base domain (`None` clears it).
fn login_cookie(s: &HostedState, path_routed: bool, value: Option<&str>) -> HeaderValue {
    // A tenant subdomain sets it for the base domain; a path-routed site
    // is already on it.
    let domain = if path_routed {
        String::new()
    } else {
        format!("; Domain={}", s.cfg.base_domain)
    };
    let (value, age) = match value {
        Some(v) => (v, 600),
        None => ("", 0),
    };
    HeaderValue::from_str(&format!(
        "{LOGIN_COOKIE}={value}; Path=/auth/oidc/callback{domain}; Max-Age={age}; HttpOnly; Secure; SameSite=Lax"
    ))
    .expect("cookie header is ASCII")
}

fn callback_uri(s: &HostedState) -> String {
    format!(
        "{}://{}/auth/oidc/callback",
        s.cfg.public_scheme, s.cfg.base_domain
    )
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// The provider sends everyone back here, on the base domain.
async fn callback(
    State(s): State<HostedState>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let host = headers
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    if resolve_tenant(host, "/", &s.cfg.base_domain) != Resolved::Base {
        return error(StatusCode::NOT_FOUND, "not_found", "no such endpoint");
    }
    let generic = "mcp";
    let Some(oidc) = s.oidc.as_ref() else {
        return pages::expired(generic);
    };
    let Some(state) = q.state.as_deref() else {
        return pages::expired(generic);
    };
    let started_here = cookie(&headers, LOGIN_COOKIE)
        .is_some_and(|c| constant_time_eq(c.as_bytes(), forge_store::key_hash(state).as_bytes()));
    if !started_here {
        tracing::info!("sign-in callback from a browser that didn't start it");
        return pages::expired(generic);
    }
    let (tenant_id, data) = match s.store.operator().take_pending_any("login", state).await {
        Ok(Some(v)) => v,
        Ok(None) => return pages::expired(generic),
        Err(e) => {
            tracing::error!(error = %e, "sign-in callback");
            return pages::internal(generic);
        }
    };
    let tenant = match s.store.operator().get_tenant(tenant_id).await {
        Ok(t) if t.status == TenantStatus::Active => t,
        Ok(_) | Err(_) => return pages::expired(generic),
    };
    let name = tenant.name.clone();
    if let Some(e) = q.error.as_deref() {
        tracing::info!(error = %e, tenant = %tenant.slug, "the identity provider refused a sign-in");
        return pages::message(
            StatusCode::FORBIDDEN,
            &name,
            "Sign-in didn't finish",
            "The sign-in was cancelled or refused. Start again from your app.",
        );
    }
    let str_of = |k: &str| {
        data.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let (nonce, verifier) = (str_of("nonce"), str_of("verifier"));
    let Some(code) = q.code.as_deref() else {
        return pages::expired(&name);
    };
    let claims = match oidc.exchange(code, &callback_uri(&s), &verifier).await {
        Ok(id_token) => oidc.verify(&id_token, &nonce).await,
        Err(e) => Err(e),
    };
    let claims = match claims {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, tenant = %tenant.slug, "sign-in rejected");
            return pages::message(
                StatusCode::BAD_REQUEST,
                &name,
                "Sign-in didn't work",
                "The identity provider's answer couldn't be checked. Try again.",
            );
        }
    };
    let op = s.store.operator();
    let identity = match op
        .upsert_identity(
            &claims.iss,
            &claims.sub,
            claims.email.as_deref(),
            claims.name.as_deref(),
        )
        .await
    {
        Ok(i) => i,
        Err(e) => {
            tracing::error!(error = %e, "recording an identity");
            return pages::internal(&name);
        }
    };
    let ts = s.store.tenant(tenant.id);
    match ts
        .member_for_identity(
            &identity,
            Some(&oidc.issuer),
            claims.email.as_deref().filter(|_| claims.email_verified),
        )
        .await
    {
        Ok(Some(_)) => {}
        Ok(None) => return pages::no_access(&name),
        Err(e) => {
            tracing::error!(error = %e, "finding a membership");
            return pages::internal(&name);
        }
    }
    let path_routed = data
        .get("path_routed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let handoff = ts
        .put_pending(
            "handoff",
            &json!({ "identity": identity.id, "next": data.get("next") }),
            Duration::seconds(60),
        )
        .await;
    let code = match handoff {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(error = %e, "handing a sign-in over");
            return pages::internal(&name);
        }
    };
    // Back to the custom domain the sign-in started on, if it still is one.
    let domain = match data.get("domain").and_then(Value::as_str) {
        Some(d) if s.domains.owner(&s, d).await.as_deref() == Some(&tenant.slug) => Some(d),
        _ => None,
    };
    let origin = match domain {
        Some(d) => format!("{}://{d}", s.cfg.public_scheme),
        None if path_routed => path_origin(&s.cfg, &tenant.slug),
        None => public_origin(&s.cfg, &tenant.slug),
    };
    let mut u = match url::Url::parse(&format!("{origin}/auth/handoff")) {
        Ok(u) => u,
        Err(_) => return pages::internal(&name),
    };
    u.query_pairs_mut().append_pair("code", &code);
    let mut r = see_other(u.as_str());
    r.headers_mut()
        .append(SET_COOKIE, login_cookie(&s, path_routed, None));
    r
}

/// Starts a session on `site` and sends the browser on.
async fn start_session(
    s: &HostedState,
    site: &Site,
    identity: Uuid,
    next: Option<&str>,
) -> Response {
    let token = match s
        .store
        .tenant(site.tenant.id)
        .create_session(identity)
        .await
    {
        Ok((t, _)) => t,
        Err(e) => {
            tracing::error!(error = %e, "starting a session");
            return pages::internal(&site.tenant.name);
        }
    };
    let mut r = match landing(site, next) {
        Some(n) => see_other(&n),
        None => home(s, site),
    };
    r.headers_mut()
        .append(SET_COOKIE, site.session_cookie(Some(&token)));
    r
}

#[derive(Deserialize)]
struct CodeQuery {
    code: Option<String>,
}

async fn handoff(State(s): State<HostedState>, site: Site, Query(q): Query<CodeQuery>) -> Response {
    let Some(code) = q.code.as_deref() else {
        return pages::expired(&site.tenant.name);
    };
    let data = match s
        .store
        .tenant(site.tenant.id)
        .take_pending("handoff", code)
        .await
    {
        Ok(Some(d)) => d,
        Ok(None) => return pages::expired(&site.tenant.name),
        Err(e) => {
            tracing::error!(error = %e, "sign-in handoff");
            return pages::internal(&site.tenant.name);
        }
    };
    let Some(identity) = data
        .get("identity")
        .and_then(Value::as_str)
        .and_then(|i| i.parse().ok())
    else {
        return pages::expired(&site.tenant.name);
    };
    start_session(
        &s,
        &site,
        identity,
        data.get("next").and_then(Value::as_str),
    )
    .await
}

#[derive(Deserialize)]
struct EmbedQuery {
    token: Option<String>,
}

async fn embed(State(s): State<HostedState>, site: Site, Query(q): Query<EmbedQuery>) -> Response {
    let name = site.tenant.name.clone();
    let Some(token) = q.token.as_deref() else {
        return pages::expired(&name);
    };
    let ts = s.store.tenant(site.tenant.id);
    let data = match ts.take_pending("embed", token).await {
        Ok(Some(d)) => d,
        Ok(None) => return pages::expired(&name),
        Err(e) => {
            tracing::error!(error = %e, "embed sign-in");
            return pages::internal(&name);
        }
    };
    let field = |k: &str| data.get(k).and_then(Value::as_str);
    let Some(subject) = field("subject") else {
        return pages::expired(&name);
    };
    let identity = match s
        .store
        .operator()
        .upsert_identity(EMBED_ISSUER, subject, field("email"), field("name"))
        .await
    {
        Ok(i) => i,
        Err(e) => {
            tracing::error!(error = %e, "recording an identity");
            return pages::internal(&name);
        }
    };
    let role: Option<MemberRole> = data
        .get("role")
        .cloned()
        .and_then(|r| serde_json::from_value(r).ok());
    let member = match role {
        Some(role) => ts
            .put_identity_member(&identity, role, field("by").unwrap_or("operator:embed"))
            .await
            .map(Some),
        // Without a role, only someone this link already made a member.
        None => ts.member_for_identity(&identity, None, None).await,
    };
    match member {
        Ok(Some(_)) => {}
        Ok(None) => return pages::no_access(&name),
        Err(e) => {
            tracing::error!(error = %e, "embed membership");
            return pages::internal(&name);
        }
    }
    // An embed link's return_to is a site-relative path as the operator's
    // app gave it; put it under this site.
    let next = field("return_to").map(|r| format!("{}{r}", site.prefix()));
    start_session(&s, &site, identity.id, next.as_deref()).await
}

async fn logout(State(s): State<HostedState>, site: Site, headers: HeaderMap) -> Response {
    if let Some(token) = cookie(&headers, site.cookie_name()) {
        if let Err(e) = s.store.tenant(site.tenant.id).delete_session(token).await {
            tracing::error!(error = %e, "signing out");
        }
    }
    let mut r = pages::message(
        StatusCode::OK,
        &site.tenant.name,
        "Signed out",
        "You're signed out.",
    );
    r.headers_mut()
        .append(SET_COOKIE, site.session_cookie(None));
    r
}

/// Who is signed in on this site (for the portal and for checking).
async fn me(State(s): State<HostedState>, site: Site, headers: HeaderMap) -> Response {
    match signed_in(&s, &site, &headers).await {
        Some(who) => Json(json!({
            "tenant": site.tenant.slug,
            "email": who.identity.email,
            "name": who.identity.name,
            "role": who.member.role,
            "csrf": who.csrf,
        }))
        .into_response(),
        None => error(StatusCode::UNAUTHORIZED, "unauthorized", "not signed in"),
    }
}
