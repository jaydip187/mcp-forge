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

use super::brand::base_look;
use super::pages::{Field, Look, Screen, SignInPage};
use super::resolve::{resolve_tenant, Resolved};
use super::signin::{landing, passwords_match, posted, posted_from, see_other, Site};
use super::{canonical_origin, error, pages, HostedState};

/// Accounts one sign-in may check, as each costs a password hash.
const MAX_MATCHES: usize = 5;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/login", get(page).post(submit))
        .route(
            "/login/organization",
            get(organization).post(open_organization),
        )
        .route("/forgot-password", get(forgot))
        .route("/t/{tenant}/login", get(tenant_login))
        .route("/auth/forgot-password", get(tenant_forgot))
        .route("/t/{tenant}/auth/forgot-password", get(tenant_forgot))
}

/// The tenant site someone came from, and the path there to go back to.
/// Everything in it was checked; what didn't hold up is left out.
pub(crate) struct ReturnTo {
    pub site: Site,
    pub next: Option<String>,
}

impl ReturnTo {
    /// Reads `site` (a tenant's slug) and `next` from an address or a form:
    /// anyone may have written them.
    pub async fn from_query(
        s: &HostedState,
        site: Option<&str>,
        next: Option<&str>,
    ) -> Option<Self> {
        let slug = site.filter(|s| forge_core::validate_tenant_slug(s).is_ok())?;
        let tenant = super::mcp::active_tenant(s, slug).await.ok()?;
        let site = Site {
            tenant,
            domain: None,
        };
        let next = landing(&site, next);
        Some(Self { site, next })
    }

    /// What a form keeps to say the same again.
    fn fields(&self) -> Vec<(&'static str, &str)> {
        let mut f = vec![("site", self.site.tenant.slug.as_str())];
        f.extend(self.next.as_deref().map(|n| ("next", n)));
        f
    }
}

/// The full address of the shared sign-in page for someone on `site`, who
/// comes back to `next` there.
pub(crate) fn address(s: &HostedState, site: &Site, next: Option<&str>) -> String {
    let mut q = url::form_urlencoded::Serializer::new(String::new());
    q.append_pair("site", &site.tenant.slug);
    if let Some(n) = next {
        q.append_pair("next", n);
    }
    format!("{}/login?{}", base_origin(s), q.finish())
}

