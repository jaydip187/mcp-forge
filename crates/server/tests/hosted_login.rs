//! The one sign-in page for every tenant, at `/login`.

mod hosted_common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use hosted_common::accounts::{me, post, sign_in, site, uniq, LOGIN, PW};
use hosted_common::browser::{Browser, Page};
use hosted_common::mock_idp::MockIdp;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::json;

const WRONG: &str = "match. Check both and try again.";

async fn start() -> Option<Hosted> {
    Hosted::start(env!("CARGO_CRATE_NAME"), false).await
}

fn refused(p: &Page) {
    assert_eq!(p.status, 401, "{}", p.body);
    assert!(p.body.contains(WRONG), "{}", p.body);
    assert!(p.location.is_none());
}

/// Follows a finished sign-in to the end of the handoff.
async fn hand_over(b: &Browser, p: &Page, origin: &str) -> Page {
    assert_eq!(p.status, 303, "{}", p.body);
    let to = p.location.as_deref().unwrap();
    assert!(
        to.starts_with(&format!("{origin}/auth/handoff?code=")),
        "{to}"
    );
    let r = b.get(to).await;
    assert_eq!(r.status, 303, "{}", r.body);
    r
}

#[tokio::test]
async fn admin_lands_in_their_tenant() {
    let Some(h) = start().await else { return };
    // On a subdomain, a path, and a custom domain.
    let (sub, _) = h.admin().await;
    let (path, _) = h.admin().await;
    let (own, _) = h.admin().await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{path}"),
        json!({ "subdomain_enabled": false }),
    )
    .await;
    let d = h.domain(&own).await;
    for (t, origin) in [
        (&sub, site(&sub)),
        (&path, format!("https://{BASE}/t/{path}")),
        (&own, format!("https://{d}")),
    ] {
        let b = Browser::with_hosts(&h, &[t], &[&d]);
        let page = b.get(LOGIN).await;
        assert_eq!(page.status, 200);
        assert!(page.body.contains("action=\"/login\""), "{}", page.body);
        let r = sign_in(&b, &format!("ann-{t}"), PW).await;
        let r = hand_over(&b, &r, &origin).await;
        assert_eq!(r.location.unwrap(), format!("{origin}/"));
        let (status, v) = me(&b, &origin).await;
        assert_eq!((status, v["tenant"].as_str()), (200, Some(t.as_str())));
        assert_eq!(v["role"], "admin");
    }
}

#[tokio::test]
async fn every_failure_is_identical() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let (off, _) = h.admin().await;
    h.person(&t, &format!("new-{t}"), None).await;
    let lock = h.person(&t, &format!("lock-{t}"), Some(PW)).await;
    let ts = h.state.store.tenant(lock.tenant);
    for _ in 0..5 {
        ts.note_login(lock.member, false, chrono::Utc::now())
            .await
            .unwrap();
    }
    h.ok(
        Method::POST,
        &format!("/tenants/{off}/suspend"),
        serde_json::Value::Null,
    )
    .await;
    let b = Browser::new(&h, &[&t]);
    let mut seen = Vec::new();
    for (login, pw) in [
        (format!("nobody-{t}"), PW),
        (format!("ann-{t}"), "wrong password here"),
        (format!("new-{t}"), PW),
        (format!("lock-{t}"), PW),
        (format!("ann-{off}"), PW),
    ] {
        let p = sign_in(&b, &login, pw).await;
        refused(&p);
        assert!(!p.headers.contains_key("set-cookie"));
        let mut names: Vec<_> = p.headers.keys().map(|k| k.to_string()).collect();
        names.sort();
        seen.push((names, p.body.replace(&login, "NAME")));
    }
    for s in &seen[1..] {
        assert_eq!(*s, seen[0]);
    }
}

