//! `/auth/change-password` on a tenant's site: someone signed in with a
//! password account replaces their password.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, State};
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use chrono::Utc;
use forge_store::{LocalAccount, StoreError};
use serde_json::json;

use super::branding::look;
use super::pages::{self, PasswordErrors};
use super::signin::{
    hash_in_background, new_password_errors, passwords_match, posted, see_other, session_token,
    signed_in, Signed, Site,
};
use super::HostedState;
use crate::security::constant_time_eq;

const PATH: &str = "/auth/change-password";

pub fn router() -> Router<HostedState> {
    Router::new()
        .route(PATH, get(page).post(change))
        .route(&format!("/t/{{tenant}}{PATH}"), get(page).post(change))
}

/// The signed-in person and their password account; or what to show someone
/// who isn't signed in, or whose password isn't kept here.
async fn account(
    s: &HostedState,
    site: &Site,
    headers: &HeaderMap,
) -> Result<(Signed, LocalAccount), Box<Response>> {
    let Some(who) = signed_in(s, site, headers).await else {
        return Err(Box::new(super::oauth::sign_in_first(
            site,
            &format!("{}{PATH}", site.prefix()),
        )));
    };
    let ts = s.store.tenant(site.tenant.id);
    match ts.account_for_member(who.member.id).await {
        Ok(Some(a)) if a.has_password => Ok((who, a)),
        Ok(_) => Err(Box::new(pages::message(
            StatusCode::OK,
            look(s, site).await,
            "Change your password",
            "Your organization manages your password. Change it where you sign in to your organization account.",
            Some(("Go back", &format!("{}/", site.prefix()))),
        ))),
        Err(e) => Err(Box::new(failed(s, site, &e).await)),
    }
}

async fn failed(s: &HostedState, site: &Site, e: &StoreError) -> Response {
    tracing::error!(error = %e, "changing a password");
    pages::internal(look(s, site).await)
}

async fn page(State(s): State<HostedState>, site: Site, headers: HeaderMap) -> Response {
    match account(&s, &site, &headers).await {
        Ok((who, a)) => {
            form(
                &s,
                &site,
                &who,
                &a,
                StatusCode::OK,
                None,
                &Default::default(),
            )
            .await
        }
        Err(r) => *r,
    }
}

async fn form(
    s: &HostedState,
    site: &Site,
    who: &Signed,
    a: &LocalAccount,
    status: StatusCode,
    alert: Option<&str>,
    errors: &PasswordErrors,
) -> Response {
    let look = look(s, site).await;
    pages::change_password(
        status,
        look,
        &site.prefix(),
        &who.csrf,
        &a.login,
        alert,
        errors,
    )
}

/// Too many attempts: `secs` to wait.
async fn wait(s: &HostedState, site: &Site, who: &Signed, a: &LocalAccount, secs: u64) -> Response {
    let alert = format!("Too many attempts. Try again in {secs} seconds.");
    let mut r = form(
        s,
        site,
        who,
        a,
        StatusCode::TOO_MANY_REQUESTS,
        Some(&alert),
        &Default::default(),
    )
    .await;
    r.headers_mut().insert(RETRY_AFTER, HeaderValue::from(secs));
    r
}

async fn change(
    State(s): State<HostedState>,
    site: Site,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (who, a) = match account(&s, &site, &headers).await {
        Ok(x) => x,
        Err(r) => return *r,
    };
    let f = posted(&headers, &body).map(|(f, _)| f).unwrap_or_default();
    let sent = |k: &str| f.get(k).map(String::as_str).unwrap_or_default();
    if !constant_time_eq(sent("csrf").as_bytes(), who.csrf.as_bytes()) {
        return pages::message(
            StatusCode::FORBIDDEN,
            look(&s, &site).await,
            "Try again",
            "This form expired. Open it again; your password hasn't changed.",
            Some(("Change password", &format!("{}{PATH}", site.prefix()))),
        );
    }
    let ip = super::oauth::client_ip(peer.ip(), &headers, &s.cfg.trusted_proxies);
    if let Err(d) = s.sign_in_limits.take(ip, site.tenant.id, &a.login) {
        return wait(&s, &site, &who, &a, super::limits::retry_secs(d)).await;
    }
    // A locked account's password isn't even checked.
    let now = Utc::now();
    if let Some(left) = a.locked_until.map(|t| (t - now).num_seconds()) {
        if left > 0 {
            return wait(&s, &site, &who, &a, left.unsigned_abs()).await;
        }
    }
    let ts = s.store.tenant(site.tenant.id);
    let hash = match ts.account_for_login(&a.login).await {
        Ok(found) => found.filter(|(f, _)| f.member_id == a.member_id),
        Err(e) => return failed(&s, &site, &e).await,
    };
    let old = hash.and_then(|(_, h)| h);
    let right = passwords_match(sent("current"), vec![old.clone()]).await[0];
    if !right {
        if let Err(e) = ts.note_login(a.member_id, false, now).await {
            return failed(&s, &site, &e).await;
        }
    }
    let new = sent("password").to_owned();
    let errors = PasswordErrors {
        current: (!right).then(|| "That isn't your current password.".to_owned()),
        password: new_password_errors(&a.login, &site.tenant.slug, &new)
            .errors
            .first()
            .map(|e| pages::password_problem(&e.message)),
        again: (sent("password2") != new).then(|| pages::MISMATCH.to_owned()),
    };
    if errors.any() {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return form(&s, &site, &who, &a, status, None, &errors).await;
    }
    let Some(hash) = hash_in_background(new).await else {
        return pages::internal(look(&s, &site).await);
    };
    let keep = session_token(&site, &headers).unwrap_or_default();
    let old = old.unwrap_or_default();
    match ts.change_password(a.member_id, &old, &hash, keep).await {
        Ok(()) => {}
        // Someone set another one while this was checked.
        Err(StoreError::NotFound(_)) => {
            let errors = PasswordErrors {
                current: Some("Your password was just changed. Use the new one.".to_owned()),
                ..PasswordErrors::default()
            };
            let status = StatusCode::CONFLICT;
            return form(&s, &site, &who, &a, status, None, &errors).await;
        }
        Err(e) => return failed(&s, &site, &e).await,
    }
    if let Err(e) = s
        .store
        .operator()
        .record_audit(
            &format!("person:{}", who.identity.id),
            "member.password_changed",
            Some(site.tenant.id),
            Some(&a.member_id.to_string()),
            &json!({ "login": a.login }),
        )
        .await
    {
        tracing::error!(error = %e, "could not record an audit entry");
    }
    if s.cfg.portal {
        return see_other(&format!("{}/?password=changed", site.prefix()));
    }
    pages::message(
        StatusCode::OK,
        look(&s, &site).await,
        "Password changed",
        "You're still signed in here and signed out everywhere else.",
        None,
    )
}
