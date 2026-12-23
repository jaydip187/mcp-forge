//! How the sign-in and password pages look and what they allow.

mod hosted_common;

use base64::Engine as _;
use hosted_common::browser::{Browser, Page};
use hosted_common::{Hosted, BASE, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR-logo-bytes";

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

async fn start() -> Option<Hosted> {
    Hosted::start(env!("CARGO_CRATE_NAME"), false).await
}

fn site(t: &str) -> String {
    format!("https://{t}.{BASE}")
}

/// A new tenant named `name` with admin `ann`: (slug, invite link).
async fn tenant(h: &Hosted, name: &str) -> (String, String) {
    let t = uniq("t");
    let v = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": t, "name": name, "admin_login": "ann" }),
        )
        .await;
    (t, v["invite"]["url"].as_str().unwrap().to_owned())
}

async fn brand(h: &Hosted, t: &str, body: Value) {
    let (s, v) = h
        .api(Method::PUT, &format!("/tenants/{t}/branding"), BOOT, body)
        .await;
    assert_eq!(s, 200, "{v}");
}

fn policy(p: &Page) -> String {
    p.headers["content-security-policy"]
        .to_str()
        .unwrap()
        .to_owned()
}

/// The one inline script of a page.
fn script(p: &Page) -> Option<&str> {
    let i = p.body.find("<script>")? + "<script>".len();
    Some(&p.body[i..i + p.body[i..].find("</script>").unwrap()])
}

#[tokio::test]
async fn pages_are_always_light() {
    let Some(h) = start().await else { return };
    let (t, link) = tenant(&h, "Acme").await;
    let b = Browser::new(&h, &[&t]);
    for url in [
        format!("{}/auth/login?here=1", site(&t)),
        link,
        format!("{}/auth/link?token=nope", site(&t)),
        format!("{}/auth/handoff?code=nope", site(&t)),
    ] {
        let p = b.get(&url).await;
        assert!(p.body.contains("color-scheme:light"), "{url}: {}", p.body);
        assert!(!p.body.contains("prefers-color-scheme"), "{url}");
        assert!(!p.body.contains("gradient("), "{url}");
        assert!(p.body.contains("<html lang=\"en\">"), "{url}");
    }
}

#[tokio::test]
async fn password_pages_allow_one_script_by_hash() {
    let Some(h) = start().await else { return };
    let (t, link) = tenant(&h, "Acme").await;
    let b = Browser::new(&h, &[&t]);
    for url in [format!("{}/auth/login?here=1", site(&t)), link] {
        let p = b.get(&url).await;
        let js = script(&p).expect("a script");
        let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(js));
        assert!(
            policy(&p).contains(&format!("script-src 'sha256-{hash}'")),
            "{url}: {}",
            policy(&p)
        );
        assert_eq!(p.body.matches("<script").count(), 1, "{url}");
    }
    let p = b.get(&format!("{}/auth/link?token=nope", site(&t))).await;
    assert!(script(&p).is_none());
    assert!(!policy(&p).contains("script-src"), "{}", policy(&p));
}

#[tokio::test]
async fn policy_blocks_framing_and_other_sites() {
    let Some(h) = start().await else { return };
    let (t, _) = tenant(&h, "Acme").await;
    let b = Browser::new(&h, &[&t]);
    let p = b.get(&format!("{}/auth/login?here=1", site(&t))).await;
    for part in [
        "default-src 'none'",
        "frame-ancestors 'none'",
        "font-src 'self'",
        "img-src 'self'",
        "base-uri 'none'",
    ] {
        assert!(policy(&p).contains(part), "{part}: {}", policy(&p));
    }
    assert_eq!(p.headers["cache-control"], "no-store");
}

#[tokio::test]
async fn a_short_password_reaches_the_server() {
    let Some(h) = start().await else { return };
    let (t, link) = tenant(&h, "Acme").await;
    let p = Browser::new(&h, &[&t]).get(&link).await;
    assert!(p.body.contains("autocomplete=\"new-password\""));
    // The browser's own popup would hide the error under the field.
    assert!(!p.body.contains("minlength"), "{}", p.body);
}

#[tokio::test]
async fn fields_have_labels_and_tied_errors() {
    let Some(h) = start().await else { return };
    let (t, link) = tenant(&h, "Acme").await;
    let b = Browser::new(&h, &[&t]);
    let p = b.get(&format!("{}/auth/login?here=1", site(&t))).await;
    for part in [
        "<label for=\"login\">Username</label>",
        "id=\"login\"",
        "autocomplete=\"username\"",
        "autocapitalize=\"none\"",
        "spellcheck=\"false\"",
        "<label for=\"password\">Password</label>",
        "autocomplete=\"current-password\"",
    ] {
        assert!(p.body.contains(part), "{part}: {}", p.body);
    }

    let token = link.split("token=").nth(1).unwrap();
    let post = |pw: &'static str, again: &'static str| {
        let (b, url) = (&b, format!("{}/auth/link", site(&t)));
        async move {
            let f = [("token", token), ("password", pw), ("password2", again)];
            b.send(Method::POST, &url, Some(&f)).await
        }
    };
    let p = post("short", "short").await;
    assert_eq!(p.status, 422);
    for part in [
        "aria-invalid=\"true\"",
        "aria-describedby=\"password-error\"",
        "id=\"password-error\"",
        "at least 12 characters",
    ] {
        assert!(p.body.contains(part), "{part}: {}", p.body);
    }
    let p = post("correct horse battery staple", "correct horse battery").await;
    assert_eq!(p.status, 422);
    assert!(p.body.contains("id=\"password2-error\""), "{}", p.body);
    assert!(
        p.body.contains("The two passwords don&#39;t match.")
            || p.body.contains("The two passwords don&#x27;t match.")
            || p.body.contains("The two passwords don't match."),
        "{}",
        p.body
    );
    // The link still works after a refusal.
    let good = "correct horse battery staple";
    assert_eq!(post(good, good).await.status, 303);
}