#[tokio::test]
async fn lockout_counts_across_both_forms() {
    let Some(h) = start().await else { return };
    let (t, ann) = h.admin().await;
    let login = format!("ann-{t}");
    let b = Browser::new(&h, &[&t]);
    for _ in 0..3 {
        refused(&sign_in(&b, &login, "wrong password here").await);
    }
    let own = format!("{}/auth/password", site(&t));
    for _ in 0..2 {
        let f = [("login", login.as_str()), ("password", "wrong again now")];
        assert_eq!(post(&b, &own, &f).await.status, 401);
    }
    assert_eq!(h.failures(ann).await, (0, true));
    refused(&sign_in(&b, &login, PW).await);
}

#[tokio::test]
async fn success_clears_the_count() {
    let Some(h) = start().await else { return };
    let (t, ann) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    refused(&sign_in(&b, &format!("ann-{t}"), "wrong password here").await);
    assert_eq!(h.failures(ann).await, (1, false));
    assert_eq!(sign_in(&b, &format!("ann-{t}"), PW).await.status, 303);
    assert_eq!(h.failures(ann).await, (0, false));
}

#[tokio::test]
async fn shared_name_one_fits_or_none() {
    let Some(h) = start().await else { return };
    let ((a, _), (z, _)) = (h.admin().await, h.admin().await);
    let name = uniq("shared");
    let pa = h.person(&a, &name, Some(PW)).await;
    let pz = h.person(&z, &name, Some("another fine password")).await;
    let b = Browser::new(&h, &[&a, &z]);
    refused(&sign_in(&b, &name, "neither of the two").await);
    assert_eq!(h.failures(pa.member).await, (1, false));
    assert_eq!(h.failures(pz.member).await, (1, false));
    let r = sign_in(&b, &name, "another fine password").await;
    hand_over(&b, &r, &site(&z)).await;
    assert_eq!(me(&b, &site(&z)).await.1["tenant"], z.as_str());
    assert_eq!(me(&b, &site(&a)).await.0, 401);
}

#[tokio::test]
async fn shared_name_two_fit() {
    let Some(h) = start().await else { return };
    let ((a, _), (z, _)) = (h.admin().await, h.admin().await);
    let name = uniq("shared");
    let pa = h.person(&a, &name, Some(PW)).await;
    let pz = h.person(&z, &name, Some(PW)).await;
    let b = Browser::new(&h, &[&a, &z]);
    refused(&sign_in(&b, &name, PW).await);
    assert_eq!(h.failures(pa.member).await, (0, false));
    assert_eq!(h.failures(pz.member).await, (0, false));
    // Coming from one of them settles it.
    let from = [
        ("login", name.as_str()),
        ("password", PW),
        ("site", &z),
        ("via", "subdomain"),
    ];
    let r = post(&b, LOGIN, &from).await;
    hand_over(&b, &r, &site(&z)).await;
}

/// Five wrong passwords on their own tenant's page.
async fn lock(b: &Browser, t: &str, login: &str) {
    let own = format!("{}/auth/password", site(t));
    for _ in 0..5 {
        let f = [("login", login), ("password", "wrong password here")];
        assert_eq!(post(b, &own, &f).await.status, 401);
    }
}

#[tokio::test]
async fn a_locked_account_never_opens_another_tenant() {
    let Some(h) = start().await else { return };
    let ((a, _), (z, _)) = (h.admin().await, h.admin().await);
    let name = uniq("shared");
    let pa = h.person(&a, &name, Some(PW)).await;
    let pz = h.person(&z, &name, Some(PW)).await;
    let b = Browser::new(&h, &[&a, &z]);
    lock(&b, &a, &name).await;
    assert!(h.failures(pa.member).await.1);
    // The password still fits both, so it doesn't say which tenant is meant.
    refused(&sign_in(&b, &name, PW).await);
    // Coming from the locked one, it is that one, and it is locked.
    let from = [
        ("login", name.as_str()),
        ("password", PW),
        ("site", &a),
        ("via", "subdomain"),
    ];
    refused(&post(&b, LOGIN, &from).await);
    assert_eq!(h.failures(pz.member).await, (0, false));
}

