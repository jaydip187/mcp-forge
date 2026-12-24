//! The user check: the product behind an operator's project says whether a
//! person exists there before anyone in a tenant is given that project. The
//! operator sets the address on the project, with a signing secret and a
//! test; [`require`] is what every way to give someone a project asks.
//! Requests go through the egress guard, never follow redirects, and are
//! signed like webhooks.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use forge_core::{MemberRole, Project, Tenant, TenantId, ValidationErrors};
use forge_exec_http::egress;
use forge_store::managed_projects::Links;
use forge_store::{ProjectCheck, StoreError, UserCheck};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::task::JoinSet;
use uuid::Uuid;

use super::managed_projects::home;
use super::operator_api::{audit, tenant, OpError, OpResult, Operator};
use super::webhooks::{new_secret, MAX_URL};
use super::HostedState;

/// For every product together: they are asked at the same time. Someone is
/// waiting on the page.
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ANSWER: usize = 16 * 1024;

/// Under the operator API, for the operator's own projects.
pub fn router() -> Router<HostedState> {
    Router::new()
        .route(
            "/shared-projects/{id}/user-check",
            get(show).put(save).delete(turn_off),
        )
        .route(
            "/shared-projects/{id}/user-check/secret",
            post(replace_secret),
        )
        .route("/shared-projects/{id}/user-check/test", post(test))
}

/// What someone may use: their role and their projects (`None`: every one).
pub(crate) type Reach<'a> = (MemberRole, &'a Option<Vec<Uuid>>);

/// Whether going from `before` (`None`: not added yet) to `after` gives
/// someone `project`.
fn gains(project: &Uuid, before: Option<Reach>, after: Reach) -> bool {
    let has = |(role, projects): Reach| {
        role == MemberRole::Admin || projects.as_ref().is_none_or(|p| p.contains(project))
    };
    has(after) && !before.is_some_and(has)
}

/// Refuses a change that gives someone a project unless the product behind
/// it says `email` exists there. Projects without a check aren't asked.
pub(crate) async fn require(
    s: &HostedState,
    t: &Tenant,
    email: Option<&str>,
    before: Option<Reach<'_>>,
    after: Reach<'_>,
) -> OpResult<()> {
    let mut checks = s.store.operator().checks_for(t.id).await?;
    checks.retain(|c| gains(&c.project_id, before, after));
    if checks.is_empty() {
        return Ok(());
    }
    let names = |picked: &[&ProjectCheck], or: &str| match picked {
        [rest @ .., last] if !rest.is_empty() => {
            let rest: Vec<_> = rest.iter().map(|c| &*c.project_name).collect();
            format!("{} {or} {}", rest.join(", "), last.project_name)
        }
        _ => picked.iter().map(|c| &*c.project_name).collect(),
    };
    let Some(email) = email else {
        let all: Vec<_> = checks.iter().collect();
        let needs = if all.len() == 1 { "needs" } else { "need" };
        let m = format!("{} {needs} an email for this person.", names(&all, "and"));
        return Err(ValidationErrors::single("email", m).into());
    };
    let mut asking = JoinSet::new();
    for (i, c) in checks.iter().enumerate() {
        let (s, t, email) = (s.clone(), t.clone(), email.to_owned());
        let (slug, check) = (c.source_slug.clone(), c.check.clone());
        asking.spawn(async move { (i, ask(&s, &t, &slug, &check, &email).await) });
    }
    let (mut no, mut silent) = (vec![], vec![]);
    while let Some(done) = asking.join_next().await {
        match done.map_err(|e| OpError::Internal(format!("asking a user check: {e}")))? {
            (_, Ok(true)) => {}
            (i, Ok(false)) => no.push(i),
            (i, Err(why)) => {
                tracing::warn!(tenant = %t.slug, project = %checks[i].source_slug, %why, "a user check had no answer");
                silent.push(i);
            }
        }
    }
    // In the order of their names, not of their answers.
    let picked = |of: &mut Vec<usize>| {
        of.sort_unstable();
        of.iter().map(|i| &checks[*i]).collect::<Vec<_>>()
    };
    let (no, silent) = (picked(&mut no), picked(&mut silent));
    if !no.is_empty() {
        let m = format!("{email} isn't in {}.", names(&no, "or"));
        return Err(ValidationErrors::single("email", m).into());
    }
    if !silent.is_empty() {
        return Err(OpError::NoAnswer(names(&silent, "and")));
    }
    Ok(())
}

/// Whether the product behind `project` has `email` for this tenant, or why
/// there's no answer (never anything the product said).
async fn ask(
    s: &HostedState,
    t: &Tenant,
    project: &str,
    c: &UserCheck,
    email: &str,
) -> Result<bool, String> {
    tokio::time::timeout(TIMEOUT, exchange(s, t, project, c, email))
        .await
        .unwrap_or_else(|_| Err(format!("it took longer than {} seconds", TIMEOUT.as_secs())))
}

