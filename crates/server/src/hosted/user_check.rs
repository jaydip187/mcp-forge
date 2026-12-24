//! The user check: a tenant's own system says whether a person exists there
//! before they are added. Its address, signing secret and a test are on the
//! portal's User check page; [`require`] is what every way to add someone
//! asks. Requests go through the egress guard, never follow redirects, and
//! are signed like webhooks.

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use forge_core::{Tenant, ValidationErrors};
use forge_exec_http::egress;
use forge_store::{StoreError, UserCheck};
use serde::Deserialize;
use serde_json::{json, Value};

use super::operator_api::{OpError, OpResult};
use super::portal_api::{Portal, PortalResult};
use super::webhooks::{new_secret, MAX_URL};
use super::HostedState;

/// For the whole exchange. Someone is waiting on the page.
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ANSWER: usize = 16 * 1024;

/// Under the portal API (admins only).
pub fn router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api/user-check");
        r = r
            .route(&p, get(show).put(save).delete(turn_off))
            .route(&format!("{p}/secret"), post(replace_secret))
            .route(&format!("{p}/test"), post(test));
    }
    r
}

/// Refuses `email` unless the tenant's system says that person exists.
/// Passes when the tenant has no check.
pub(crate) async fn require(s: &HostedState, t: &Tenant, email: &str) -> OpResult<()> {
    let Some(c) = s.store.tenant(t.id).user_check().await? else {
        return Ok(());
    };
    match ask(s, t, &c, email).await {
        Ok(true) => Ok(()),
        Ok(false) => {
            Err(ValidationErrors::single("email", format!("{email} isn't in your system.")).into())
        }
        Err(why) => {
            tracing::warn!(tenant = %t.slug, %why, "a user check had no answer");
            Err(OpError::NoAnswer)
        }
    }
}

/// Whether the tenant's system has `email`, or why there's no answer (never
/// anything the system said).
async fn ask(s: &HostedState, t: &Tenant, c: &UserCheck, email: &str) -> Result<bool, String> {
    let url = s.webhooks.check(&c.url)?;
    let secret = s
        .deks
        .provider()
        .unwrap(&c.secret_wrapped, &c.secret_kek)
        .await
        .map_err(|_| "the signing secret could not be read".to_owned())?;
    let body = json!({ "tenant_id": t.id, "tenant": t.slug, "email": email }).to_string();
    let sig = forge_hosted::webhooks::sign(&secret, Utc::now().timestamp(), &body);
    let failed = |e: reqwest::Error| {
        egress::blocked_reason(&e).unwrap_or_else(|| {
            if e.is_timeout() {
                format!("it took longer than {} seconds", TIMEOUT.as_secs())
            } else if e.is_connect() {
                "could not connect".into()
            } else {
                "the request failed".into()
            }
        })
    };
    let mut r = s
        .webhooks
        .client
        .post(url)
        .timeout(TIMEOUT)
        .header("content-type", "application/json")
        .header("user-agent", &s.cfg.user_agent)
        .header("x-forge-signature", sig)
        .body(body)
        .send()
        .await
        .map_err(failed)?;
    if r.status() != reqwest::StatusCode::OK {
        return Err(format!(
            "it answered with status {}, not 200",
            r.status().as_u16()
        ));
    }
    let mut answer = Vec::new();
    while let Some(part) = r.chunk().await.map_err(failed)? {
        if answer.len() + part.len() > MAX_ANSWER {
            return Err("the answer is larger than 16 KiB".into());
        }
        answer.extend_from_slice(&part);
    }
    serde_json::from_slice::<Value>(&answer)
        .ok()
        .and_then(|v| v["exists"].as_bool())
        .ok_or_else(|| r#"the answer isn't {"exists": true} or {"exists": false}"#.into())
}

/// An email address someone typed, trimmed, or what's wrong with it.
pub(crate) fn valid_email(field: &str, typed: Option<&str>) -> Result<String, ValidationErrors> {
    let email = typed.unwrap_or_default().trim();
    let (local, domain) = email.split_once('@').unwrap_or_default();
    if email.len() > 254
        || email.matches('@').count() != 1
        || local.is_empty()
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || email.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ValidationErrors::single(
            field,
            "an email address such as ana@example.com, at most 254 characters",
        ));
    }
    Ok(email.to_owned())
}

fn shown(p: &Portal, url: Option<&str>) -> Value {
    json!({ "url": url, "tenant_id": p.site.tenant.id })
}

async fn show(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.admin()?;
    let c = p.store(&s).user_check().await?;
    Ok(Json(shown(&p, c.as_ref().map(|c| &*c.url))))
}

async fn wrapped(s: &HostedState, secret: &str) -> OpResult<(Vec<u8>, String)> {
    s.deks
        .provider()
        .wrap(secret.as_bytes())
        .await
        .map_err(|e| OpError::Internal(format!("could not wrap the user check secret: {e}")))
}

#[derive(Deserialize)]
struct Save {
    url: String,
}

/// Saves the address. The first time, the answer has the new signing secret,
/// shown only now.
async fn save(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<Save>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let url = b.url.trim();
    let problem = if url.len() > MAX_URL {
        Some("is too long".to_owned())
    } else {
        match s.webhooks.check(url) {
            // An email address goes over it.
            Ok(u) if s.webhooks.policy.block_private && u.scheme() != "https" => {
                Some("must be an https URL".to_owned())
            }
            r => r.err(),
        }
    };
    if let Some(m) = problem {
        return Err(ValidationErrors::single("url", m).into());
    }
    let ts = p.store(&s);
    let mut out = shown(&p, Some(url));
    match ts.put_user_check(url, None).await {
        Err(StoreError::NotFound(_)) => {
            let secret = new_secret();
            let (w, kek) = wrapped(&s, &secret).await?;
            ts.put_user_check(url, Some((&w, &kek))).await?;
            out["secret"] = json!(secret);
        }
        r => r?,
    }
    Ok(Json(out))
}

/// A new signing secret, shown only now. The old one stops at once.
async fn replace_secret(State(s): State<HostedState>, p: Portal) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let ts = p.store(&s);
    let c = ts
        .user_check()
        .await?
        .ok_or(StoreError::NotFound("user check"))?;
    let secret = new_secret();
    let (w, kek) = wrapped(&s, &secret).await?;
    ts.put_user_check(&c.url, Some((&w, &kek))).await?;
    Ok(Json(json!({ "secret": secret })))
}

async fn turn_off(State(s): State<HostedState>, p: Portal) -> PortalResult<StatusCode> {
    p.write()?;
    p.admin()?;
    p.store(&s).delete_user_check().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Test {
    email: Option<String>,
}

/// Asks about `email` without adding anyone.
async fn test(
    State(s): State<HostedState>,
    p: Portal,
    Json(b): Json<Test>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let email = valid_email("email", b.email.as_deref())?;
    let c = p
        .store(&s)
        .user_check()
        .await?
        .ok_or(StoreError::NotFound("user check"))?;
    Ok(Json(match ask(&s, &p.site.tenant, &c, &email).await {
        Ok(exists) => json!({ "exists": exists }),
        Err(reason) => json!({ "exists": null, "reason": reason }),
    }))
}