#[tokio::test]
async fn shared_name_six_matches() {
    let Some(h) = start().await else { return };
    let name = uniq("shared");
    let mut all = Vec::new();
    for i in 0..6 {
        let (t, _) = h.admin().await;
        let pw = format!("password number {i} here");
        all.push((h.person(&t, &name, Some(&pw)).await, t, pw));
    }
    let slugs: Vec<&str> = all.iter().map(|a| a.1.as_str()).collect();
    let b = Browser::new(&h, &slugs);
    refused(&sign_in(&b, &name, &all[2].2).await);
    for (p, ..) in &all {
        assert_eq!(h.failures(p.member).await, (0, false));
    }
    for (p, t, pw) in &all {
        let from = |pw| {
            [
                ("login", name.clone()),
                ("password", pw),
                ("site", t.clone()),
                ("via", "subdomain".into()),
            ]
        };
        // Their own tenant's account is checked, so a miss counts there.
        let f = from("not the password".to_owned());
        let f: Vec<_> = f.iter().map(|(k, v)| (*k, v.as_str())).collect();
        refused(&post(&b, LOGIN, &f).await);
        assert_eq!(h.failures(p.member).await, (1, false));
        let f = from(pw.clone());
        let f: Vec<_> = f.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let r = post(&b, LOGIN, &f).await;
        hand_over(&b, &r, &site(t)).await;
        // Enough of these: ten attempts a minute are allowed for a name.
        if *t == all[2].1 {
            break;
        }
    }
}

/// The form fields for signing in as `login`, coming from `t`.
async fn come_from(b: &Browser, login: &str, t: &str, via: &str, next: &str) -> Page {
    let mut u = url::Url::parse(LOGIN).unwrap();
    u.query_pairs_mut()
        .append_pair("site", t)
        .append_pair("via", via)
        .append_pair("next", next);
    let page = b.get(u.as_str()).await;
    assert_eq!(page.status, 200);
    let mut form = vec![("login", login.to_owned()), ("password", PW.to_owned())];
    for k in ["site", "via", "next"] {
        if let Some(v) = hidden(&page, k) {
            form.push((k, v));
        }
    }
    let form: Vec<_> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    post(b, LOGIN, &form).await
}

/// The value of a hidden field, if the page has it.
fn hidden(page: &Page, name: &str) -> Option<String> {
    let pat = format!("name=\"{name}\" value=\"");
    let i = page.body.find(&pat)? + pat.len();
    Some(
        page.body[i..i + page.body[i..].find('"').unwrap()]
            .replace("&#x2F;", "/")
            .replace("&amp;", "&"),
    )
}

#[tokio::test]
async fn return_place_for_the_right_tenant() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let path = format!("https://{BASE}/t/{t}");
    for (via, origin, next) in [
        ("subdomain", site(&t), "/auth/me?x=1".to_owned()),
        ("path", path, format!("/t/{t}/auth/me?x=1")),
    ] {
        let b = Browser::new(&h, &[&t]);
        let r = come_from(&b, &format!("ann-{t}"), &t, via, &next).await;
        let r = hand_over(&b, &r, &origin).await;
        assert_eq!(r.location.unwrap(), format!("{origin}/auth/me?x=1"));
        assert_eq!(me(&b, &origin).await.0, 200);
    }
}

#[tokio::test]
async fn return_place_of_another_tenant() {
    let Some(h) = start().await else { return };
    let ((t, _), (other, _)) = (h.admin().await, h.admin().await);
    let b = Browser::new(&h, &[&t, &other]);
    let r = come_from(&b, &format!("ann-{t}"), &other, "subdomain", "/auth/me").await;
    let r = hand_over(&b, &r, &site(&t)).await;
    assert_eq!(r.location.unwrap(), format!("{}/", site(&t)));
    assert_eq!(me(&b, &site(&other)).await.0, 401);
}

