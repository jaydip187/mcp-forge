//! The OAuth 2.1 protocol pieces both authorization servers share: the
//! self-hosted one (`authz.rs`) and hosted mode's per-tenant one. Each mode
//! keeps its own routes, sign-in and storage of pending requests; the
//! checks, responses and token issuance live here, over a [`TenantStore`].

use std::future::Future;

use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, LOCATION, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use chrono::Duration;
use forge_exec_http::oauth::pkce_challenge;
use forge_store::{IssuedTokens, OAuthClient, StoreError, TenantStore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::security::constant_time_eq;

pub(crate) const MAX_REDIRECT_URIS: usize = 10;

pub(crate) fn access_ttl() -> Duration {
    Duration::hours(1)
}

pub(crate) fn refresh_ttl() -> Duration {
    Duration::days(30)
}

pub(crate) fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    let mut resp = (
        status,
        Json(json!({ "error": error, "error_description": description })),
    )
        .into_response();
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn server_error() -> Response {
    oauth_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        &crate::faults::internal_message(),
    )
}

/// https anywhere; http only to loopback (native apps); custom schemes for
/// native apps, except ones that run code or read files.
pub(crate) fn redirect_uri_ok(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    if u.fragment().is_some() {
        return false;
    }
    match u.scheme() {
        "https" => u.has_host(),
        "http" => matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        "javascript" | "data" | "file" | "vbscript" | "blob" | "about" => false,
        _ => true,
    }
}

/// What a consent page shows as where the app will send the person: the
/// redirect URI's host, or its scheme for a native app.
pub(crate) fn redirect_host(redirect_uri: &str) -> String {
    url::Url::parse(redirect_uri)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(str::to_owned)
                .or_else(|| Some(u.scheme().to_owned()))
        })
        .unwrap_or_default()
}

// ---- registration --------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct RegisterRequest {
    #[serde(default)]
    redirect_uris: Vec<String>,
    client_name: Option<String>,
    token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    grant_types: Option<Vec<String>>,
}

/// Dynamic client registration (RFC 7591). `allowed_hosts`, when given,
/// limits redirect URIs to those hosts (https only).
pub(crate) async fn register(
    ts: &TenantStore,
    body: &[u8],
    allowed_hosts: Option<&[String]>,
) -> Response {
    let Ok(req) = serde_json::from_slice::<RegisterRequest>(body) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "expected a JSON object",
        );
    };
    if req.redirect_uris.is_empty() || req.redirect_uris.len() > MAX_REDIRECT_URIS {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "give 1 to 10 redirect_uris",
        );
    }
    let host_allowed = |u: &str| match allowed_hosts {
        None => true,
        Some(hosts) => url::Url::parse(u).is_ok_and(|u| {
            u.scheme() == "https"
                && u.host_str()
                    .is_some_and(|h| hosts.iter().any(|a| a.eq_ignore_ascii_case(h)))
        }),
    };
    if let Some(bad) = req
        .redirect_uris
        .iter()
        .find(|u| !redirect_uri_ok(u) || u.len() > 2000 || !host_allowed(u))
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            &format!("redirect URI not allowed: {bad}"),
        );
    }
    let method = req
        .token_endpoint_auth_method
        .unwrap_or_else(|| "client_secret_basic".into());
    if !matches!(
        method.as_str(),
        "none" | "client_secret_post" | "client_secret_basic"
    ) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "token_endpoint_auth_method must be none, client_secret_post or client_secret_basic",
        );
    }
    if let Some(g) = &req.grant_types {
        if g.iter()
            .any(|t| t != "authorization_code" && t != "refresh_token")
        {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "only authorization_code and refresh_token grants are supported",
            );
        }
    }
    let name: String = req
        .client_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("Unnamed client")
        .chars()
        .take(100)
        .collect();
    match ts
        .register_oauth_client(&name, &req.redirect_uris, &method)
        .await
    {
        Ok((client, secret)) => {
            tracing::info!(client = %client.name, "OAuth client registered");
            let mut body = json!({
                "client_id": client.client_id,
                "client_id_issued_at": client.created_at.timestamp(),
                "client_name": client.name,
                "redirect_uris": client.redirect_uris,
                "token_endpoint_auth_method": client.auth_method,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            });
            if let Some(secret) = secret {
                body["client_secret"] = json!(secret);
                body["client_secret_expires_at"] = json!(0);
            }
            (StatusCode::CREATED, Json(body)).into_response()
        }
        Err(StoreError::Conflict(m)) => {
            oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", &m)
        }
        Err(e) => {
            tracing::error!(error = %e, "registering OAuth client");
            server_error()
        }
    }
}

// ---- authorize ---------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct AuthorizeQuery {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub state: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub resource: Option<String>,
}

/// An authorize request that passed every check except who the person is
/// and which project `slug` names.
pub(crate) struct Checked {
    pub client: OAuthClient,
    pub redirect_uri: String,
    pub state: Option<String>,
    pub challenge: String,
    pub slug: String,
}

pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// For requests we can't send back to the client (unknown client or redirect URI).
pub(crate) fn problem_page(message: &str) -> Response {
    let page = format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>Can't connect</title>{}<h1>This app can't connect</h1><p>{}</p>",
        crate::assets::PAGE_CSS,
        escape(message)
    );
    (StatusCode::BAD_REQUEST, Html(page)).into_response()
}

/// The client's redirect URI with `params` and `iss` added.
pub(crate) fn redirect_with(
    redirect_uri: &str,
    params: &[(&str, &str)],
    iss: &str,
) -> Option<String> {
    let mut u = url::Url::parse(redirect_uri).ok()?;
    {
        let mut q = u.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
        q.append_pair("iss", iss);
    }
    Some(u.into())
}

/// Sends an OAuth error back to the client's redirect URI.
pub(crate) fn redirect_error(
    redirect_uri: &str,
    error: &str,
    state: Option<&str>,
    iss: &str,
) -> Response {
    let mut params = vec![("error", error)];
    if let Some(st) = state {
        params.push(("state", st));
    }
    match redirect_with(redirect_uri, &params, iss) {
        Some(u) => (StatusCode::SEE_OTHER, [(LOCATION, u)]).into_response(),
        None => problem_page("The app's redirect URI is invalid."),
    }
}

/// The project a `resource` URL names on this server (`{origin}/mcp/{slug}`).
pub(crate) fn resource_slug<'a>(resource: &'a str, origin: &str) -> Option<&'a str> {
    let rest = resource.strip_prefix(origin)?.strip_prefix("/mcp/")?;
    let slug = rest.trim_end_matches('/');
    (!slug.is_empty() && !slug.contains(['/', '?', '#'])).then_some(slug)
}

/// Why an authorize request goes no further.
pub(crate) enum Refused {
    /// The app is unknown, or where it is: say so on a page.
    Page(std::borrow::Cow<'static, str>),
    /// Sent back to the app with an OAuth error.
    Back(Box<Response>),
}

/// Checks an authorize request against the registered client. `iss` is
/// this authorization server's issuer, which `resource` must be under.
pub(crate) async fn check_authorize(
    ts: &TenantStore,
    q: &AuthorizeQuery,
    iss: &str,
) -> Result<Checked, Refused> {
    let Some(client_id) = q.client_id.as_deref() else {
        return Err(Refused::Page("The request names no client.".into()));
    };
    let client = match ts.get_oauth_client(client_id).await {
        Ok(Some((c, _))) => c,
        Ok(None) => {
            return Err(Refused::Page(
                "This app isn't registered here (unknown client_id).".into(),
            ))
        }
        Err(e) => {
            tracing::error!(error = %e, "authorize");
            return Err(Refused::Page(crate::faults::internal_message().into()));
        }
    };
    let redirect_uri = match q.redirect_uri.as_deref() {
        Some(r) if client.redirect_uris.iter().any(|u| u == r) => r.to_owned(),
        // One registered URI may be implied (OAuth 2.1 still requires an
        // exact match when given).
        None if client.redirect_uris.len() == 1 => client.redirect_uris[0].clone(),
        _ => {
            return Err(Refused::Page(
                "The app's redirect URI doesn't match what it registered.".into(),
            ))
        }
    };
    let state = q.state.as_deref();
    if q.response_type.as_deref() != Some("code") {
        return Err(Refused::Back(Box::new(redirect_error(
            &redirect_uri,
            "unsupported_response_type",
            state,
            iss,
        ))));
    }
    let challenge = match (
        q.code_challenge.as_deref(),
        q.code_challenge_method.as_deref(),
    ) {
        (Some(c), Some("S256")) if (43..=128).contains(&c.len()) => c.to_owned(),
        _ => {
            return Err(Refused::Back(Box::new(redirect_error(
                &redirect_uri,
                "invalid_request",
                state,
                iss,
            ))))
        }
    };
    let Some(slug) = q.resource.as_deref().and_then(|r| resource_slug(r, iss)) else {
        return Err(Refused::Back(Box::new(redirect_error(
            &redirect_uri,
            "invalid_target",
            state,
            iss,
        ))));
    };
    Ok(Checked {
        slug: slug.to_owned(),
        client,
        redirect_uri,
        state: q.state.clone(),
        challenge,
    })
}

/// A code issued after approval, waiting for the token request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct IssuedCode {
    pub client_id: String,
    pub redirect_uri: String,
    pub challenge: String,
    pub project_id: Uuid,
    pub approved_by: Option<String>,
    #[serde(default)]
    pub subject: Option<Uuid>,
}

// ---- token & revoke ----------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct TokenForm {
    grant_type: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    token: Option<String>,
}

/// `client_id` and secret from HTTP Basic, else the form.
fn client_credentials(
    headers: &HeaderMap,
    form: &TokenForm,
) -> (Option<String>, Option<String>, bool) {
    let basic = headers
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Basic "))
        .and_then(|b| decode_basic(b.trim()));
    match basic {
        Some((id, secret)) => (Some(id), Some(secret), true),
        None => (form.client_id.clone(), form.client_secret.clone(), false),
    }
}