#[tokio::test]
async fn reset_page_says_reset() {
    let Some(h) = start().await else { return };
    let (t, link) = tenant(&h, "Acme").await;
    let b = Browser::new(&h, &[&t]);
    let p = b.get(&link).await;
    assert!(p.body.contains("Set your password"), "{}", p.body);
    let token = link.split("token=").nth(1).unwrap();
    let f = [
        ("token", token),
        ("password", "correct horse battery staple"),
    ];
    let url = format!("{}/auth/link", site(&t));
    assert_eq!(b.send(Method::POST, &url, Some(&f)).await.status, 303);
    let ts = h.tenant_store(&t).await;
    let m = ts.list_members().await.unwrap()[0].id;
    let (secret, _) = ts
        .issue_link(m, forge_store::LinkKind::Reset, "op")
        .await
        .unwrap();
    let p = b.get(&format!("{url}?token={secret}")).await;
    assert!(p.body.contains("Reset your password"), "{}", p.body);
}

#[tokio::test]
async fn branded_look_has_no_forge_picture() {
    let Some(h) = start().await else { return };
    let (t, link) = tenant(&h, "Acme").await;
    let b = Browser::new(&h, &[&t]);
    let login = format!("{}/auth/login?here=1", site(&t));
    let plain = b.get(&login).await;
    assert!(plain.body.contains("/auth/static/stack.png"));
    assert!(plain.body.contains("Powered by mcp-forge"));

    brand(
        &h,
        &t,
        json!({ "product_name": "Northwind", "primary_color": "#0a7c59", "hide_powered_by": true }),
    )
    .await;
    // Every page of the tenant's, not just the sign-in form.
    for url in [
        login,
        link,
        format!("{}/auth/link?token=nope", site(&t)),
        format!("{}/auth/handoff?code=nope", site(&t)),
    ] {
        let p = b.get(&url).await;
        assert!(p.body.contains("Northwind"), "{url}: {}", p.body);
        assert!(p.body.contains("#0a7c59"), "{url}");
        assert!(!p.body.contains("stack.png"), "{url}");
        assert!(!p.body.contains("mcp-forge"), "{url}: {}", p.body);
    }
}

#[tokio::test]
async fn unbranded_tenant_shows_its_name() {
    let Some(h) = start().await else { return };
    let (t, _) = tenant(&h, "Acme Tools").await;
    let b = Browser::new(&h, &[&t]);
    let p = b.get(&format!("{}/auth/login?here=1", site(&t))).await;
    assert!(p.body.contains("Acme Tools"), "{}", p.body);
}

#[tokio::test]
async fn everything_is_escaped() {
    let Some(h) = start().await else { return };
    let (t, _) = tenant(&h, "<b>Acme</b>\"'").await;
    let b = Browser::new(&h, &[&t]);
    let f = [("login", "\"><img src=x onerror=1>"), ("password", "nope")];
    let p = b
        .send(
            Method::POST,
            &format!("{}/auth/password", site(&t)),
            Some(&f),
        )
        .await;
    assert_eq!(p.status, 401);
    assert!(!p.body.contains("<b>Acme"), "{}", p.body);
    assert!(!p.body.contains("<img src=x"), "{}", p.body);
    // What was typed is kept, apart from the password.
    assert!(p.body.contains("onerror=1"), "{}", p.body);
    assert!(!p.body.contains("nope"), "{}", p.body);
}

#[tokio::test]
async fn static_files_work_without_the_ui() {
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.ui = "none".into();
    })
    .await
    else {
        return;
    };
    let (t, _) = tenant(&h, "Acme").await;
    for host in [
        BASE.to_owned(),
        format!("{t}.{BASE}"),
        "mcp.acme.test".into(),
    ] {
        for (file, mime) in [("inter.woff2", "font/woff2"), ("stack.png", "image/png")] {
            let r = h
                .http(&host)
                .get(h.url(&host, &format!("/auth/static/{file}")))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200, "{host} {file}");
            assert_eq!(r.headers()["content-type"], mime);
            assert!(r.bytes().await.unwrap().len() > 10_000);
        }
    }
    let r = h
        .http(BASE)
        .get(h.url(BASE, "/auth/static/nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn logo_is_shown() {
    let Some(h) = start().await else { return };
    let (t, _) = tenant(&h, "Acme").await;
    let r = h
        .http(BASE)
        .put(h.url(BASE, &format!("/operator/v1/tenants/{t}/branding/logo")))
        .bearer_auth(BOOT)
        .header("content-type", "image/png")
        .body(PNG.to_vec())
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    let b = Browser::new(&h, &[&t]);
    let p = b.get(&format!("{}/auth/login?here=1", site(&t))).await;
    assert!(p.body.contains("src=\"/branding/logo\""), "{}", p.body);
    assert!(!p.body.contains("stack.png"));
}