#[tokio::test]
async fn return_place_invalid_is_ignored() {
    let Some(h) = start().await else { return };
    let ((t, _), (other, _)) = (h.admin().await, h.admin().await);
    let login = format!("ann-{t}");
    let elsewhere = format!("/t/{other}/auth/me");
    for (slug, via, next) in [
        ("nobody-here", "subdomain", "/auth/me"),
        ("Not A Slug", "path", "/auth/me"),
        (t.as_str(), "subdomain", "//evil.test/x"),
        (&t, "subdomain", "/\\evil.test/x"),
        (&t, "subdomain", "https://evil.test/x"),
        (&t, "path", &elsewhere),
        (&t, "sideways", "/auth/me"),
    ] {
        let b = Browser::new(&h, &[&t]);
        let r = come_from(&b, &login, slug, via, next).await;
        assert_eq!(r.status, 303, "{slug} {via} {next}: {}", r.body);
        let r = b.get(r.location.as_deref().unwrap()).await;
        let to = r.location.unwrap();
        assert!(
            to == format!("{}/", site(&t)) || to == format!("https://{BASE}/t/{t}/"),
            "{slug} {via} {next}: {to}"
        );
    }
}

#[tokio::test]
async fn refused_from_another_site() {
    let Some(h) = start().await else { return };
    let (t, ann) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    let login = format!("ann-{t}");
    let f = [("login", login.as_str()), ("password", PW)];
    let tenant = site(&t);
    for headers in [
        ("origin", "https://evil.test"),
        ("origin", tenant.as_str()),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
    ] {
        let p = b.send_with(Method::POST, LOGIN, Some(&f), &[headers]).await;
        assert_eq!(p.status, 403, "{headers:?}");
        assert!(p.location.is_none());
    }
    assert_eq!(h.failures(ann).await, (0, false));
    for headers in [
        ("origin", "https://mcp.test"),
        ("sec-fetch-site", "same-origin"),
    ] {
        let p = b.send_with(Method::POST, LOGIN, Some(&f), &[headers]).await;
        assert_eq!(p.status, 303, "{headers:?}");
    }
}

#[tokio::test]
async fn limited_per_name_and_address() {
    let Some(h) = start().await else { return };
    let b = Browser::new(&h, &[]);
    let limited = |p: &Page| {
        assert_eq!(p.status, 429, "{}", p.body);
        let secs = p.headers["retry-after"].to_str().unwrap();
        assert!(p.body.contains(&format!("Try again in {secs} seconds")));
        assert!(p.body.contains("name=\"password\""), "still the form");
    };
    let name = uniq("n");
    for _ in 0..10 {
        refused(&sign_in(&b, &name, PW).await);
    }
    limited(&sign_in(&b, &format!(" {} ", name.to_uppercase()), PW).await);
    // One address, many names.
    for i in 0..11 {
        let login = uniq("m");
        let f = [("login", login.as_str()), ("password", PW)];
        let ip = [("x-forwarded-for", "192.0.2.77")];
        let p = b.send_with(Method::POST, LOGIN, Some(&f), &ip).await;
        if i < 10 {
            refused(&p);
        } else {
            limited(&p);
        }
    }
}

#[tokio::test]
async fn operator_accounts_fail_here() {
    let Some(h) = start().await else { return };
    let name = uniq("casey");
    let scopes: Vec<String> = forge_store::OPERATOR_SCOPES
        .iter()
        .map(|s| s.to_string())
        .collect();
    h.state
        .store
        .operator()
        .create_operator(&name, &mcp_forge::login::hash_password(PW), &scopes)
        .await
        .unwrap();
    let b = Browser::new(&h, &[]);
    refused(&sign_in(&b, &name, PW).await);
}

