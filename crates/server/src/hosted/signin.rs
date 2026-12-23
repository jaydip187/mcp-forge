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
//! - With a password (tenant admins with a password account): a one-time
//!   link sets it (`/auth/link`), `/auth/password` signs in with it.
//!   Every failure looks the same; attempts are rate limited per address
//!   and per login, and repeated failures lock the account for a while.
//!   The forms are guarded against cross-site posts by their `Origin`.
//!
//! Every route here exists on the tenant's subdomain and under `/t/{tenant}`
//! on the base domain. Sessions live in the tenant's rows, so a session
//! from one tenant is unknown at any other.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::RwLock;

use anyhow::{bail, Context};
use axum::extract::{ConnectInfo, FromRequestParts, Query, State};
use axum::http::header::{CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, RETRY_AFTER, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Duration;
use forge_core::{Identity, Member, MemberRole, Tenant, TenantStatus, ValidationErrors};
use forge_exec_http::oauth::{pkce_challenge, random_token};
use forge_hosted::oidc::{authorize_url, verify_id_token, IdClaims, IdTokenError, Jwks};
use forge_hosted::password::{check_password, hash_password, verify_password};
use forge_store::StoreError;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::branding::look;
use super::pages::{Look, PasswordErrors, SignInPage};
use super::resolve::{resolve_host, resolve_tenant, Resolved};
use super::{error, pages, path_origin, public_origin, safe_path, tenant_origin, HostedState};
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
        let tenant = super::mcp::active_tenant_on(s, &slug, !path_routed && domain.is_none())
            .await
            .map_err(|r| *r)?;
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
    /// The session was started by using a password link.
    pub from_link: bool,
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

/// The session token `headers` carry for `site`.
pub(crate) fn session_token<'a>(site: &Site, headers: &'a HeaderMap) -> Option<&'a str> {
    cookie(headers, site.cookie_name())
}

/// The person signed in on `site`, if any.
pub(crate) async fn signed_in(s: &HostedState, site: &Site, headers: &HeaderMap) -> Option<Signed> {
    signed_in_for(s, site, headers, true).await
}

