//! One sign-in page for every tenant, at `/login` on the base address.
//!
//! The username says which tenant someone belongs to: it is looked up in
//! every active tenant with the operator role, and the password decides.
//! A session can only be made on the tenant's own site, so a sign-in here
//! ends with the same one-time handoff code a provider sign-in uses.
//! Every failure looks the same and counts toward the account's lockout.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Query, State};
use axum::http::header::{HOST, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use forge_core::{Tenant, TenantId};
use forge_store::StoreError;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::pages::{Look, SignInPage};
use super::resolve::{resolve_tenant, Resolved};
use super::signin::{landing, passwords_match, posted, posted_from, see_other, Site};
use super::{canonical_origin, error, pages, HostedState};

/// Accounts one sign-in may check, as each costs a password hash.
const MAX_MATCHES: usize = 5;

pub fn router() -> Router<HostedState> {
    Router::new().route("/login", get(page).post(submit))
}

/// The tenant site someone came from, and the path there to go back to.
/// Everything in it was checked; what didn't hold up is left out.
pub(crate) struct ReturnTo {
    pub site: Site,
    pub next: Option<String>,
}

impl ReturnTo {
    /// Reads `site` (a tenant's slug), `via` (`path` or `subdomain`) and
    /// `next` from an address or a form: anyone may have written them.
    pub async fn from_query(
        s: &HostedState,
        site: Option<&str>,
        via: Option<&str>,
        next: Option<&str>,
    ) -> Option<Self> {
        let slug = site.filter(|s| forge_core::validate_tenant_slug(s).is_ok())?;
        let path_routed = match via? {
            "path" => true,
            "subdomain" => false,
            _ => return None,
        };
        let tenant = super::mcp::active_tenant_on(s, slug, !path_routed)
            .await
            .ok()?;
        let site = Site {
            tenant,
            path_routed,
            domain: None,
        };
        let next = landing(&site, next);
        Some(Self { site, next })
    }

    /// What a form keeps to say the same again.
    fn fields(&self) -> Vec<(&'static str, &str)> {
        let mut f = vec![
            ("site", self.site.tenant.slug.as_str()),
            ("via", via(&self.site)),
        ];
        f.extend(self.next.as_deref().map(|n| ("next", n)));
        f
    }
}

fn via(site: &Site) -> &'static str {
    if site.path_routed {
        "path"
    } else {
        "subdomain"
    }
}

/// The base address's origin.
pub(crate) fn base_origin(s: &HostedState) -> String {
    format!("{}://{}", s.cfg.public_scheme, s.cfg.base_domain)
}

/// Whether the request is for the base address itself.
fn on_base(s: &HostedState, headers: &HeaderMap) -> bool {
    let host = headers.get(HOST).and_then(|h| h.to_str().ok());
    resolve_tenant(host.unwrap_or_default(), "/", &s.cfg.base_domain) == Resolved::Base
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}

#[derive(Deserialize)]
struct PageQuery {
    site: Option<String>,
    via: Option<String>,
    next: Option<String>,
}

async fn page(
    State(s): State<HostedState>,
    headers: HeaderMap,
    Query(q): Query<PageQuery>,
) -> Response {
    if !on_base(&s, &headers) {
        return not_found();
    }
    let back =
        ReturnTo::from_query(&s, q.site.as_deref(), q.via.as_deref(), q.next.as_deref()).await;
    form(StatusCode::OK, back.as_ref(), "", None)
}

fn form(status: StatusCode, back: Option<&ReturnTo>, login: &str, alert: Option<&str>) -> Response {
    pages::sign_in(
        status,
        Look::forge(),
        &SignInPage {
            action: "/login",
            keep: &back.map(ReturnTo::fields).unwrap_or_default(),
            login,
            alert,
            forgot: "/forgot-password",
            other: None,
            app: None,
        },
    )
}

/// An account the password may be for.
struct Candidate {
    tenant: Tenant,
    member_id: Uuid,
    hash: Option<String>,
    locked_until: Option<DateTime<Utc>>,
}

async fn submit(
    State(s): State<HostedState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !on_base(&s, &headers) {
        return not_found();
    }
    if !posted_from(&base_origin(&s), &headers) {
        return pages::message(
            StatusCode::FORBIDDEN,
            Look::forge(),
            "Try again",
            "This form can only be sent from this site. Open the sign-in page and try again.",
            Some(("Go to sign in", "/login")),
        );
    }
    let Some((f, _)) = posted(&headers, &body) else {
        return super::signin::bad_body();
    };
    let get = |k: &str| f.get(k).map(String::as_str);
    let login = get("login").unwrap_or_default().trim();
    let pw = get("password").unwrap_or_default();
    let back = ReturnTo::from_query(&s, get("site"), get("via"), get("next")).await;
    let ip = super::oauth::client_ip(peer.ip(), &headers, &s.cfg.trusted_proxies);
    // One entry per username whatever tenant it is in.
    if let Err(wait) = s.sign_in_limits.take(ip, TenantId(Uuid::nil()), login) {
        let secs = super::limits::retry_secs(wait);
        let alert = format!("Too many attempts. Try again in {secs} seconds.");
        let mut r = form(
            StatusCode::TOO_MANY_REQUESTS,
            back.as_ref(),
            login,
            Some(&alert),
        );
        r.headers_mut().insert(RETRY_AFTER, HeaderValue::from(secs));
        return r;
    }
    match find(&s, back.as_ref(), login, pw).await {
        Ok(Some((tenant, identity))) => hand_over(&s, back, &tenant, identity).await,
        Ok(None) => form(
            StatusCode::UNAUTHORIZED,
            back.as_ref(),
            login,
            Some(pages::WRONG),
        ),
        Err(e) => {
            tracing::error!(error = %e, "signing in");
            pages::internal(Look::forge())
        }
    }
}