#[tokio::test]
async fn tenant_accounts_fail_at_operator_sign_in() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let r = h
        .http(BASE)
        .post(h.url(BASE, "/operator/auth/login"))
        .header("host", BASE)
        .header("origin", "https://mcp.test")
        .header("x-mcp-forge", "1")
        .json(&json!({ "username": format!("ann-{t}"), "password": PW }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert!(!r.headers().contains_key("set-cookie"));
}

#[tokio::test]
async fn session_unknown_at_another_tenant() {
    let Some(h) = start().await else { return };
    let ((t, _), (other, _)) = (h.admin().await, h.admin().await);
    let b = Browser::new(&h, &[&t, &other]);
    let r = sign_in(&b, &format!("ann-{t}"), PW).await;
    let code = r
        .location
        .as_deref()
        .unwrap()
        .split("code=")
        .nth(1)
        .unwrap();
    // The code only works at its own tenant.
    let stolen = b
        .get(&format!("{}/auth/handoff?code={code}", site(&other)))
        .await;
    assert_eq!(stolen.status, 400);
    hand_over(&b, &r, &site(&t)).await;
    let name = "__Host-forge_session";
    let cookie = b.cookie(&format!("{t}.{BASE}"), name).unwrap();
    b.plant(&format!("{other}.{BASE}"), "/", name, &cookie);
    assert_eq!(me(&b, &site(&other)).await.0, 401);
}

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn nothing_secret_is_logged() {
    let Some(h) = start().await else { return };
    let logs = Logs::default();
    let sink = logs.clone();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_env_filter("mcp_forge=trace,forge_store=trace,tower_http=trace")
            .with_writer(move || sink.clone())
            .finish(),
    )
    .unwrap();
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    let bad = format!("wrong {}", uniq("secret"));
    refused(&sign_in(&b, &format!("ann-{t}"), &bad).await);
    let r = sign_in(&b, &format!("ann-{t}"), PW).await;
    hand_over(&b, &r, &site(&t)).await;
    let code = r
        .location
        .as_deref()
        .unwrap()
        .split("code=")
        .nth(1)
        .unwrap();
    let cookie = b
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .unwrap();
    let text = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        text.contains("/auth/handoff"),
        "requests are logged: {text}"
    );
    for secret in [bad.as_str(), PW, code, &cookie, "$argon2"] {
        assert!(!text.contains(secret), "{secret} in the log");
    }
}

#[tokio::test]
async fn username_ignores_case_and_outer_spaces() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    let r = sign_in(&b, &format!("  Ann-{}  ", t.to_uppercase()), PW).await;
    hand_over(&b, &r, &site(&t)).await;
}

#[tokio::test]
async fn password_is_not_trimmed() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let login = format!("sam-{t}");
    h.person(&t, &login, Some("  spaces at both ends ")).await;
    let b = Browser::new(&h, &[&t]);
    refused(&sign_in(&b, &login, "spaces at both ends").await);
    let r = sign_in(&b, &login, "  spaces at both ends ").await;
    hand_over(&b, &r, &site(&t)).await;
}

#[tokio::test]
async fn used_handoff_offers_sign_in() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    let r = sign_in(&b, &format!("ann-{t}"), PW).await;
    hand_over(&b, &r, &site(&t)).await;
    let again = b.get(r.location.as_deref().unwrap()).await;
    assert_eq!(again.status, 400);
    assert!(again.body.contains("This sign-in took too long"));
    assert!(again.body.contains("/auth/login\""), "{}", again.body);
    assert_eq!(again.headers["referrer-policy"], "no-referrer");
}

#[tokio::test]
async fn a_new_password_ends_waiting_handoffs() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let login = uniq("ravi");
    let p = h.person(&t, &login, Some(PW)).await;
    let b = Browser::new(&h, &[&t]);
    let waiting = sign_in(&b, &login, PW).await;
    let id = h
        .state
        .store
        .operator()
        .tenant_by_slug(&t)
        .await
        .unwrap()
        .id;
    let ts = h.state.store.tenant(id);
    let (link, _) = ts
        .issue_link(p.member, forge_store::LinkKind::Reset, "admin")
        .await
        .unwrap();
    ts.consume_link(&link, "another hash").await.unwrap();
    let r = b.get(waiting.location.as_deref().unwrap()).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("This sign-in took too long"));
    assert_eq!(me(&b, &site(&t)).await.0, 401);
}