/// [`signed_in`]; a request that isn't `active` doesn't keep the session
/// alive.
pub(crate) async fn signed_in_for(
    s: &HostedState,
    site: &Site,
    headers: &HeaderMap,
    active: bool,
) -> Option<Signed> {
    let token = session_token(site, headers)?;
    let ts = s.store.tenant(site.tenant.id);
    match ts.session_for(token, active).await {
        Ok(Some((identity, member, csrf, from_link))) => Some(Signed {
            identity,
            member,
            csrf,
            from_link,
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
async fn home(s: &HostedState, site: &Site) -> Response {
    if s.cfg.portal {
        see_other(&format!("{}/", site.prefix()))
    } else {
        pages::signed_in(look(s, site).await)
    }
}

/// A one-time value that was used or is too old: start again.
async fn expired(s: &HostedState, site: &Site) -> Response {
    let sign_in = format!("{}/auth/login", site.prefix());
    pages::no_referrer(pages::expired(look(s, site).await, &sign_in))
}

async fn internal(s: &HostedState, site: &Site) -> Response {
    pages::internal(look(s, site).await)
}

pub(crate) fn see_other(location: &str) -> Response {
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
            .route(&format!("{prefix}/auth/password"), post(password))
            .route(
                &format!("{prefix}/auth/link"),
                get(link_page).post(use_link),
            )
            .route(
                &format!("{prefix}/auth/sign-out-everywhere"),
                post(sign_out_everywhere),
            )
            .route(&format!("{prefix}/auth/me"), get(me));
    }
    r
}

#[derive(Deserialize)]
struct LoginQuery {
    next: Option<String>,
    /// `oidc` starts a sign-in at the identity provider; otherwise the
    /// sign-in page is shown.
    via: Option<String>,
    /// Shows this site's own page even when the tenant uses the shared one.
    here: Option<String>,
    /// Set when a sign-in started on a custom domain (which can't set the
    /// base domain's login cookie) moved to the subdomain to begin.
    domain: Option<String>,
}

/// Where a sign-in started on `site` lands: `next` when it's a path on the
/// site, else the signed-in page.
pub(crate) fn landing(site: &Site, next: Option<&str>) -> Option<String> {
    let next = next.and_then(safe_path)?;
    (next.starts_with(&format!("{}/", site.prefix())) || site.prefix().is_empty())
        .then(|| next.to_owned())
}

/// Goes to the shared sign-in page, or for a tenant that keeps its own,
/// shows it (password form, plus the identity provider when there is one);
/// with `via=oidc` the start of a sign-in at the provider.
async fn login(State(s): State<HostedState>, site: Site, Query(q): Query<LoginQuery>) -> Response {
    // `domain` is only set on the hop from a custom domain to the subdomain,
    // which is always a provider sign-in.
    let to_provider = q.via.as_deref() == Some("oidc") || q.domain.is_some();
    let oidc = match s.oidc.as_ref() {
        Some(o) if to_provider => o,
        _ => {
            let next = landing(&site, q.next.as_deref());
            let own = to_provider || q.here.as_deref() == Some("1");
            if !own && !super::login::keeps_own_page(&s, &site).await {
                return see_other(&super::login::address(&s, &site, next.as_deref()));
            }
            return sign_in_page(&s, &site, StatusCode::OK, next.as_deref(), "", None).await;
        }
    };
    // A custom domain can't set the login cookie for the base domain: begin
    // on the tenant's subdomain, and come back to the domain at the end.
    if let Some(d) = &site.domain {
        let mut u = match url::Url::parse(&format!(
            "{}/auth/login",
            tenant_origin(&s.cfg, &site.tenant)
        )) {
            Ok(u) => u,
            Err(_) => return internal(&s, &site).await,
        };
        u.query_pairs_mut()
            .append_pair("via", "oidc")
            .append_pair("domain", d);
        if let Some(n) = landing(&site, q.next.as_deref()) {
            u.query_pairs_mut().append_pair("next", &n);
        }
        return see_other(u.as_str());
    }
    // Only one of this tenant's verified domains is a place to return to.
    // (Allowed on a path-routed site too: that is where a custom domain's
    // sign-in begins when the tenant's subdomain is off.)
    let back_to = match q.domain.as_deref() {
        Some(d) => match forge_core::normalize_custom_domain(d, &s.cfg.base_domain) {
            Ok(d) if s.domains.owner(&s, &d).await.as_deref() == Some(&site.tenant.slug) => Some(d),
            _ => None,
        },
        None => None,
    };
    // With a return domain, `next` is a path on that domain, not on this site.
    let next = if back_to.is_some() {
        q.next.as_deref().and_then(safe_path).map(str::to_owned)
    } else {
        landing(&site, q.next.as_deref())
    };
    let (nonce, verifier) = (random_token(24), random_token(32));
    let pending = s
        .store
        .tenant(site.tenant.id)
        .put_pending(
            "login",
            &json!({
                "next": next,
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
            return internal(&s, &site).await;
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
    let Some(oidc) = s.oidc.as_ref() else {
        return pages::expired(Look::forge(), "/login");
    };
    let Some(state) = q.state.as_deref() else {
        return pages::expired(Look::forge(), "/login");
    };
    let started_here = cookie(&headers, LOGIN_COOKIE)
        .is_some_and(|c| constant_time_eq(c.as_bytes(), forge_store::key_hash(state).as_bytes()));
    if !started_here {
        tracing::info!("sign-in callback from a browser that didn't start it");
        return pages::expired(Look::forge(), "/login");
    }
    let (tenant_id, data) = match s.store.operator().take_pending_any("login", state).await {
        Ok(Some(v)) => v,
        Ok(None) => return pages::expired(Look::forge(), "/login"),
        Err(e) => {
            tracing::error!(error = %e, "sign-in callback");
            return pages::internal(Look::forge());
        }
    };
    let tenant = match s.store.operator().get_tenant(tenant_id).await {
        Ok(t) if t.status == TenantStatus::Active => t,
        Ok(_) | Err(_) => return pages::expired(Look::forge(), "/login"),
    };
    // This page is on the base address; the tenant's logo is under its path.
    let look = super::branding::look_at(&s, &tenant, &format!("/t/{}", tenant.slug)).await;
    let sign_in = format!("{}/auth/login", tenant_origin(&s.cfg, &tenant));
    if let Some(e) = q.error.as_deref() {
        tracing::info!(error = %e, tenant = %tenant.slug, "the identity provider refused a sign-in");
        return pages::message(
            StatusCode::FORBIDDEN,
            &look,
            "Sign-in didn't finish",
            "The sign-in was cancelled or refused.",
            Some(("Go to sign in", &sign_in)),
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
        return pages::expired(&look, &sign_in);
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
                &look,
                "Sign-in didn't work",
                "The identity provider's answer couldn't be checked. Try again.",
                Some(("Go to sign in", &sign_in)),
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
            return pages::internal(&look);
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
        Ok(None) => return pages::no_access(&look),
        Err(e) => {
            tracing::error!(error = %e, "finding a membership");
            return pages::internal(&look);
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
            return pages::internal(&look);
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
        None => tenant_origin(&s.cfg, &tenant),
    };
    let mut u = match url::Url::parse(&format!("{origin}/auth/handoff")) {
        Ok(u) => u,
        Err(_) => return pages::internal(&look),
    };
    u.query_pairs_mut().append_pair("code", &code);
    let mut r = see_other(u.as_str());
    r.headers_mut()
        .append(SET_COOKIE, login_cookie(&s, path_routed, None));
    r
}

/// A new session on `site` for `identity`: its `Set-Cookie`.
async fn new_session(
    s: &HostedState,
    site: &Site,
    identity: Uuid,
) -> Result<HeaderValue, Box<Response>> {
    new_session_as(s, site, identity, false).await
}

/// [`new_session`], marked when a password link started it.
async fn new_session_as(
    s: &HostedState,
    site: &Site,
    identity: Uuid,
    from_link: bool,
) -> Result<HeaderValue, Box<Response>> {
    let ts = s.store.tenant(site.tenant.id);
    let created = if from_link {
        ts.create_link_session(identity).await
    } else {
        ts.create_session(identity).await
    };
    match created {
        Ok((t, _)) => Ok(site.session_cookie(Some(&t))),
        Err(e) => {
            tracing::error!(error = %e, "starting a session");
            Err(Box::new(internal(s, site).await))
        }
    }
}

/// Starts a session on `site` and sends the browser on.
async fn start_session(
    s: &HostedState,
    site: &Site,
    identity: Uuid,
    next: Option<&str>,
) -> Response {
    let cookie = match new_session(s, site, identity).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    with_session(s, site, cookie, next).await
}

/// Sets the session `cookie` and sends the browser on.
async fn with_session(
    s: &HostedState,
    site: &Site,
    cookie: HeaderValue,
    next: Option<&str>,
) -> Response {
    let mut r = match landing(site, next) {
        Some(n) => see_other(&n),
        None => home(s, site).await,
    };
    r.headers_mut().append(SET_COOKIE, cookie);
    r
}

#[derive(Deserialize)]
struct CodeQuery {
    code: Option<String>,
}

async fn handoff(State(s): State<HostedState>, site: Site, Query(q): Query<CodeQuery>) -> Response {
    let Some(code) = q.code.as_deref() else {
        return expired(&s, &site).await;
    };
    let data = match s
        .store
        .tenant(site.tenant.id)
        .take_pending("handoff", code)
        .await
    {
        Ok(Some(d)) => d,
        Ok(None) => return expired(&s, &site).await,
        Err(e) => {
            tracing::error!(error = %e, "sign-in handoff");
            return internal(&s, &site).await;
        }
    };
    let Some(identity) = data
        .get("identity")
        .and_then(Value::as_str)
        .and_then(|i| i.parse().ok())
    else {
        return expired(&s, &site).await;
    };
    let next = data.get("next").and_then(Value::as_str);
    // From `/login`: only while the password used there is still theirs.
    if let Some(proof) = data.get("password").and_then(Value::as_str) {
        let member = data.get("member").and_then(Value::as_str);
        let Some(member) = member.and_then(|m| m.parse().ok()) else {
            return expired(&s, &site).await;
        };
        let ts = s.store.tenant(site.tenant.id);
        return match ts
            .create_session_for_password(identity, member, proof)
            .await
        {
            Ok(Some((token, _))) => {
                with_session(&s, &site, site.session_cookie(Some(&token)), next).await
            }
            Ok(None) => expired(&s, &site).await,
            Err(e) => {
                tracing::error!(error = %e, "starting a session");
                internal(&s, &site).await
            }
        };
    }
    start_session(&s, &site, identity, next).await
}

#[derive(Deserialize)]
struct EmbedQuery {
    token: Option<String>,
}

async fn embed(State(s): State<HostedState>, site: Site, Query(q): Query<EmbedQuery>) -> Response {
    let Some(token) = q.token.as_deref() else {
        return expired(&s, &site).await;
    };
    let ts = s.store.tenant(site.tenant.id);
    let data = match ts.take_pending("embed", token).await {
        Ok(Some(d)) => d,
        Ok(None) => return expired(&s, &site).await,
        Err(e) => {
            tracing::error!(error = %e, "embed sign-in");
            return internal(&s, &site).await;
        }
    };
    let field = |k: &str| data.get(k).and_then(Value::as_str);
    let Some(subject) = field("subject") else {
        return expired(&s, &site).await;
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
            return internal(&s, &site).await;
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
        Ok(None) => return pages::no_access(look(&s, &site).await),
        Err(e) => {
            tracing::error!(error = %e, "embed membership");
            return internal(&s, &site).await;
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
    let sign_in = format!("{}/auth/login", site.prefix());
    let mut r = pages::signed_out(look(&s, &site).await, &sign_in);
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

// ---- passwords ---------------------------------------------------------------

/// The sign-in page for `site`, keeping `next` (already checked) and the
/// username typed before, with `alert` above the form.
async fn sign_in_page(
    s: &HostedState,
    site: &Site,
    status: StatusCode,
    next: Option<&str>,
    login: &str,
    alert: Option<&str>,
) -> Response {
    let prefix = site.prefix();
    let provider = s.oidc.as_ref().map(|_| {
        let mut u = format!("{prefix}/auth/login?via=oidc");
        if let Some(n) = next {
            u.push_str("&next=");
            u.extend(url::form_urlencoded::byte_serialize(n.as_bytes()));
        }
        u
    });
    let keep: Vec<_> = next.map(|n| ("next", n)).into_iter().collect();
    let app = super::oauth::waiting_app(s, site, next).await;
    pages::sign_in(
        status,
        look(s, site).await,
        &SignInPage {
            action: &format!("{prefix}/auth/password"),
            keep: &keep,
            login,
            alert,
            forgot: &format!("{prefix}/auth/forgot-password"),
            other: provider
                .as_deref()
                .map(|u| ("Organization account?", "Sign in with it instead", u)),
            app: app.as_ref().map(|(name, host)| (&**name, &**host)),
        },
    )
}

/// A posted body's string fields, from JSON or a form, and whether it was
/// JSON; `None` for JSON that isn't an object.
pub(crate) fn posted(headers: &HeaderMap, body: &[u8]) -> Option<(HashMap<String, String>, bool)> {
    if is_json(headers) {
        let v: serde_json::Map<String, Value> = serde_json::from_slice(body).ok()?;
        let f = v
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_owned())))
            .collect();
        Some((f, true))
    } else {
        Some((
            url::form_urlencoded::parse(body).into_owned().collect(),
            false,
        ))
    }
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| {
            c.trim_start()
                .to_ascii_lowercase()
                .starts_with("application/json")
        })
}

/// [`posted_from`] for a form on `site`.
fn from_this_site(s: &HostedState, site: &Site, headers: &HeaderMap) -> bool {
    posted_from(&site.origin(s), headers)
}

/// Whether a post may have come from a page on `origin`, so a form on
/// another site (login CSRF) is refused: `Sec-Fetch-Site` decides when
/// present (`same-origin` or `none`), else `Origin` must be absent or this
/// site's. Clients that send neither (API callers) are let through; they
/// carry no victim's cookies.
pub(crate) fn posted_from(origin: &str, headers: &HeaderMap) -> bool {
    // Browsers that send `Sec-Fetch-Site` are believed first: a page sent
    // with `Referrer-Policy: no-referrer` (the link page) posts its form
    // with `Origin: null`. `same-site` is refused too: other tenants'
    // subdomains are the same site.
    if let Some(fetch_site) = headers.get("sec-fetch-site") {
        return matches!(fetch_site.to_str(), Ok("same-origin" | "none"));
    }
    let Some(sent) = headers.get(ORIGIN) else {
        return true;
    };
    let ours = url::Url::parse(origin).map(|u| u.origin().ascii_serialization());
    matches!((sent.to_str(), ours), (Ok(o), Ok(ours)) if o == ours)
}

async fn cross_site(s: &HostedState, site: &Site, json: bool) -> Response {
    if json {
        error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "this form can only be sent from this site",
        )
    } else {
        pages::message(
            StatusCode::FORBIDDEN,
            look(s, site).await,
            "Try again",
            "This form can only be sent from this site. Open the sign-in page and try again.",
            Some(("Go to sign in", &format!("{}/auth/login", site.prefix()))),
        )
    }
}

pub(crate) fn bad_body() -> Response {
    error(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "send a JSON object or a form",
    )
}

/// The one answer for every failed password sign-in: unknown login, wrong
/// password, no password set yet, or locked.
async fn sign_in_failed(
    s: &HostedState,
    site: &Site,
    json: bool,
    next: Option<&str>,
    login: &str,
) -> Response {
    if json {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "sign_in_failed" })),
        )
            .into_response()
    } else {
        sign_in_page(
            s,
            site,
            StatusCode::UNAUTHORIZED,
            next,
            login,
            Some(pages::WRONG),
        )
        .await
    }
}

/// Whether `pw` is right for each of `hashes` (never, for an account
/// without one). With none to check, does the same work once against a
/// dummy, so the time taken doesn't tell whether an account exists.
pub(crate) async fn passwords_match(pw: &str, hashes: Vec<Option<String>>) -> Vec<bool> {
    let (pw, n) = (pw.to_owned(), hashes.len());
    tokio::task::spawn_blocking(move || {
        if hashes.is_empty() {
            verify_password(&pw, None);
        }
        hashes
            .iter()
            .map(|h| verify_password(&pw, h.as_deref()))
            .collect()
    })
    .await
    .unwrap_or_else(|_| vec![false; n])
}

/// The identity of the admin whose login and password these are, if they
/// are right and the account isn't locked. Unknown logins cost the same
/// Argon2 work as wrong passwords.
async fn password_identity(
    s: &HostedState,
    site: &Site,
    login: &str,
    pw: &str,
) -> Result<Option<Uuid>, StoreError> {
    let ts = s.store.tenant(site.tenant.id);
    let account = if login.is_empty() {
        None
    } else {
        ts.account_for_login(login).await?
    };
    let hash = account.as_ref().and_then(|(_, h)| h.clone());
    let ok = passwords_match(pw, vec![hash]).await[0];
    let Some((account, _)) = account else {
        return Ok(None);
    };
    // One clock for the lock check and the record of this attempt.
    let now = chrono::Utc::now();
    let locked = account.locked_until.is_some_and(|until| until > now);
    if !ok || locked {
        ts.note_login(account.member_id, false, now).await?;
        return Ok(None);
    }
    ts.note_login(account.member_id, true, now).await?;
    let member = ts.get_member(account.member_id).await?;
    if member.identity_id.is_none() {
        tracing::error!(member = %member.id, "a password account's member has no identity");
    }
    Ok(member.identity_id)
}

/// `POST /auth/password` with `login`, `password` and (forms) `next`.
/// A form gets a redirect, JSON gets `{"signed_in": true, "next": …}`;
/// both get the session cookie.
async fn password(
    State(s): State<HostedState>,
    site: Site,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !from_this_site(&s, &site, &headers) {
        return cross_site(&s, &site, is_json(&headers)).await;
    }
    let Some((f, json)) = posted(&headers, &body) else {
        return bad_body();
    };
    let login = f.get("login").map(|l| l.trim()).unwrap_or_default();
    let pw = f.get("password").map(String::as_str).unwrap_or_default();
    let next = landing(&site, f.get("next").map(String::as_str));
    let ip = super::oauth::client_ip(peer.ip(), &headers, &s.cfg.trusted_proxies);
    if let Err(wait) = s.sign_in_limits.take(ip, site.tenant.id, login) {
        let secs = super::limits::retry_secs(wait);
        let mut r = if json {
            error(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_requests",
                format!("too many sign-in attempts; retry in {secs} s"),
            )
        } else {
            let alert = format!("Too many attempts. Try again in {secs} seconds.");
            sign_in_page(
                &s,
                &site,
                StatusCode::TOO_MANY_REQUESTS,
                next.as_deref(),
                login,
                Some(&alert),
            )
            .await
        };
        r.headers_mut().insert(RETRY_AFTER, HeaderValue::from(secs));
        return r;
    }
    let identity = match password_identity(&s, &site, login, pw).await {
        Ok(Some(i)) => i,
        Ok(None) => return sign_in_failed(&s, &site, json, next.as_deref(), login).await,
        Err(e) => {
            tracing::error!(error = %e, "password sign-in");
            return internal(&s, &site).await;
        }
    };
    let cookie = match new_session(&s, &site, identity).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let mut r = if json {
        let to = next.unwrap_or_else(|| format!("{}/", site.prefix()));
        Json(json!({ "signed_in": true, "next": to })).into_response()
    } else {
        match next {
            Some(n) => see_other(&n),
            None => home(&s, &site).await,
        }
    };
    r.headers_mut().append(SET_COOKIE, cookie);
    r
}

#[derive(Deserialize)]
struct LinkQuery {
    token: Option<String>,
}

/// `GET /auth/link?token=`: the page to set a password with. The token is
/// the credential (nothing is emailed): it is never logged here and the
/// page sends no referrer.
async fn link_page(
    State(s): State<HostedState>,
    site: Site,
    Query(q): Query<LinkQuery>,
) -> Response {
    let look = look(&s, &site).await;
    let token = q.token.unwrap_or_default();
    match s.store.tenant(site.tenant.id).link_account(&token).await {
        Ok(Some(account)) => pages::set_password(
            StatusCode::OK,
            &look,
            &site.prefix(),
            &token,
            &account.login,
            account.has_password,
            &PasswordErrors::default(),
        ),
        Ok(None) => pages::link_gone(&look, &format!("{}/auth/login", site.prefix())),
        Err(e) => {
            tracing::error!(error = %e, "opening a password link");
            pages::no_referrer(pages::internal(&look))
        }
    }
}

/// `POST /auth/link` with `token` and `password`: sets the password, uses
/// the link up, and signs the admin in (to the portal). 410 when the link
/// is unknown, used, replaced or expired; 422 for a refused password (the
/// link stays usable).
async fn use_link(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !from_this_site(&s, &site, &headers) {
        return pages::no_referrer(cross_site(&s, &site, is_json(&headers)).await);
    }
    let Some((f, json)) = posted(&headers, &body) else {
        return bad_body();
    };
    let r = set_from_link(&s, &site, &f, json).await;
    pages::no_referrer(r)
}

/// What is wrong with `pw` as the new password of `login` at the tenant
/// `slug`: it can't be the login, nor the name in it before the tenant.
pub(crate) fn new_password_errors(login: &str, slug: &str, pw: &str) -> ValidationErrors {
    let suffix = format!("-{slug}");
    let name = login.strip_suffix(&suffix).unwrap_or_default();
    check_password(pw, login)
        .and_then(|()| check_password(pw, name))
        .err()
        .unwrap_or_default()
}

/// The hash of `pw`, worked out off the async threads; `None` (logged)
/// when that fails.
pub(crate) async fn hash_in_background(pw: String) -> Option<String> {
    match tokio::task::spawn_blocking(move || hash_password(&pw)).await {
        Ok(Ok(h)) => Some(h),
        Ok(Err(e)) => {
            tracing::error!(error = %e, "hashing a password");
            None
        }
        Err(e) => {
            tracing::error!(error = %e, "hashing a password");
            None
        }
    }
}

async fn set_from_link(
    s: &HostedState,
    site: &Site,
    f: &HashMap<String, String>,
    json: bool,
) -> Response {
    let token = f.get("token").map(String::as_str).unwrap_or_default();
    let pw = f.get("password").cloned().unwrap_or_default();
    let ts = s.store.tenant(site.tenant.id);
    let gone = || async {
        if json {
            error(
                StatusCode::GONE,
                "link_gone",
                "this link is no longer valid",
            )
        } else {
            pages::link_gone(
                look(s, site).await,
                &format!("{}/auth/login", site.prefix()),
            )
        }
    };
    let account = match ts.link_account(token).await {
        Ok(Some(a)) => a,
        Ok(None) => return gone().await,
        Err(e) => {
            tracing::error!(error = %e, "using a password link");
            return internal(s, site).await;
        }
    };
    let mut errs = new_password_errors(&account.login, &site.tenant.slug, &pw);
    let refused = errs
        .errors
        .first()
        .map(|e| pages::password_problem(&e.message));
    // Only compared when sent: JSON callers may send one.
    let again = f.get("password2").is_some_and(|p| *p != pw);
    if again {
        errs.push("password2", pages::MISMATCH);
    }
    if !errs.errors.is_empty() {
        if json {
            return super::operator_api::OpError::from(errs).into_response();
        }
        return pages::set_password(
            StatusCode::UNPROCESSABLE_ENTITY,
            look(s, site).await,
            &site.prefix(),
            token,
            &account.login,
            account.has_password,
            &PasswordErrors {
                password: refused,
                again: again.then(|| pages::MISMATCH.to_owned()),
                ..Default::default()
            },
        );
    }
    let Some(hash) = hash_in_background(pw).await else {
        return internal(s, site).await;
    };
    let account = match ts.consume_link(token, &hash).await {
        Ok(a) => a,
        Err(StoreError::NotFound(_)) => return gone().await,
        Err(e) => {
            tracing::error!(error = %e, "using a password link");
            return internal(s, site).await;
        }
    };
    let identity = match ts.get_member(account.member_id).await {
        Ok(m) => m.identity_id,
        Err(e) => {
            tracing::error!(error = %e, "using a password link");
            return internal(s, site).await;
        }
    };
    let Some(identity) = identity else {
        tracing::error!(member = %account.member_id, "a password account's member has no identity");
        return internal(s, site).await;
    };
    if let Err(e) = s
        .store
        .operator()
        .record_audit(
            &format!("person:{identity}"),
            "member.password_set",
            Some(site.tenant.id),
            Some(&account.member_id.to_string()),
            &json!({ "login": account.login }),
        )
        .await
    {
        tracing::error!(error = %e, "could not record an audit entry");
    }
    // Marked, so a reset notice waits for the next sign-in (password,
    // provider or embed) instead of being used up by this session.
    let cookie = match new_session_as(s, site, identity, true).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let mut r = if json {
        Json(json!({ "signed_in": true, "next": format!("{}/", site.prefix()) })).into_response()
    } else {
        match landing(site, None) {
            Some(n) => see_other(&n),
            None => home(s, site).await,
        }
    };
    r.headers_mut().append(SET_COOKIE, cookie);
    r
}

/// `POST /auth/sign-out-everywhere`: ends every session of the signed-in
/// person at this tenant, this one included. Needs the session's CSRF
/// token in `X-CSRF-Token`, like other portal writes.
async fn sign_out_everywhere(
    State(s): State<HostedState>,
    site: Site,
    headers: HeaderMap,
) -> Response {
    let Some(who) = signed_in(&s, &site, &headers).await else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", "not signed in");
    };
    let csrf_ok = headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| constant_time_eq(c.as_bytes(), who.csrf.as_bytes()));
    if !csrf_ok {
        return error(
            StatusCode::FORBIDDEN,
            "csrf",
            "send the session's CSRF token in X-CSRF-Token",
        );
    }
    let ended = match s
        .store
        .tenant(site.tenant.id)
        .delete_sessions_of(who.identity.id)
        .await
    {
        Ok(n) => n,
        Err(e) => {
            tracing::error!(error = %e, "signing out everywhere");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error",
            );
        }
    };
    if let Err(e) = s
        .store
        .operator()
        .record_audit(
            &format!("person:{}", who.identity.id),
            "person.signed_out_everywhere",
            Some(site.tenant.id),
            Some(&who.member.id.to_string()),
            &json!({ "sessions": ended }),
        )
        .await
    {
        tracing::error!(error = %e, "could not record an audit entry");
    }
    let mut r = Json(json!({ "ended": ended })).into_response();
    r.headers_mut()
        .append(SET_COOKIE, site.session_cookie(None));
    r
}