/// Whether `site` has a sign-in page of its own instead of the shared one:
/// its people know the tenant by its own address or look, and may never
/// have heard of mcp-forge.
pub(crate) async fn keeps_own_page(s: &HostedState, site: &Site) -> bool {
    if site.domain.is_some() || super::branding::sets_anything(s, &site.tenant).await {
        return true;
    }
    match s.store.operator().primary_domain(site.tenant.id).await {
        Ok(d) => d.is_some(),
        Err(e) => {
            tracing::error!(error = %e, "reading a tenant's domain");
            false
        }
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
    next: Option<String>,
}

async fn page(
    State(s): State<HostedState>,
    headers: HeaderMap,
    Query(q): Query<PageQuery>,
    site: Result<Site, Response>,
) -> Response {
    if !on_base(&s, &headers) {
        return match site {
            Ok(site) => to_own_sign_in(&site),
            Err(r) => r,
        };
    }
    let back = ReturnTo::from_query(&s, q.site.as_deref(), q.next.as_deref()).await;
    form(&s, StatusCode::OK, back.as_ref(), "", None).await
}

/// A tenant site has no `/login`; its sign-in page is `/auth/login`.
fn to_own_sign_in(site: &Site) -> Response {
    see_other(&format!("{}/auth/login", site.prefix()))
}

async fn tenant_login(site: Site) -> Response {
    to_own_sign_in(&site)
}

/// The other way in: the identity provider when there is one, and after an
/// error (or without one) the tenant's own page, where a name that several
/// tenants share still works.
fn other_way(s: &HostedState, back: Option<&ReturnTo>, failed: bool) -> OtherWay {
    let (question, text, q) = if s.oidc.is_some() && !failed {
        (
            "Organization account?",
            "Sign in with it instead",
            "via=oidc",
        )
    } else {
        (
            "Trouble signing in?",
            "Use your organization's own page",
            "here=1",
        )
    };
    let href = match back {
        None => "/login/organization".to_owned(),
        Some(b) => {
            let mut u = format!("{}/auth/login?{q}", b.site.origin(s));
            if let Some(n) = &b.next {
                u.push_str("&next=");
                u.extend(url::form_urlencoded::byte_serialize(n.as_bytes()));
            }
            u
        }
    };
    OtherWay {
        question,
        text,
        href,
    }
}

struct OtherWay {
    question: &'static str,
    text: &'static str,
    href: String,
}

async fn form(
    s: &HostedState,
    status: StatusCode,
    back: Option<&ReturnTo>,
    login: &str,
    alert: Option<&str>,
) -> Response {
    let other = other_way(s, back, alert.is_some());
    let app = match back {
        Some(b) => super::oauth::waiting_app(s, &b.site, b.next.as_deref()).await,
        None => None,
    };
    pages::sign_in(
        status,
        base_look(s).await,
        &SignInPage {
            action: "/login",
            keep: &back.map(ReturnTo::fields).unwrap_or_default(),
            login,
            alert,
            forgot: "/forgot-password",
            other: Some((other.question, other.text, &other.href)),
            app: app.as_ref().map(|(name, host)| (&**name, &**host)),
        },
    )
}

async fn wrong_site(s: &HostedState) -> Response {
    pages::message(
        StatusCode::FORBIDDEN,
        base_look(s).await,
        "Try again",
        "This form can only be sent from this site. Open the sign-in page and try again.",
        Some(("Go to sign in", "/login")),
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
        return wrong_site(&s).await;
    }
    let Some((f, _)) = posted(&headers, &body) else {
        return super::signin::bad_body();
    };
    let get = |k: &str| f.get(k).map(String::as_str);
    let login = get("login").unwrap_or_default().trim();
    let pw = get("password").unwrap_or_default();
    let back = ReturnTo::from_query(&s, get("site"), get("next")).await;
    let ip = super::oauth::client_ip(peer.ip(), &headers, &s.cfg.trusted_proxies);
    // One entry per username whatever tenant it is in.
    if let Err(wait) = s.sign_in_limits.take(ip, TenantId(Uuid::nil()), login) {
        let secs = super::limits::retry_secs(wait);
        let alert = format!("Too many attempts. Try again in {secs} seconds.");
        let mut r = form(
            &s,
            StatusCode::TOO_MANY_REQUESTS,
            back.as_ref(),
            login,
            Some(&alert),
        )
        .await;
        r.headers_mut().insert(RETRY_AFTER, HeaderValue::from(secs));
        return r;
    }
    match find(&s, back.as_ref(), login, pw).await {
        Ok(Some(found)) => {
            if let Some(b) = back
                .as_ref()
                .filter(|b| b.site.tenant.id != found.tenant.id)
            {
                let waiting = super::oauth::waiting_app(&s, &b.site, b.next.as_deref()).await;
                if let Some((app, _)) = waiting {
                    return other_organization(&s, b, &found.tenant, login, &app).await;
                }
            }
            hand_over(&s, back, &found).await
        }
        Ok(None) => {
            form(
                &s,
                StatusCode::UNAUTHORIZED,
                back.as_ref(),
                login,
                Some(pages::WRONG),
            )
            .await
        }
        Err(e) => {
            tracing::error!(error = %e, "signing in");
            pages::internal(base_look(&s).await)
        }
    }
}

/// An app waits at `back`, but the account is `theirs`: it can't allow the
/// app, and going to their own portal would leave the app waiting unexplained.
async fn other_organization(
    s: &HostedState,
    back: &ReturnTo,
    theirs: &Tenant,
    login: &str,
    app: &str,
) -> Response {
    let esc = crate::oauth_core::escape;
    let (app, own) = (esc(app), esc(&theirs.name));
    let intro = format!(
        "You signed in as <b>{}</b>, which belongs to <b>{own}</b>. \
         {app} is connecting to <b>{}</b>.",
        esc(login),
        esc(&back.site.tenant.name),
    );
    let portal = if s.cfg.portal {
        let href = format!("{}/", canonical_origin(s, theirs).await);
        format!(
            "<p class=\"alt\"><a href=\"{}\">Go to your portal</a></p>",
            esc(&href)
        )
    } else {
        String::new()
    };
    let body = format!(
        "<ul class=\"st\"><li><b>Have an account there?</b>Sign in with it to continue.</li>\
         <li><b>Meant to use {own}?</b>In {app}, connect to the address {own} gave you instead.</li></ul>{}{portal}",
        pages::go(
            "Use a different account",
            &address(s, &back.site, back.next.as_deref())
        ),
    );
    pages::screen(
        StatusCode::FORBIDDEN,
        base_look(s).await,
        Screen {
            title: "That account is for another organization",
            intro: &intro,
            alert: None,
            body: &body,
            help: &[],
            script: false,
        },
    )
}

/// The account someone signed in to.
struct Found {
    tenant: Tenant,
    member_id: Uuid,
    identity: Uuid,
    /// Which password they used: the handoff is only good while it is set.
    proof: String,
}

/// The one account `login` and `pw` are for. An account of the tenant
/// someone came from is tried first and settles it. A lock never makes the
/// password "not fit": that could open another tenant with the same one.
async fn find(
    s: &HostedState,
    back: Option<&ReturnTo>,
    login: &str,
    pw: &str,
) -> Result<Option<Found>, StoreError> {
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
        let fits = passwords_match(pw, vec![h.hash.clone()]).await[0];
        if fits && open(&h) {
            return succeed(s, h, now).await;
        }
        if fits {
            others.clear();
        }
        missed.push(h);
    }
    if missed.is_empty() || !others.is_empty() {
        // With no account at all, one check against a dummy hash.
        let hashes = others.iter().map(|c| c.hash.clone()).collect();
        let fits = passwords_match(pw, hashes).await;
        let (mut right, wrong): (Vec<_>, Vec<_>) =
            others.into_iter().zip(fits).partition(|(_, fits)| *fits);
        match right.len() {
            0 => missed.extend(wrong.into_iter().map(|(c, _)| c)),
            1 if open(&right[0].0) => return succeed(s, right.remove(0).0, now).await,
            1 => missed.extend(right.into_iter().chain(wrong).map(|(c, _)| c)),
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
) -> Result<Option<Found>, StoreError> {
    let ts = s.store.tenant(c.tenant.id);
    ts.note_login(c.member_id, true, now).await?;
    let identity = ts.get_member(c.member_id).await?.identity_id;
    if identity.is_none() {
        tracing::error!(member = %c.member_id, "a password account's member has no identity");
    }
    let proof = forge_store::password_proof(c.hash.as_deref().unwrap_or_default());
    Ok(identity.map(|identity| Found {
        tenant: c.tenant,
        member_id: c.member_id,
        identity,
        proof,
    }))
}

/// Sends the browser to the tenant's site to start a session there: the
/// site they came from when it is this tenant's, else its usual address.
async fn hand_over(s: &HostedState, back: Option<ReturnTo>, found: &Found) -> Response {
    let tenant = &found.tenant;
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
            &json!({
                "identity": found.identity,
                "member": found.member_id,
                "password": found.proof,
                "next": next,
            }),
            Duration::seconds(60),
        )
        .await;
    match code {
        // The code is URL-safe.
        Ok(code) => pages::no_referrer(see_other(&format!("{origin}/auth/handoff?code={code}"))),
        Err(e) => {
            tracing::error!(error = %e, "handing a sign-in over");
            pages::internal(base_look(s).await)
        }
    }
}

// ---- finding the tenant's own page ---------------------------------------------

/// `GET /login/organization`: asks for the tenant, for people who sign in
/// with its identity provider or whose username several tenants share.
async fn organization(State(s): State<HostedState>, headers: HeaderMap) -> Response {
    if !on_base(&s, &headers) {
        return not_found();
    }
    organization_form(&s, StatusCode::OK, "", None).await
}

async fn organization_form(
    s: &HostedState,
    status: StatusCode,
    name: &str,
    error: Option<&str>,
) -> Response {
    let body = format!(
        "<form method=\"post\" action=\"/login/organization\">{}\
         <button class=\"go\">Continue</button></form>\
         <p class=\"alt\"><a href=\"/login\">Back to sign in</a></p>",
        pages::field(
            "Organization short name",
            "organization",
            Field::Text,
            name,
            "It's the last part of your username, like <b>acme</b> in <span class=\"nw\">ravi-acme</span>.",
            error,
            true,
        ),
    );
    pages::screen(
        status,
        base_look(s).await,
        Screen {
            title: "Find your organization",
            intro: "We'll open its own sign-in page.",
            alert: None,
            body: &body,
            help: &[(
                "Don't know it?",
                "Ask your organization's administrator.".into(),
            )],
            script: false,
        },
    )
}

async fn open_organization(
    State(s): State<HostedState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !on_base(&s, &headers) {
        return not_found();
    }
    if !posted_from(&base_origin(&s), &headers) {
        return wrong_site(&s).await;
    }
    let Some((f, _)) = posted(&headers, &body) else {
        return super::signin::bad_body();
    };
    let typed = f.get("organization").map(|n| n.trim()).unwrap_or_default();
    let slug = typed.to_lowercase();
    let tenant = if forge_core::validate_tenant_slug(&slug).is_ok() {
        super::mcp::active_tenant(&s, &slug).await.ok()
    } else {
        None
    };
    match tenant {
        Some(t) => see_other(&format!(
            "{}/auth/login?here=1",
            canonical_origin(&s, &t).await
        )),
        None => {
            organization_form(
                &s,
                StatusCode::UNPROCESSABLE_ENTITY,
                typed,
                Some("We couldn't find that organization."),
            )
            .await
        }
    }
}

// ---- forgotten passwords -------------------------------------------------------

/// Who to ask. Nothing is emailed and nothing is looked up.
async fn forgot(State(s): State<HostedState>, headers: HeaderMap) -> Response {
    if !on_base(&s, &headers) {
        return not_found();
    }
    forgot_page(base_look(&s).await, "/login")
}

async fn tenant_forgot(State(s): State<HostedState>, site: Site) -> Response {
    let look = super::branding::look(&s, &site).await;
    forgot_page(look, &format!("{}/auth/login", site.prefix()))
}

fn forgot_page(look: Look, sign_in: &str) -> Response {
    let body = format!(
        "<ul class=\"st\"><li><b>Ask your organization's administrator</b>\
         They can make you a reset link in the portal.</li>\
         <li><b>Open the link within an hour</b>\
         Choose a new password and you're signed in.</li></ul>{}",
        pages::go("Back to sign in", sign_in)
    );
    pages::screen(
        StatusCode::OK,
        look,
        Screen {
            title: "Forgot your password?",
            intro: "A person resets it for you.",
            alert: None,
            body: &body,
            help: &[(
                "Are you the only administrator?",
                "Ask whoever set this up for you. They can make the link too.".into(),
            )],
            script: false,
        },
    )
}