#[tokio::test]
async fn tenant_disabled_before_handoff() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    let r = sign_in(&b, &format!("ann-{t}"), PW).await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/suspend"),
        serde_json::Value::Null,
    )
    .await;
    let p = b.get(r.location.as_deref().unwrap()).await;
    assert_eq!(p.status, 403, "{}", p.body);
    assert!(b
        .cookie(&format!("{t}.{BASE}"), "__Host-forge_session")
        .is_none());
}

// ---- which sign-in page people see ---------------------------------------------

/// A link in `page` with this text: its full address.
fn link(page: &Page, text: &str) -> String {
    let end = page
        .body
        .find(&format!("\">{text}</a>"))
        .unwrap_or_else(|| panic!("no {text:?} in {}", page.body));
    let start = page.body[..end].rfind("href=\"").unwrap() + 6;
    let href = page.body[start..end]
        .replace("&#x2F;", "/")
        .replace("&amp;", "&");
    page.url.join(&href).unwrap().to_string()
}

async fn start_oidc() -> Option<(Hosted, MockIdp)> {
    let idp = MockIdp::start().await;
    let h = Hosted::start_oidc(env!("CARGO_CRATE_NAME"), &idp).await?;
    Some((h, idp))
}

#[tokio::test]
async fn plain_tenant_goes_to_login() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    for (origin, via, next) in [
        (site(&t), "subdomain", "/auth/me".to_owned()),
        (
            format!("https://{BASE}/t/{t}"),
            "path",
            format!("/t/{t}/auth/me"),
        ),
    ] {
        let b = Browser::new(&h, &[&t]);
        let r = b.get(&format!("{origin}/auth/login?next={next}")).await;
        assert_eq!(r.status, 303);
        let to = url::Url::parse(r.location.as_deref().unwrap()).unwrap();
        assert_eq!(to.as_str().split('?').next(), Some(LOGIN));
        let q: Vec<_> = to.query_pairs().into_owned().collect();
        for (k, v) in [("site", t.as_str()), ("via", via), ("next", &next)] {
            assert!(q.contains(&(k.into(), v.into())), "{q:?}");
        }
        let page = b.get(to.as_str()).await;
        assert_eq!(hidden(&page, "next").as_deref(), Some(next.as_str()));
        // Without a place to go back to, or with a bad one.
        let r = b
            .get(&format!("{origin}/auth/login?next=//evil.test"))
            .await;
        assert!(!r.location.unwrap().contains("evil"));
    }
}

#[tokio::test]
async fn branded_or_custom_domain_keeps_its_page() {
    let Some(h) = start().await else { return };
    let (own, _) = h.admin().await;
    let d = h.domain(&own).await;
    let b = Browser::with_hosts(&h, &[&own], &[&d]);
    for origin in [format!("https://{d}"), site(&own)] {
        let p = b.get(&format!("{origin}/auth/login?next=/auth/me")).await;
        assert_eq!(p.status, 200, "{origin}");
        assert!(p.body.contains("action=\"/auth/password\""));
        assert_eq!(hidden(&p, "next").as_deref(), Some("/auth/me"));
    }
    for branding in [
        json!({ "product_name": "Northwind" }),
        json!({ "primary_color": "#0a7c59" }),
        json!({ "hide_powered_by": true }),
    ] {
        let (t, _) = h.admin().await;
        h.ok(
            Method::PUT,
            &format!("/tenants/{t}/branding"),
            branding.clone(),
        )
        .await;
        let b = Browser::new(&h, &[&t]);
        let p = b.get(&format!("{}/auth/login", site(&t))).await;
        assert_eq!(p.status, 200, "{branding}");
        // The shared page signs them in all the same.
        let r = sign_in(&b, &format!("ann-{t}"), PW).await;
        hand_over(&b, &r, &site(&t)).await;
    }
}