pub(crate) fn decode_basic(b64: &str) -> Option<(String, String)> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::new();
    for c in b64.bytes().filter(|&c| c != b'=') {
        let v = T.iter().position(|&t| t == c)? as u32;
        bits = (bits << 6) | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
            bits &= (1 << n) - 1;
        }
    }
    let text = String::from_utf8(out).ok()?;
    let (id, secret) = text.split_once(':')?;
    let dec = |s: &str| {
        url::form_urlencoded::parse(format!("x={s}").as_bytes())
            .next()
            .map(|(_, v)| v.into_owned())
    };
    Some((dec(id)?, dec(secret)?))
}

/// Checks the client's identity. `Err` is the response to send (boxed:
/// a `Response` is large, and the happy path shouldn't carry its size).
async fn authenticate_client(
    ts: &TenantStore,
    headers: &HeaderMap,
    form: &TokenForm,
) -> Result<String, Box<Response>> {
    let (id, secret, via_basic) = client_credentials(headers, form);
    let invalid = || {
        let mut r = oauth_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "unknown client or wrong secret",
        );
        if via_basic {
            r.headers_mut()
                .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Basic"));
        }
        r
    };
    let Some(id) = id else {
        return Err(Box::new(invalid()));
    };
    let (client, secret_hash) = match ts.get_oauth_client(&id).await {
        Ok(Some(c)) => c,
        Ok(None) => return Err(Box::new(invalid())),
        Err(e) => {
            tracing::error!(error = %e, "token: client lookup");
            return Err(Box::new(server_error()));
        }
    };
    if let Some(expected) = secret_hash {
        let ok = secret.is_some_and(|s| {
            constant_time_eq(forge_store::key_hash(&s).as_bytes(), expected.as_bytes())
        });
        if !ok {
            return Err(Box::new(invalid()));
        }
    }
    Ok(client.client_id)
}

fn token_response(t: &IssuedTokens) -> Response {
    let mut resp = Json(json!({
        "access_token": t.access_token,
        "token_type": "Bearer",
        "expires_in": access_ttl().num_seconds(),
        "refresh_token": t.refresh_token,
        "scope": "mcp",
    }))
    .into_response();
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// The token endpoint: authorization code + PKCE, or refresh. The client is
/// authenticated before `take_code` spends a code.
pub(crate) async fn token<F, Fut>(
    ts: &TenantStore,
    headers: &HeaderMap,
    form: &TokenForm,
    take_code: F,
) -> Response
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Option<IssuedCode>>,
{
    let client_id = match authenticate_client(ts, headers, form).await {
        Ok(id) => id,
        Err(r) => return *r,
    };
    let invalid_grant = |why: &str| oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", why);
    let issued = match form.grant_type.as_deref() {
        Some("authorization_code") => {
            let (Some(code), Some(verifier)) =
                (form.code.as_deref(), form.code_verifier.as_deref())
            else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code and code_verifier are required",
                );
            };
            let Some(c) = take_code(code.to_owned()).await else {
                return invalid_grant("the code is unknown, used or expired");
            };
            if c.client_id != client_id {
                return invalid_grant("the code was issued to another client");
            }
            if form
                .redirect_uri
                .as_deref()
                .is_some_and(|r| r != c.redirect_uri)
            {
                return invalid_grant("redirect_uri doesn't match the authorization request");
            }
            if !constant_time_eq(pkce_challenge(verifier).as_bytes(), c.challenge.as_bytes()) {
                return invalid_grant("code_verifier doesn't match the code challenge");
            }
            ts.create_oauth_grant(
                &client_id,
                c.project_id,
                c.approved_by.as_deref(),
                c.subject,
                access_ttl(),
                refresh_ttl(),
            )
            .await
            .map(Some)
        }
        Some("refresh_token") => {
            let Some(refresh) = form.refresh_token.as_deref() else {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "refresh_token is required",
                );
            };
            ts.refresh_oauth_grant(refresh, &client_id, access_ttl(), refresh_ttl())
                .await
        }
        _ => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                "use authorization_code or refresh_token",
            )
        }
    };
    match issued {
        Ok(Some(t)) => token_response(&t),
        Ok(None) => invalid_grant("the refresh token is unknown, expired or revoked"),
        Err(e) => {
            tracing::error!(error = %e, "token");
            server_error()
        }
    }
}

/// Token revocation (RFC 7009).
pub(crate) async fn revoke(ts: &TenantStore, headers: &HeaderMap, form: &TokenForm) -> Response {
    if let Err(r) = authenticate_client(ts, headers, form).await {
        return *r;
    }
    if let Some(t) = form.token.as_deref() {
        if let Err(e) = ts.revoke_oauth_token(t).await {
            tracing::error!(error = %e, "revoke");
            return server_error();
        }
    }
    StatusCode::OK.into_response()
}
