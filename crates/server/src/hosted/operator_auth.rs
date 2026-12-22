//! Dashboard cookies are independent of tenant sessions and API credentials.

use std::net::SocketAddr;

use axum::extract::{rejection::JsonRejection, ConnectInfo, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, HOST, ORIGIN, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;

use super::operator_api::{OpError, OpResult, Operator};
use super::{error, HostedState};
use crate::login::{self, limiter};

pub(super) fn router() -> Router<HostedState> {
    Router::new()
        .route("/operator/auth/login", post(sign_in))
        .route("/operator/auth/session", get(session))
        .route("/operator/auth/logout", post(logout))
        .route_layer(axum::middleware::map_response(|mut resp: Response| async {
            resp.headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }))
}

/// Base domain and public scheme are deployment settings. The public port
/// comes from Host, including when TLS terminates at a reverse proxy.
struct Dashboard {
    cookie: String,
    secure: bool,
}

impl Dashboard {
    fn checked(s: &HostedState, headers: &HeaderMap) -> OpResult<Self> {
        if !s.cfg.console || headers.contains_key(AUTHORIZATION) {
            return Err(OpError::SignIn);
        }
        let host = headers
            .get(HOST)
            .and_then(|v| v.to_str().ok())
            .ok_or(OpError::CrossOrigin)?;
        let secure = s.cfg.public_scheme == "https";
        let default_port = if secure { 443 } else { 80 };
        let (name, port) = match host.split_once(':') {
            Some((name, port)) => (name, port.parse::<u16>().map_err(|_| OpError::CrossOrigin)?),
            None => (host, default_port),
        };
        if !name.eq_ignore_ascii_case(&s.cfg.base_domain)
            || headers.get_all(HOST).iter().count() != 1
        {
            return Err(OpError::CrossOrigin);
        }
        // Browsers commonly omit Origin for same-origin GETs. Reject
        // cross-origin fetches even when Origin has been suppressed.
        if headers
            .get_all("sec-fetch-site")
            .iter()
            .any(|site| site != "same-origin" && site != "none")
        {
            return Err(OpError::CrossOrigin);
        }
        if let Some(origin) = headers.get(ORIGIN) {
            let mut expected = format!("{}://{}", s.cfg.public_scheme, s.cfg.base_domain);
            if port != default_port {
                expected.push_str(&format!(":{port}"));
            }
            if origin.as_bytes() != expected.as_bytes()
                || headers.get_all(ORIGIN).iter().count() != 1
            {
                return Err(OpError::CrossOrigin);
            }
        }
        let prefix = if secure { "__Host-" } else { "" };
        Ok(Self {
            cookie: format!("{prefix}mcp_forge_operator_{port}"),
            secure,
        })
    }

    fn session_hash(&self, headers: &HeaderMap) -> Option<String> {
        login::cookie(headers, &self.cookie)
            .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(login::token_hash)
    }

    fn set_cookie(&self, token: &str, age: i64) -> HeaderValue {
        let secure = if self.secure { "; Secure" } else { "" };
        HeaderValue::from_str(&format!(
            "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={age}{secure}",
            self.cookie
        ))
        .expect("cookie is ASCII")
    }
}

/// Dashboard::checked verifies the origin when present. Writes require it.
pub(super) fn require_mutation_headers(headers: &HeaderMap) -> OpResult<()> {
    if !headers.contains_key(ORIGIN) || headers.get(login::CSRF_HEADER).is_none_or(|v| v != "1") {
        return Err(OpError::CrossOrigin);
    }
    Ok(())
}

/// A request that isn't `active` doesn't keep a dashboard session alive.
pub(super) async fn authenticate(
    s: &HostedState,
    headers: &HeaderMap,
    active: bool,
) -> OpResult<Operator> {
    if headers.contains_key(AUTHORIZATION) {
        return Operator::bearer(headers, s).await;
    }
    account(s, headers, active).await
}

async fn account(s: &HostedState, headers: &HeaderMap, active: bool) -> OpResult<Operator> {
    let dashboard = Dashboard::checked(s, headers)?;
    let hash = dashboard.session_hash(headers).ok_or(OpError::SignIn)?;
    let store = s.store.operator();
    let (account, created, seen) = store
        .operator_session(&hash)
        .await?
        .ok_or(OpError::SignIn)?;
    let now = Utc::now();
    if !login::session_live(created, seen, now) {
        store.delete_operator_session(&hash).await?;
        return Err(OpError::SignIn);
    }
    if active && now - seen > login::touch_interval() {
        store.touch_operator_session(&hash).await?;
    }
    Ok(Operator::account(account))
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

async fn sign_in(
    State(s): State<HostedState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<Credentials>, JsonRejection>,
) -> OpResult<Response> {
    let dashboard = Dashboard::checked(&s, &headers)?;
    require_mutation_headers(&headers)?;
    let invalid = || {
        error(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "Wrong username or password.",
        )
    };
    let Ok(Json(credentials)) = body else {
        return Ok(invalid());
    };
    let username = credentials.username.trim();
    let ip = super::oauth::client_ip(peer.ip(), &headers, &s.cfg.trusted_proxies);
    // Don't store arbitrary request bodies as backoff keys.
    let valid_name = login::check_username(username).is_ok();
    let keys = [
        login::user_key(if valid_name { username } else { "" }),
        format!("addr:{ip}"),
    ];
    let store = s.store.operator();
    if let Some(until) = store.operator_locked_until(&keys).await? {
        let wait = until - Utc::now();
        if wait > chrono::Duration::zero() {
            return Ok(login::too_many(wait.num_seconds().max(1) as u64));
        }
    }
    let found = if valid_name && login::check_password(&credentials.password).is_ok() {
        store.operator_credentials(username).await?
    } else {
        None
    };
    let verified = login::verify_blocking(
        credentials.password,
        found.as_ref().map(|(_, phc)| phc.clone()),
    )
    .await;
    let now = Utc::now();
    let Some((id, phc)) = found.filter(|_| verified) else {
        store
            .record_operator_failure(&keys, now - limiter::forget_after(), |entry| {
                let key = entry.key.clone();
                limiter::Limiter::for_key(&key).fail(Some(entry), &key, now)
            })
            .await?;
        return Ok(invalid());
    };
    let token = login::new_token();
    store
        .purge_operator_sessions(now - login::max_lifetime(), now - login::idle_timeout())
        .await?;
    let Some(account) = store
        .start_operator_session(id, &phc, &login::token_hash(&token), &keys)
        .await?
    else {
        return Ok(invalid());
    };
    let mut resp = Operator::account(account).identity(&s).into_response();
    resp.headers_mut().insert(
        SET_COOKIE,
        dashboard.set_cookie(&token, login::max_lifetime().num_seconds()),
    );
    Ok(resp)
}

async fn session(State(s): State<HostedState>, headers: HeaderMap) -> OpResult<Response> {
    Ok(account(&s, &headers, true)
        .await?
        .identity(&s)
        .into_response())
}

async fn logout(State(s): State<HostedState>, headers: HeaderMap) -> OpResult<Response> {
    let dashboard = Dashboard::checked(&s, &headers)?;
    require_mutation_headers(&headers)?;
    if let Some(hash) = dashboard.session_hash(&headers) {
        s.store.operator().delete_operator_session(&hash).await?;
    }
    Ok((
        StatusCode::NO_CONTENT,
        [(SET_COOKIE, dashboard.set_cookie("", 0))],
    )
        .into_response())
}