#[tokio::test]
async fn here_shows_the_tenants_page() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    for origin in [site(&t), format!("https://{BASE}/t/{t}")] {
        let p = b.get(&format!("{origin}/auth/login?here=1")).await;
        assert_eq!(p.status, 200);
        assert!(p.body.contains("/auth/password\""), "{}", p.body);
    }
}

#[tokio::test]
async fn provider_link_skips_the_name_question() {
    let Some((h, idp)) = start_oidc().await else {
        return;
    };
    let (t, _) = h.admin().await;
    let sub = uniq("sub");
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/members"),
        json!({ "email": format!("{sub}@x.io"), "role": "member" }),
    )
    .await;
    idp.sign_in_as(&sub, Some(&format!("{sub}@x.io")), true);
    let b = Browser::new(&h, &[&t]);
    let p = b
        .follow(&format!("{}/auth/login?next=/auth/me", site(&t)))
        .await;
    assert_eq!(p.url.path(), "/login");
    let to = link(&p, "Sign in with it instead");
    assert!(
        to.starts_with(&format!("{}/auth/login?via=oidc", site(&t))),
        "{to}"
    );
    let done = b.follow(&to).await;
    assert_eq!(done.url.path(), "/auth/me");
    assert_eq!(done.status, 200, "{}", done.body);
    // Not coming from anywhere, the page has to ask.
    let p = b.get(LOGIN).await;
    assert_eq!(
        link(&p, "Sign in with it instead"),
        format!("{LOGIN}/organization")
    );
}

#[tokio::test]
async fn domain_hop_still_works() {
    let Some((h, _idp)) = start_oidc().await else {
        return;
    };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    for q in [
        "via=oidc",
        "via=oidc&domain=nobody.test",
        "domain=nobody.test",
    ] {
        let r = b.get(&format!("{}/auth/login?{q}", site(&t))).await;
        let to = r.location.unwrap();
        assert!(!to.contains("/login?site"), "{q}: {to}");
        assert!(to.contains("code_challenge="), "{q}: {to}");
    }
}

#[tokio::test]
async fn organization_opens_the_tenants_page() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let (own, _) = h.admin().await;
    let d = h.domain(&own).await;
    let b = Browser::with_hosts(&h, &[&t], &[&d]);
    let url = format!("{LOGIN}/organization");
    let p = b.get(&url).await;
    assert_eq!(p.status, 200);
    assert!(p.body.contains("Find your organization"), "{}", p.body);
    for (name, origin) in [
        (format!(" {} ", t.to_uppercase()), site(&t)),
        (own.clone(), format!("https://{d}")),
    ] {
        let r = post(&b, &url, &[("organization", &name)]).await;
        assert_eq!(r.status, 303, "{}", r.body);
        assert_eq!(
            r.location.as_deref(),
            Some(format!("{origin}/auth/login?here=1").as_str())
        );
        let p = b.get(r.location.as_deref().unwrap()).await;
        assert_eq!(p.status, 200);
    }
    for name in ["nobody-here", "", "<b>x</b>", "../../x"] {
        let r = post(&b, &url, &[("organization", name)]).await;
        assert_eq!(r.status, 422, "{name}");
        assert!(r.body.contains("find that organization."), "{}", r.body);
        assert!(!r.body.contains("<b>x"), "{}", r.body);
    }
}

#[tokio::test]
async fn help_link_wording() {
    let Some(h) = start().await else { return };
    let b = Browser::new(&h, &[]);
    let organization = format!("{LOGIN}/organization");
    let own_page = "Use your organization&#39;s own page";
    // Without a provider.
    let p = b.get(LOGIN).await;
    assert!(p.body.contains("Trouble signing in?"), "{}", p.body);
    assert_eq!(link(&p, own_page), organization);
    drop(b);
    let Some((h, _idp)) = start_oidc().await else {
        return;
    };
    let b = Browser::new(&h, &[]);
    let p = b.get(LOGIN).await;
    assert!(p.body.contains("Organization account?"), "{}", p.body);
    // After an error.
    let p = sign_in(&b, "nobody", PW).await;
    assert!(p.body.contains("Trouble signing in?"), "{}", p.body);
    assert_eq!(link(&p, own_page), organization);
    // Coming from a tenant, straight to its page.
    let (t, _) = h.admin().await;
    let f = [
        ("login", "nobody"),
        ("password", PW),
        ("site", &t),
        ("via", "subdomain"),
        ("next", "/auth/me"),
    ];
    let p = post(&b, LOGIN, &f).await;
    assert_eq!(
        link(&p, own_page),
        format!("{}/auth/login?here=1&next=%2Fauth%2Fme", site(&t))
    );
}