/// The one account `login` and `pw` are for: its tenant and identity. An
/// account of the tenant someone came from is tried first and settles it.
async fn find(
    s: &HostedState,
    back: Option<&ReturnTo>,
    login: &str,
    pw: &str,
) -> Result<Option<(Tenant, Uuid)>, StoreError> {
    let mut here = None;
    if let Some(b) = back.filter(|_| !login.is_empty()) {
        let ts = s.store.tenant(b.site.tenant.id);
        if let Some((a, hash)) = ts.account_for_login(login).await? {
            here = Some(Candidate {
                tenant: b.site.tenant.clone(),
                member_id: a.member_id,
                hash,
                locked_until: a.locked_until,
            });
        }
    }
    let mut others: Vec<Candidate> = if login.is_empty() {
        Vec::new()
    } else {
        s.store
            .operator()
            .accounts_for_login(login, MAX_MATCHES as i64 + 1)
            .await?
            .into_iter()
            .map(|m| Candidate {
                tenant: m.tenant,
                member_id: m.member_id,
                hash: m.hash,
                locked_until: m.locked_until,
            })
            .collect()
    };
    let too_many = others.len() > MAX_MATCHES;
    if too_many {
        others.clear();
    }
    if let Some(h) = &here {
        others.retain(|o| o.tenant.id != h.tenant.id);
    }

    // One clock for the lock checks and the records of this attempt.
    let now = Utc::now();
    let open = |c: &Candidate| c.locked_until.is_none_or(|until| until <= now);
    let mut missed = Vec::new();
    if let Some(h) = here {
        if passwords_match(pw, vec![h.hash.clone()]).await[0] && open(&h) {
            return succeed(s, h, now).await;
        }
        missed.push(h);
    }
    if missed.is_empty() || !others.is_empty() {
        // With no account at all, one check against a dummy hash.
        let hashes = others.iter().map(|c| c.hash.clone()).collect();
        let fits = passwords_match(pw, hashes).await;
        let (mut right, wrong): (Vec<_>, Vec<_>) = others
            .into_iter()
            .zip(fits)
            .partition(|(c, fits)| *fits && open(c));
        match right.len() {
            0 => missed.extend(wrong.into_iter().map(|(c, _)| c)),
            1 => return succeed(s, right.remove(0).0, now).await,
            // The password is right, but not for one tenant: nobody failed.
            _ => {
                tracing::info!("a username and password fit accounts of several tenants");
                return Ok(None);
            }
        }
    }
    for c in missed {
        let ts = s.store.tenant(c.tenant.id);
        ts.note_login(c.member_id, false, now).await?;
    }
    Ok(None)
}

async fn succeed(
    s: &HostedState,
    c: Candidate,
    now: DateTime<Utc>,
) -> Result<Option<(Tenant, Uuid)>, StoreError> {
    let ts = s.store.tenant(c.tenant.id);
    ts.note_login(c.member_id, true, now).await?;
    let identity = ts.get_member(c.member_id).await?.identity_id;
    if identity.is_none() {
        tracing::error!(member = %c.member_id, "a password account's member has no identity");
    }
    Ok(identity.map(|i| (c.tenant, i)))
}

/// Sends the browser to `tenant`'s site to start a session there: the site
/// they came from when it is this tenant's, else its usual address.
async fn hand_over(
    s: &HostedState,
    back: Option<ReturnTo>,
    tenant: &Tenant,
    identity: Uuid,
) -> Response {
    let back = back.filter(|b| b.site.tenant.id == tenant.id);
    let (origin, next) = match back {
        Some(b) => (b.site.origin(s), b.next),
        None => (canonical_origin(s, tenant).await, None),
    };
    let code = s
        .store
        .tenant(tenant.id)
        .put_pending(
            "handoff",
            &json!({ "identity": identity, "next": next }),
            Duration::seconds(60),
        )
        .await;
    match code {
        // The code is URL-safe.
        Ok(code) => pages::no_referrer(see_other(&format!("{origin}/auth/handoff?code={code}"))),
        Err(e) => {
            tracing::error!(error = %e, "handing a sign-in over");
            pages::internal(Look::forge())
        }
    }
}