async fn exchange(
    s: &HostedState,
    t: &Tenant,
    project: &str,
    c: &UserCheck,
    email: &str,
) -> Result<bool, String> {
    let url = s.webhooks.check(&c.url)?;
    let secret = s
        .deks
        .provider()
        .unwrap(&c.secret_wrapped, &c.secret_kek)
        .await
        .map_err(|_| "the signing secret could not be read".to_owned())?;
    let body = json!({
        "tenant_id": t.id,
        "tenant": t.slug,
        "project": project,
        "email": email,
    })
    .to_string();
    let sig = forge_hosted::webhooks::sign(&secret, Utc::now().timestamp(), &body);
    let failed = |e: reqwest::Error| {
        egress::blocked_reason(&e).unwrap_or_else(|| {
            if e.is_connect() {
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

async fn wrapped(s: &HostedState, secret: &str) -> OpResult<(Vec<u8>, String)> {
    s.deks
        .provider()
        .wrap(secret.as_bytes())
        .await
        .map_err(|e| OpError::Internal(format!("could not wrap the user check secret: {e}")))
}

/// The operator's own tenant and one of its projects.
async fn source(s: &HostedState, id: Uuid) -> OpResult<(TenantId, Project)> {
    let home = home(s).await?.id;
    Ok((home, s.store.tenant(home).get_project(id).await?))
}

async fn shown(s: &HostedState, p: &Project, url: Option<&str>) -> OpResult<Value> {
    let links = s.store.operator().links(Links::OfSource(p.id)).await?;
    Ok(json!({ "url": url, "project": p.slug, "shared_with": links.len() }))
}

async fn show(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
) -> OpResult<Json<Value>> {
    op.need("tenants:read")?;
    let (home, p) = source(&s, id).await?;
    let c = s.store.operator().user_check(home, id).await?;
    Ok(Json(shown(&s, &p, c.as_ref().map(|c| &*c.url)).await?))
}

#[derive(Deserialize)]
struct Save {
    url: String,
}

/// Saves the address. The first time, the answer has the new signing secret,
/// shown only now.
async fn save(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
    Json(b): Json<Save>,
) -> OpResult<Json<Value>> {
    op.need("projects:write")?;
    let (home, p) = source(&s, id).await?;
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
    let secret = new_secret();
    let (w, kek) = wrapped(&s, &secret).await?;
    let first = s
        .store
        .operator()
        .save_user_check(home, id, url, (&w, &kek))
        .await?;
    // Without the address: it may have a key in it.
    audit(&s, &op, "user_check.saved", home, &p.slug, json!({})).await;
    let mut out = shown(&s, &p, Some(url)).await?;
    if first {
        out["secret"] = json!(secret);
    }
    Ok(Json(out))
}

/// A new signing secret, shown only now. The old one stops at once.
async fn replace_secret(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
) -> OpResult<Json<Value>> {
    op.need("projects:write")?;
    let (home, p) = source(&s, id).await?;
    let secret = new_secret();
    let (w, kek) = wrapped(&s, &secret).await?;
    s.store
        .operator()
        .replace_user_check_secret(home, id, &w, &kek)
        .await?;
    audit(
        &s,
        &op,
        "user_check.secret_replaced",
        home,
        &p.slug,
        json!({}),
    )
    .await;
    Ok(Json(json!({ "secret": secret })))
}

async fn turn_off(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
) -> OpResult<StatusCode> {
    op.need("projects:write")?;
    let (home, p) = source(&s, id).await?;
    if s.store.operator().delete_user_check(home, id).await? {
        audit(&s, &op, "user_check.removed", home, &p.slug, json!({})).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Test {
    tenant: String,
    email: Option<String>,
}

/// Asks about `email` in a tenant without adding anyone.
async fn test(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
    Json(b): Json<Test>,
) -> OpResult<Json<Value>> {
    op.need("projects:write")?;
    let (home, p) = source(&s, id).await?;
    let email = valid_email("email", b.email.as_deref())?;
    let t = tenant(&s, &b.tenant).await?;
    let c = s
        .store
        .operator()
        .user_check(home, id)
        .await?
        .ok_or(StoreError::NotFound("user check"))?;
    Ok(Json(match ask(&s, &t, &p.slug, &c, &email).await {
        Ok(exists) => json!({ "exists": exists }),
        Err(reason) => json!({ "exists": null, "reason": reason }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gained_projects() {
        let (x, y) = (Uuid::new_v4(), Uuid::new_v4());
        let (none, only_x, both, all) = (Some(vec![]), Some(vec![x]), Some(vec![x, y]), None);
        let (m, a) = (MemberRole::Member, MemberRole::Admin);
        let of = |before: Option<Reach>, after: Reach| [x, y].map(|p| gains(&p, before, after));
        // Added.
        assert_eq!(of(None, (m, &none)), [false, false]);
        assert_eq!(of(None, (m, &only_x)), [true, false]);
        assert_eq!(of(None, (m, &all)), [true, true]);
        assert_eq!(of(None, (a, &none)), [true, true]);
        // Given more, or every one.
        assert_eq!(of(Some((m, &only_x)), (m, &both)), [false, true]);
        assert_eq!(of(Some((m, &only_x)), (m, &all)), [false, true]);
        assert_eq!(of(Some((m, &only_x)), (a, &only_x)), [false, true]);
        // Nothing new.
        assert_eq!(of(Some((m, &both)), (m, &only_x)), [false, false]);
        assert_eq!(of(Some((m, &all)), (a, &all)), [false, false]);
        assert_eq!(of(Some((a, &only_x)), (m, &all)), [false, false]);
    }
}
