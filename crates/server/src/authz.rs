//! mcp-forge as the OAuth 2.1 authorization server for its own `/mcp`
//! endpoints (MCP authorization spec), so clients such as claude.ai custom
//! connectors can connect by signing in instead of pasting a key.
//!
//! - Discovery: `/.well-known/oauth-protected-resource/mcp/{slug}` (RFC 9728)
//!   and `/.well-known/oauth-authorization-server` (RFC 8414).
//! - Clients register themselves at `/oauth/register` (RFC 7591).
//! - `/oauth/authorize` checks the request, then hands the browser to the
//!   web UI's consent page (`#/oauth/consent/{id}`), where a signed-in user
//!   approves. The session cookie is `SameSite=Strict`, so it isn't sent on
//!   the cross-site arrival, but the consent page's own `/api` calls carry it.
//! - `/oauth/token`: authorization code + PKCE (S256 only) and refresh
//!   (rotating). `/oauth/revoke` (RFC 7009).
//! - Each grant covers one project (the `resource` the client asked for).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration as StdDuration, Instant};

use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::header::{HOST, LOCATION};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use forge_exec_http::oauth::random_token;
use forge_store::{OAuthGrant, StoreError};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::api::{ApiError, ApiPath};
use crate::login::CurrentUser;
use crate::oauth_core::{self, redirect_error, AuthorizeQuery, IssuedCode, TokenForm};
#[cfg(test)]
use crate::oauth_core::{decode_basic, redirect_uri_ok, resource_slug};
use crate::AppState;

/// How long a consent page stays valid, and an issued code.
const REQUEST_TTL: StdDuration = StdDuration::from_secs(10 * 60);
const CODE_TTL: StdDuration = StdDuration::from_secs(5 * 60);
const MAX_PENDING: usize = 1_000;
/// Client ID documents fetched for the whole server.
const DOCS_PER_SERVER: (u32, StdDuration) = (60, StdDuration::from_secs(60));

/// An authorize request waiting for someone to approve it.
#[derive(Clone)]
struct PendingRequest {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    state: Option<String>,
    challenge: String,
    project_id: Uuid,
    /// The site of the app's client ID document, when it has one.
    app_site: Option<String>,
    started: Instant,
}

/// A code issued after approval, waiting for the token request.
struct HeldCode {
    code: IssuedCode,
    issued: Instant,
}

/// Consent requests and codes, in memory (a restart just means signing in again).
#[derive(Default)]
pub struct Authz {
    requests: Mutex<HashMap<String, PendingRequest>>,
    codes: Mutex<HashMap<String, HeldCode>>,
    doc_limits: oauth_core::RegisterLimits,
}

impl Authz {
    fn add_request(&self, id: String, r: PendingRequest) {
        let mut m = self.requests.lock().expect("authz requests poisoned");
        m.retain(|_, r| r.started.elapsed() < REQUEST_TTL);
        if m.len() < MAX_PENDING {
            m.insert(id, r);
        }
    }

    fn request(&self, id: &str) -> Option<PendingRequest> {
        let m = self.requests.lock().expect("authz requests poisoned");
        m.get(id)
            .filter(|r| r.started.elapsed() < REQUEST_TTL)
            .cloned()
    }

    fn take_request(&self, id: &str) -> Option<PendingRequest> {
        let r = self
            .requests
            .lock()
            .expect("authz requests poisoned")
            .remove(id)?;
        (r.started.elapsed() < REQUEST_TTL).then_some(r)
    }

    fn add_code(&self, code: String, c: HeldCode) {
        let mut m = self.codes.lock().expect("authz codes poisoned");
        m.retain(|_, c| c.issued.elapsed() < CODE_TTL);
        m.insert(code, c);
    }

    fn take_code(&self, code: &str) -> Option<IssuedCode> {
        let c = self
            .codes
            .lock()
            .expect("authz codes poisoned")
            .remove(code)?;
        (c.issued.elapsed() < CODE_TTL).then_some(c.code)
    }
}

/// `scheme://host` as the client reached this server.
pub fn origin(headers: &HeaderMap) -> String {
    let host = headers
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost");
    let https = headers
        .get("x-forwarded-proto")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"));
    format!("{}://{host}", if https { "https" } else { "http" })
}

