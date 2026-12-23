//! The one sign-in page for every tenant, at `/login`.

mod hosted_common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use hosted_common::accounts::{me, post, sign_in, site, uniq, LOGIN, PW};
use hosted_common::browser::{Browser, Page};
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