#[tokio::test]
async fn forgot_password_pages() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    let base = format!("https://{BASE}/forgot-password");
    let p = b.get(LOGIN).await;
    assert_eq!(link(&p, "Forgot your password?"), base);
    let first = b.get(&base).await;
    assert_eq!(first.status, 200);
    assert!(
        first.body.contains("Ask your organization"),
        "{}",
        first.body
    );
    assert!(!first.body.contains("<form"), "nothing to look up");
    assert_eq!(
        b.get(&format!("{base}?login=ann-{t}")).await.body,
        first.body
    );
    let own = format!("{}/auth/login?here=1", site(&t));
    let forgot = link(&b.get(&own).await, "Forgot your password?");
    assert_eq!(forgot, format!("{}/auth/forgot-password", site(&t)));
    let p = b.get(&forgot).await;
    assert_eq!(p.status, 200);
    assert!(p.body.contains(&format!("Name {t}")), "{}", p.body);
    let path = format!("https://{BASE}/t/{t}/auth/forgot-password");
    assert_eq!(b.get(&path).await.status, 200);
}

#[tokio::test]
async fn login_on_a_tenant_site() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    for origin in [site(&t), format!("https://{BASE}/t/{t}")] {
        let r = b.get(&format!("{origin}/login")).await;
        assert_eq!(r.status, 303, "{origin}");
        assert_eq!(r.location.unwrap(), format!("{origin}/auth/login"));
        let r = b
            .send(Method::POST, &format!("{origin}/login"), Some(&[]))
            .await;
        assert!(r.status == 404 || r.status == 405, "{}", r.status);
    }
}

#[tokio::test]
async fn root_without_dashboard_goes_to_login() {
    for ui in ["portal", "none"] {
        let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
            a.ui = ui.into();
        })
        .await
        else {
            return;
        };
        let b = Browser::new(&h, &[]);
        let r = b.get(&format!("https://{BASE}/")).await;
        assert_eq!(r.location.as_deref(), Some(LOGIN), "{ui}");
        assert_eq!(b.get(LOGIN).await.status, 200);
        // An upgraded install keeps its landing page.
        let (t, _) = h.admin().await;
        let mut state = h.state.clone();
        let cfg = std::sync::Arc::make_mut(&mut state.cfg);
        cfg.default_tenant = Some(t.clone());
        cfg.home_builtin = false;
        let h = h.restart_with(state).await;
        let b = Browser::new(&h, &[]);
        let r = b.get(&format!("https://{BASE}/")).await;
        let want = match ui {
            "portal" => format!("https://{BASE}/t/{t}/"),
            _ => LOGIN.to_owned(),
        };
        assert_eq!(r.location, Some(want), "{ui}");
    }
}

#[tokio::test]
async fn signed_out_page_links_back() {
    let Some(h) = start().await else { return };
    let (t, _) = h.admin().await;
    let b = Browser::new(&h, &[&t]);
    let r = sign_in(&b, &format!("ann-{t}"), PW).await;
    hand_over(&b, &r, &site(&t)).await;
    let url = format!("{}/auth/logout", site(&t));
    let p = b.send(Method::POST, &url, None).await;
    assert_eq!(p.status, 200);
    let back = b.follow(&link(&p, "Sign in again")).await;
    assert_eq!((back.status, back.url.path()), (200, "/login"));
    assert_eq!(me(&b, &site(&t)).await.0, 401);
}