/// Where a client finds out how to sign in for `slug` (sent in 401s).
pub fn resource_metadata_url(headers: &HeaderMap, slug: &str) -> String {
    format!(
        "{}/.well-known/oauth-protected-resource/mcp/{slug}",
        origin(headers)
    )
}

/// Public endpoints (no cookies, so any origin may call them).
pub fn public_router() -> Router<AppState> {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource/mcp/{slug}",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route("/oauth/register", post(register))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .layer(tower_http::cors::CorsLayer::permissive())
        // Browser navigation, not fetched cross-origin.
        .route("/oauth/authorize", get(authorize))
}

/// Consent and connected apps, for the signed-in web UI.
pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/oauth/requests/{id}", get(consent_info))
        .route("/oauth/requests/{id}/approve", post(approve))
        .route("/oauth/requests/{id}/deny", post(deny))
        .route("/projects/{project_id}/connected-apps", get(list_grants))
        .route(
            "/projects/{project_id}/connected-apps/{grant_id}",
            delete(delete_grant),
        )
}

// ---- discovery ---------------------------------------------------------------

async fn protected_resource(
    State(s): State<AppState>,
    headers: HeaderMap,
    axum::extract::Path(slug): axum::extract::Path<String>,
) -> Response {
    match s.store.local().get_project_by_slug(&slug).await {
        Ok(_) => {}
        Err(StoreError::NotFound(_)) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::error!(error = %e, "protected resource metadata");
            return crate::security::internal_error();
        }
    }
    let o = origin(&headers);
    Json(json!({
        "resource": format!("{o}/mcp/{slug}"),
        "authorization_servers": [o],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["mcp"],
        "resource_name": format!("mcp-forge project {slug}"),
    }))
    .into_response()
}

async fn authorization_server(State(s): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let o = origin(&headers);
    let mut doc = json!({
        "issuer": o,
        "authorization_endpoint": format!("{o}/oauth/authorize"),
        "token_endpoint": format!("{o}/oauth/token"),
        "registration_endpoint": format!("{o}/oauth/register"),
        "revocation_endpoint": format!("{o}/oauth/revoke"),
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

// ---- registration --------------------------------------------------------------

async fn register(State(s): State<AppState>, body: axum::body::Bytes) -> Response {
    oauth_core::register(&s.store.local(), &body, None).await
}

// ---- authorize ---------------------------------------------------------------

async fn authorize(
    State(s): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<AuthorizeQuery>,
) -> Response {
    let iss = origin(&headers);
    let ts = s.store.local();
    let docs = oauth_core::Documents {
        docs: s.client_docs.as_deref(),
        limits: &s.authz.doc_limits,
        counted: &oauth_core::fetch_counters(
            Some(peer.ip()),
            ("doc-server".to_owned(), DOCS_PER_SERVER),
        ),
        allowed_hosts: None,
    };
    let c = match oauth_core::check_authorize(&ts, &q, &iss, &docs).await {
        Ok(c) => c,
        Err(oauth_core::Refused::Back(r)) => return *r,
        Err(oauth_core::Refused::Page(why)) => return oauth_core::problem_page(&why),
    };
    let project = match ts.get_project_by_slug(&c.slug).await {
        Ok(p) => p,
        Err(_) => {
            return redirect_error(&c.redirect_uri, "invalid_target", c.state.as_deref(), &iss)
        }
    };
    let id = random_token(24);
    s.authz.add_request(
        id.clone(),
        PendingRequest {
            client_id: c.client.client_id,
            client_name: c.client.name,
            redirect_uri: c.redirect_uri,
            state: c.state,
            challenge: c.challenge,
            project_id: project.id,
            app_site: c.app_site,
            started: Instant::now(),
        },
    );
    (
        StatusCode::SEE_OTHER,
        [(LOCATION, format!("/#/oauth/consent/{id}"))],
    )
        .into_response()
}

// ---- consent (web UI) --------------------------------------------------------

/// Approving an app for a project needs write on it.
async fn ensure_write(
    s: &AppState,
    user: Option<&Extension<CurrentUser>>,
    project_id: Uuid,
) -> Result<(), ApiError> {
    let user = user.map(|Extension(u)| u);
    if crate::permissions::access(&s.store, user, project_id).await?
        == Some(forge_store::Access::Write)
    {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

async fn consent_info(
    State(s): State<AppState>,
    user: Option<Extension<CurrentUser>>,
    ApiPath(id): ApiPath<String>,
) -> Result<Json<Value>, ApiError> {
    let r = s
        .authz
        .request(&id)
        .ok_or(ApiError::Store(StoreError::NotFound("sign-in request")))?;
    ensure_write(&s, user.as_ref(), r.project_id).await?;
    let project = s.store.local().get_project(r.project_id).await?;
    let redirect_host = oauth_core::redirect_host(&r.redirect_uri);
    Ok(Json(json!({
        "client_name": r.client_name,
        "redirect_host": redirect_host,
        "app_site": r.app_site,
        "local": oauth_core::is_local(&r.redirect_uri),
        "project": { "id": project.id, "name": project.name, "slug": project.slug },
    })))
}

fn decider(user: Option<Extension<CurrentUser>>) -> Option<String> {
    user.map(|Extension(u)| u.user.username)
}

async fn approve(
    State(s): State<AppState>,
    headers: HeaderMap,
    user: Option<Extension<CurrentUser>>,
    ApiPath(id): ApiPath<String>,
) -> Result<Json<Value>, ApiError> {
    let pending = s
        .authz
        .request(&id)
        .ok_or(ApiError::Store(StoreError::NotFound("sign-in request")))?;
    ensure_write(&s, user.as_ref(), pending.project_id).await?;
    let r = s
        .authz
        .take_request(&id)
        .ok_or(ApiError::Store(StoreError::NotFound("sign-in request")))?;
    let code = random_token(32);
    s.authz.add_code(
        code.clone(),
        HeldCode {
            code: IssuedCode {
                client_id: r.client_id,
                redirect_uri: r.redirect_uri.clone(),
                challenge: r.challenge,
                project_id: r.project_id,
                approved_by: decider(user),
                subject: None,
            },
            issued: Instant::now(),
        },
    );
    let mut u = url::Url::parse(&r.redirect_uri)
        .map_err(|_| ApiError::BadRequest("the app's redirect URI is invalid".into()))?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("code", &code);
        if let Some(st) = &r.state {
            q.append_pair("state", st);
        }
        q.append_pair("iss", &origin(&headers));
    }
    Ok(Json(json!({ "redirect": u.as_str() })))
}

async fn deny(
    State(s): State<AppState>,
    headers: HeaderMap,
    user: Option<Extension<CurrentUser>>,
    ApiPath(id): ApiPath<String>,
) -> Result<Json<Value>, ApiError> {
    let pending = s
        .authz
        .request(&id)
        .ok_or(ApiError::Store(StoreError::NotFound("sign-in request")))?;
    ensure_write(&s, user.as_ref(), pending.project_id).await?;
    let r = s
        .authz
        .take_request(&id)
        .ok_or(ApiError::Store(StoreError::NotFound("sign-in request")))?;
    let resp = redirect_error(
        &r.redirect_uri,
        "access_denied",
        r.state.as_deref(),
        &origin(&headers),
    );
    let location = resp
        .headers()
        .get(LOCATION)
        .and_then(|l| l.to_str().ok())
        .unwrap_or("/")
        .to_owned();
    Ok(Json(json!({ "redirect": location })))
}

// ---- token & revoke ----------------------------------------------------------

async fn token(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    let authz = s.authz.clone();
    oauth_core::token(&s.store.local(), &headers, &form, |code| async move {
        authz.take_code(&code)
    })
    .await
}

async fn revoke(
    State(s): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    oauth_core::revoke(&s.store.local(), &headers, &form).await
}

// ---- connected apps (web UI) -------------------------------------------------

async fn list_grants(
    State(s): State<AppState>,
    ApiPath(project_id): ApiPath<Uuid>,
) -> Result<Json<Vec<OAuthGrant>>, ApiError> {
    Ok(Json(s.store.local().list_oauth_grants(project_id).await?))
}

async fn delete_grant(
    State(s): State<AppState>,
    ApiPath((project_id, grant_id)): ApiPath<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    s.store
        .local()
        .delete_oauth_grant(project_id, grant_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "../tests/unit/authz.rs"]
mod tests;
