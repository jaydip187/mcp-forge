//! Which name, logo and colour each page shows once the operator has a
//! brand, and that nothing changes until then.

mod hosted_common;

use std::sync::Arc;
use std::time::Duration;

use forge_core::BrandImage;
use hosted_common::accounts::{post, site, uniq, PW};
use hosted_common::brand::{alone, harborline, png, set, upload};
use hosted_common::browser::{Browser, Page};
use hosted_common::{Hosted, BASE, BOOT};
use mcp_forge::hosted::brand::Brands;
use reqwest::Method;
use serde_json::{json, Value};

const DB: &str = env!("CARGO_CRATE_NAME");

async fn start() -> Option<Hosted> {
    Hosted::start(DB, false).await
}

/// What a tenant set of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Own {
    Name,
    Logo,
    Color,
    HiddenLine,
    Nothing,
}
use Own::*;
const OWNS: [Own; 5] = [Name, Logo, Color, HiddenLine, Nothing];

/// A tenant called "Acme Logistics" with `own` set, and its own domain.
async fn tenant(h: &Hosted, own: Own) -> (String, String) {
    let t = uniq("t");
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": "Acme Logistics" }),
    )
    .await;
    let path = format!("/tenants/{t}/branding");
    let body = match own {
        Name => json!({ "product_name": "Northwind" }),
        Color => json!({ "primary_color": "#2f4b9b" }),
        HiddenLine => json!({ "hide_powered_by": true }),
        Logo | Nothing => json!({}),
    };
    h.ok(Method::PUT, &path, body).await;
    if own == Logo {
        let r = h
            .http(BASE)
            .put(h.url(BASE, &format!("/operator/v1{path}/logo")))
            .bearer_auth(BOOT)
            .body(png(64, 64, "tenant"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 204);
    }
    let d = h.domain(&t).await;
    (t, d)
}

/// The parts of a page that carry the brand.
#[derive(Debug, PartialEq)]
struct Seen {
    /// Everything on the first line: mark and names.
    top: String,
    title: String,
    color: String,
    picture: Option<String>,
    powered: Option<String>,
    icon: Option<String>,
}

fn between(body: &str, a: &str, b: &str) -> Option<String> {
    let i = body.find(a)? + a.len();
    Some(body[i..i + body[i..].find(b)?].to_owned())
}

fn seen(p: &Page) -> Seen {
    let b = &p.body;
    Seen {
        top: between(b, "<p class=\"t\">", "</p>").expect(b),
        title: between(b, "<title>", "</title>").unwrap(),
        color: between(b, ".go{background:", ";").unwrap(),
        picture: between(b, "<div class=\"pic\"><img src=\"", "\""),
        powered: between(b, "<p class=\"pw\">", "</p>"),
        icon: between(b, "<link rel=\"icon\" href=\"", "\""),
    }
}

/// The tenant's own sign-in page, under the base address and on its domain,
/// with the prefix of its addresses.
async fn both(h: &Hosted, (t, d): &(String, String)) -> [(String, Seen); 2] {
    let b = Browser::with_hosts(h, &[d]);
    let mut out = vec![];
    for (origin, prefix) in [
        (site(t), format!("/t/{t}")),
        (format!("https://{d}"), String::new()),
    ] {
        let p = b.get(&format!("{origin}/auth/login?here=1")).await;
        assert_eq!(p.status, 200, "{}", p.body);
        out.push((prefix, seen(&p)));
    }
    out.try_into().unwrap()
}

async fn base(h: &Hosted, path: &str) -> Seen {
    seen(&Browser::new(h).get(&format!("https://{BASE}{path}")).await)
}

fn letter(top: &str, l: &str) -> bool {
    top.contains("class=\"mark\"") && top.contains(&format!(">{l}</span>"))
}

const M: &str = "M9 22V10l7 7 7-7v12";

/// The operator's whole brand; addresses of its logo and picture.
async fn whole_brand(h: &Hosted) -> (String, String) {
    harborline(h).await;
    upload(h, BrandImage::Logo, png(120, 60, "ours")).await;
    let v = upload(h, BrandImage::Picture, png(800, 600, "ours"))
        .await
        .1;
    let url = |k: &str| v["images"][k]["url"].as_str().unwrap().to_owned();
    (url("logo"), url("picture"))
}

#[tokio::test]
async fn each_tenant_gets_the_right_look() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let (logo, picture) = whole_brand(&h).await;
    for own in OWNS {
        let t = tenant(&h, own).await;
        for (prefix, s) in both(&h, &t).await {
            let at = format!("{own:?} {prefix}: {s:?}");
            let color = if own == Color { "#2f4b9b" } else { "#17635a" };
            assert_eq!(s.color, color, "{at}");
            if matches!(own, Name | Logo | Color) {
                let name = if own == Name {
                    "Northwind"
                } else {
                    "Acme Logistics"
                };
                assert!(s.top.contains(&format!("<span>{name}</span>")), "{at}");
                assert!(!s.top.contains("Harborline"), "{at}");
                assert!(!s.top.contains(&logo), "{at}");
                if own == Logo {
                    let src = format!("src=\"{prefix}/branding/logo\"");
                    assert!(s.top.contains(&src), "{at}");
                } else {
                    assert!(letter(&s.top, &name[..1]), "{at}");
                }
                assert_eq!(s.picture, None, "{at}");
                assert_eq!(s.powered.as_deref(), Some("Powered by Harborline"), "{at}");
                assert_eq!(s.icon, Some(format!("{prefix}/branding/icon")), "{at}");
                assert!(s.title.ends_with(&format!(" · {name}")), "{at}");
            } else {
                assert!(s.top.contains("<span>Harborline</span>"), "{at}");
                assert!(s.top.contains("<i>Acme Logistics</i>"), "{at}");
                assert!(s.top.contains(&format!("src=\"{logo}\"")), "{at}");
                assert_eq!(s.picture.as_ref(), Some(&picture), "{at}");
                assert_eq!(s.powered, None, "{at}");
                assert!(
                    s.icon.as_ref().unwrap().starts_with("/brand/icon?v="),
                    "{at}"
                );
                assert!(s.title.ends_with(" · Harborline"), "{at}");
            }
        }
    }
    for path in ["/login", "/forgot-password", "/login/organization"] {
        let s = base(&h, path).await;
        assert!(s.top.contains("<span>Harborline</span>"), "{path}: {s:?}");
        assert!(!s.top.contains("<i>"), "{path}: {s:?}");
        assert_eq!((s.color.as_str(), s.powered), ("#17635a", None), "{path}");
        assert_eq!(s.picture.as_ref(), Some(&picture), "{path}");
    }
}

#[tokio::test]
async fn unbranded_pages_are_as_today() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let s = base(&h, "/login").await;
    assert!(
        s.top.contains(M) && s.top.ends_with("<span>mcp-forge</span>"),
        "{s:?}"
    );
    assert!(s.title.ends_with(" · mcp-forge"), "{s:?}");
    assert_eq!(s.picture.as_deref(), Some("/auth/static/stack.png"));
    assert_eq!(
        (s.color.as_str(), s.powered, s.icon),
        ("#994520", None, None)
    );
    for own in OWNS {
        for (at, s) in both(&h, &tenant(&h, own).await).await {
            let name = if own == Name {
                "Northwind"
            } else {
                "Acme Logistics"
            };
            assert!(
                s.top.ends_with(&format!("<span>{name}</span>")),
                "{at} {s:?}"
            );
            assert_eq!(s.top.contains(M), own == Nothing, "{own:?} {s:?}");
            assert_eq!(s.picture.is_some(), own == Nothing, "{own:?} {s:?}");
            let line = (own != HiddenLine).then_some("Powered by mcp-forge");
            assert_eq!(s.powered.as_deref(), line, "{own:?}");
            assert_eq!(s.icon, None, "{own:?}");
        }
    }
}

#[tokio::test]
async fn only_a_colour_keeps_the_name() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    set(&h, json!({ "primary_color": "#17635a" })).await;
    let s = base(&h, "/login").await;
    assert!(
        s.top.contains(M) && s.top.ends_with("<span>mcp-forge</span>"),
        "{s:?}"
    );
    assert_eq!(s.color, "#17635a");
    assert_eq!(s.picture.as_deref(), Some("/auth/static/stack.png"));
    for (_, s) in both(&h, &tenant(&h, Nothing).await).await {
        assert!(
            s.top.contains(M) && s.top.ends_with("<span>Acme Logistics</span>"),
            "{s:?}"
        );
        assert_eq!(s.powered.as_deref(), Some("Powered by mcp-forge"));
        assert_eq!(s.color, "#17635a");
    }
    for (_, s) in both(&h, &tenant(&h, Name).await).await {
        assert!(letter(&s.top, "N"), "{s:?}");
        assert_eq!(s.powered.as_deref(), Some("Powered by mcp-forge"));
    }
    // One that only hid the last line keeps its letter, and gets no picture.
    for (_, s) in both(&h, &tenant(&h, HiddenLine).await).await {
        assert!(letter(&s.top, "A"), "{s:?}");
        assert_eq!((&s.picture, &s.powered), (&None, &None), "{s:?}");
    }
    // A name without a logo: its letter.
    set(&h, json!({ "product_name": "Harborline" })).await;
    let s = base(&h, "/login").await;
    assert!(letter(&s.top, "H"), "{s:?}");
}

#[tokio::test]
async fn sign_in_address_doesnt_move() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let mut tenants = vec![];
    for own in OWNS {
        // Without a domain: one of its own always keeps the page there.
        let (t, d) = tenant(&h, own).await;
        h.ok(
            Method::DELETE,
            &format!("/tenants/{t}/domains/{d}"),
            Value::Null,
        )
        .await;
        tenants.push(t);
    }
    let b = Browser::new(&h);
    let mut before = vec![];
    for t in &tenants {
        let p = b.get(&format!("{}/auth/login", site(t))).await;
        before.push((p.status, p.location));
    }
    assert_eq!(before.iter().filter(|(s, _)| *s == 200).count(), 4);
    whole_brand(&h).await;
    for (t, was) in tenants.iter().zip(before) {
        let p = b.get(&format!("{}/auth/login", site(t))).await;
        assert_eq!((p.status, p.location), was, "{t}");
    }
}

#[tokio::test]
async fn odd_names_are_escaped() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let odd = "<b>\"R&D\"</b> \u{1f6a2}";
    set(&h, json!({ "product_name": odd })).await;
    let own = tenant(&h, Name).await;
    let plain = tenant(&h, Nothing).await;
    let b = Browser::new(&h);
    for url in [
        format!("https://{BASE}/login"),
        format!("https://{BASE}/forgot-password"),
        format!("{}/auth/login?here=1", site(&own.0)),
        format!("{}/auth/login?here=1", site(&plain.0)),
    ] {
        let p = b.get(&url).await;
        assert!(
            !p.body.contains("<b>\"") && !p.body.contains("R&D"),
            "{url}"
        );
        assert!(
            p.body.contains("R&amp;D") && p.body.contains('\u{1f6a2}'),
            "{url}"
        );
    }
}

#[tokio::test]
async fn tenant_icon_is_its_logo_or_letter() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    harborline(&h).await;
    upload(&h, BrandImage::Icon, png(64, 64, "ours")).await;
    let get = |host: String, path: String| {
        let req = h.http(&host).get(h.url(&host, &path));
        async {
            let r = req.send().await.unwrap();
            assert_eq!(r.status(), 200);
            assert_eq!(r.headers()["x-content-type-options"], "nosniff");
            assert_eq!(r.headers()["cache-control"], "public, max-age=300");
            r.bytes().await.unwrap().to_vec()
        }
    };
    let (t, d) = tenant(&h, Logo).await;
    for (host, path) in [
        (BASE.to_owned(), format!("/t/{t}/branding/icon")),
        (d, "/branding/icon".to_owned()),
    ] {
        assert_eq!(get(host, path).await, png(64, 64, "tenant"));
    }
    for (own, letter, color) in [(Name, "N", "#17635a"), (Color, "A", "#2f4b9b")] {
        let (_, d) = tenant(&h, own).await;
        let svg = String::from_utf8(get(d, "/branding/icon".into()).await).unwrap();
        assert!(svg.contains(&format!(">{letter}</text>")), "{svg}");
        assert!(svg.contains(color), "{svg}");
    }
}

/// The authorization pages: sign-in, allow, no access and expired.
async fn authorization(h: &Hosted, t: &str, origin: &str, hosts: &[&str]) -> [Page; 4] {
    for p in ["shipments", "invoices"] {
        h.ok(
            Method::POST,
            &format!("/tenants/{t}/projects?dry_run=false"),
            json!({ "slug": p, "name": p, "bundle": json!({ "version": 1 }).to_string() }),
        )
        .await;
    }
    let login = format!("maya-{t}");
    let who = h.person(t, &login, Some(PW)).await;
    let ts = h.tenant_store(t).await;
    let id = ts.get_project_by_slug("shipments").await.unwrap().id;
    let only = forge_store::TenantUserPatch {
        contact_email: None,
        display_name: None,
        projects: Some(Some(vec![id])),
    };
    ts.update_user(who.user, &only).await.unwrap();

    let at = origin.trim_start_matches("https://");
    let reg = h
        .http(at)
        .post(h.url(at, "/oauth/register"))
        .json(
            &json!({ "client_name": "Claude", "redirect_uris": ["https://claude.ai/cb"],
                     "token_endpoint_auth_method": "none" }),
        )
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let ask = |project: &str| {
        let mut u = url::Url::parse(&format!("{origin}/oauth/authorize")).unwrap();
        u.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", reg["client_id"].as_str().unwrap())
            .append_pair("redirect_uri", "https://claude.ai/cb")
            .append_pair("state", "s")
            .append_pair(
                "code_challenge",
                &forge_exec_http::oauth::pkce_challenge(&"v".repeat(50)),
            )
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &format!("{origin}/mcp/{project}"));
        u.to_string()
    };
    let b = Browser::with_hosts(h, hosts);
    let sign_in = b.follow(&ask("shipments")).await;
    let next = between(&sign_in.body, "name=\"next\" value=\"", "\"").unwrap();
    let mut form = vec![("login", login.as_str()), ("password", PW), ("next", &next)];
    let action = between(&sign_in.body, "action=\"", "\"").unwrap();
    let to_site = between(&sign_in.body, "name=\"site\" value=\"", "\"");
    if let Some(s) = &to_site {
        form.push(("site", s));
    }
    let url = sign_in.url.join(&action).unwrap();
    let done = post(&b, url.as_str(), &form).await;
    let allow = b.follow(done.location.as_ref().expect(&done.body)).await;
    let refused = b.follow(&ask("invoices")).await;
    let expired = b.get(&format!("{origin}/oauth/consent/invented")).await;
    let got = [sign_in, allow, refused, expired];
    assert_eq!(got.each_ref().map(|p| p.status), [200, 200, 403, 400]);
    got
}

#[tokio::test]
async fn authorization_pages_follow_the_look() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let (logo, picture) = whole_brand(&h).await;
    for own in [Nothing, Name] {
        for on_domain in [false, true] {
            let (t, d) = tenant(&h, own).await;
            let origin = if on_domain {
                format!("https://{d}")
            } else {
                h.ok(
                    Method::DELETE,
                    &format!("/tenants/{t}/domains/{d}"),
                    Value::Null,
                )
                .await;
                site(&t)
            };
            let pages = authorization(&h, &t, &origin, &[&d]).await;
            for (i, p) in pages.iter().enumerate() {
                let s = seen(p);
                let at = format!("{own:?} {on_domain} page {i}: {s:?}");
                assert_eq!(s.color, "#17635a", "{at}");
                if own == Name {
                    assert!(letter(&s.top, "N"), "{at}");
                    assert_eq!(s.powered.as_deref(), Some("Powered by Harborline"), "{at}");
                    assert_eq!(s.picture, None, "{at}");
                } else {
                    assert!(s.top.contains("<span>Harborline</span>"), "{at}");
                    assert!(s.top.contains(&logo), "{at}");
                    // The shared page at /login is the operator's alone.
                    let shared = p.url.path() == "/login";
                    assert_eq!(s.top.contains("<i>Acme Logistics</i>"), !shared, "{at}");
                    assert_eq!(s.picture.as_ref(), Some(&picture), "{at}");
                    assert_eq!(s.powered, None, "{at}");
                }
                assert!(!p.body.contains("mcp-forge"), "{at}");
            }
            // The facts are the same whoever's look it is.
            for fact in [
                "<dt>Signed in as</dt>",
                &format!("maya-{t}"),
                "<dt>Server</dt>",
                "shipments",
                "<dt>Sends you back to</dt>",
                "claude.ai",
            ] {
                assert!(pages[1].body.contains(fact), "{fact}: {}", pages[1].body);
            }
        }
    }
}

#[tokio::test]
async fn another_server_follows() {
    let (Some(a), Some(b)) = (start().await, start().await) else {
        return;
    };
    let _one = alone(&a).await;
    let mut state = b.state.clone();
    state.brand = Arc::new(Brands::with_ttl(Duration::from_millis(300)));
    let b = b.restart_with(state).await;
    assert!(base(&b, "/login").await.top.contains("mcp-forge"));
    harborline(&a).await;
    // The server that saved shows it at once.
    assert!(base(&a, "/login").await.top.contains("Harborline"));
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(base(&b, "/login").await.top.contains("Harborline"));
}

#[tokio::test]
async fn database_failure_never_shows_the_old_name() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    harborline(&h).await;
    let mut state = h.state.clone();
    state.brand = Arc::new(Brands::with_ttl(Duration::ZERO));
    let h = h.restart_with(state.clone()).await;
    assert!(base(&h, "/forgot-password")
        .await
        .top
        .contains("Harborline"));
    forge_store::pg_test::operator_pool(&state.store)
        .close()
        .await;
    // Known before: it stays.
    assert!(base(&h, "/forgot-password")
        .await
        .top
        .contains("Harborline"));
    // Never known: the page's title and nothing of anyone's.
    state.brand = Arc::default();
    let h = h.restart_with(state).await;
    let p = Browser::new(&h)
        .get(&format!("https://{BASE}/forgot-password"))
        .await;
    let s = seen(&p);
    assert_eq!((s.top.as_str(), s.picture, s.icon), ("", None, None));
    assert!(!s.title.contains('·') && !s.title.is_empty(), "{}", s.title);
    assert!(!p.body.contains("mcp-forge"), "{}", p.body);
    // Nor in the built pages: no name, no icon, no "M".
    let b = Browser::new(&h);
    for p in [
        b.get(&format!("https://{BASE}/operator/login")).await,
        missing(&b).await,
    ] {
        let icon = between(&p.body, "<link rel=\"icon\" href=\"", "\"").unwrap();
        assert_eq!(icon, "data:,");
        let v = tag(&p);
        assert_eq!((&v["name"], &v["branded"]), (&json!(""), &json!(true)));
    }
}

/// Only the tenant's branding can't be read: its name, and nobody's mark.
#[tokio::test]
async fn unreadable_tenant_branding_shows_no_mark() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    harborline(&h).await;
    let (t, _) = tenant(&h, Name).await;
    sqlx::query("UPDATE tenant_branding SET settings = '[1]' WHERE tenant_id = $1")
        .bind(h.tenant_id(&t).await.0.to_string())
        .execute(forge_store::pg_test::operator_pool(&h.state.store))
        .await
        .unwrap();
    let p = Browser::new(&h).get(&format!("{}/", site(&t))).await;
    let icon = between(&p.body, "<link rel=\"icon\" href=\"", "\"").unwrap();
    assert_eq!(icon, "data:,");
    let v = tag(&p);
    assert_eq!(
        (&v["name"], &v["branded"]),
        (&json!("Acme Logistics"), &json!(true))
    );
}

// ---- the dashboard and portal, built by Vite and dressed by the server ----------

const OPERATOR: &str = "<meta name=\"forge-mode\" content=\"operator\">";

/// A page of the built web UI, as Vite left it.
fn built(file: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
    std::fs::read_to_string(p.join(file)).expect("npm --prefix ui run build")
}

/// The look in a page's `forge-brand` tag.
fn tag(p: &Page) -> Value {
    let escaped = between(&p.body, "<meta name=\"forge-brand\" content=\"", "\">").expect(&p.body);
    assert!(!escaped.contains(['<', '>']), "{escaped}");
    let json = escaped
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    serde_json::from_str(&json).unwrap()
}

/// A page nobody has, opened in a browser.
async fn missing(b: &Browser) -> Page {
    let accept = [("accept", "text/html"), ("sec-fetch-mode", "navigate")];
    b.send_with(
        Method::GET,
        &format!("https://{BASE}/nowhere"),
        None,
        &accept,
    )
    .await
}

#[tokio::test]
async fn dashboard_page_carries_the_brand() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let (logo, picture) = whole_brand(&h).await;
    set(
        &h,
        json!({ "product_name": "Harborline", "primary_color": "#17635a", "theme": "dark" }),
    )
    .await;
    let b = Browser::new(&h);
    for (at, p) in [
        ("/", b.get(&format!("https://{BASE}/")).await),
        (
            "/operator/login",
            b.get(&format!("https://{BASE}/operator/login")).await,
        ),
        ("404", missing(&b).await),
    ] {
        assert_eq!(p.status, if at == "404" { 404 } else { 200 }, "{at}");
        assert!(p.body.contains("<title>Harborline</title>"), "{at}");
        assert_eq!(p.body.matches("rel=\"icon\"").count(), 1, "{at}");
        let icon = between(&p.body, "<link rel=\"icon\" href=\"", "\"").unwrap();
        assert!(icon.starts_with("/brand/icon?v="), "{at}: {icon}");
        assert_eq!(
            tag(&p),
            json!({ "name": "Harborline", "tenant": null, "branded": true, "logo": logo, "icon": icon,
                    "picture": picture, "primary": "#17635a", "theme": "dark", "powered_by": null }),
            "{at}"
        );
        for dark in [false, true] {
            let c = forge_core::palette("#17635a", dark);
            let rule = format!(
                "{}{{--primary:{};--primary-foreground:{};",
                if dark { ".dark" } else { ":root" },
                c.primary,
                c.on_primary
            );
            assert!(p.body.contains(&rule), "{at}: {rule}");
            assert!(p.body.contains(&format!("--brand:{};", c.link)), "{at}");
        }
        assert!(p.body.contains("html{background:#171815}"), "{at}");
    }
}

#[tokio::test]
async fn portal_page_carries_the_brand() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let (logo, _) = whole_brand(&h).await;
    set(
        &h,
        json!({ "product_name": "Harborline", "primary_color": "#17635a", "theme": "light" }),
    )
    .await;
    for own in [Nothing, Name] {
        let (t, d) = tenant(&h, own).await;
        let b = Browser::with_hosts(&h, &[&d]);
        for (origin, prefix) in [
            (site(&t), format!("/t/{t}")),
            (format!("https://{d}"), String::new()),
        ] {
            let p = b.get(&format!("{origin}/")).await;
            assert_eq!(p.status, 200, "{}", p.body);
            let v = tag(&p);
            let icon = v["icon"].as_str().unwrap();
            assert!(p
                .body
                .contains(&format!("<link rel=\"icon\" href=\"{icon}\"")));
            if own == Nothing {
                assert!(p
                    .body
                    .contains("<title>Acme Logistics · Harborline</title>"));
                assert_eq!(
                    (&v["name"], &v["tenant"]),
                    (&json!("Harborline"), &json!("Acme Logistics"))
                );
                assert_eq!((&v["logo"], &v["theme"]), (&json!(logo), &json!("light")));
                assert_eq!(v["powered_by"], Value::Null);
            } else {
                assert!(p.body.contains("<title>Northwind</title>"));
                assert_eq!(
                    (&v["name"], &v["tenant"]),
                    (&json!("Northwind"), &Value::Null)
                );
                // Its people choose light or dark themselves.
                assert_eq!((&v["logo"], &v["theme"]), (&Value::Null, &json!("choice")));
                assert_eq!(v["powered_by"], "Harborline");
                assert_eq!(icon, format!("{prefix}/branding/icon"));
            }
            // The same look, for the page to read again.
            let r = b.get(&format!("{origin}/api/branding")).await;
            let r: Value = serde_json::from_str(&r.body).unwrap();
            assert_eq!(r["effective"], v);
            assert_eq!(r["name"], "Acme Logistics");
        }
    }
}

/// A tenant's own colour is never mixed with shades of the operator's.
#[tokio::test]
async fn a_tenants_colour_isnt_mixed_with_the_operators() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    harborline(&h).await;
    for (own, ours) in [(Color, false), (Name, true), (Nothing, true)] {
        let (t, _) = tenant(&h, own).await;
        let p = Browser::new(&h).get(&format!("{}/", site(&t))).await;
        assert_eq!(p.body.contains("--brand-tint:"), ours, "{own:?}");
    }
}

#[tokio::test]
async fn unbranded_shells_are_unchanged() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let (t, _) = tenant(&h, Nothing).await;
    let b = Browser::new(&h);
    let head = |file: &str, extra: &str| built(file).replace("</head>", &format!("{extra}</head>"));
    let root = b.get(&format!("https://{BASE}/")).await;
    assert_eq!(root.body, head("index.html", OPERATOR));
    let lost = missing(&b).await;
    let mark = format!("{OPERATOR}<meta name=\"forge-not-found\" content=\"1\">");
    assert_eq!(lost.body, head("index.html", &mark));
    let portal = b.get(&format!("{}/", site(&t))).await;
    let base = "<meta name=\"forge-base\" content=\"\">";
    let ours = format!("<meta name=\"forge-base\" content=\"/t/{t}\">");
    assert_eq!(portal.body, built("portal.html").replace(base, &ours));
    let r = b.get(&format!("{}/api/branding", site(&t))).await;
    let r: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(
        r["effective"],
        json!({ "name": "Acme Logistics", "tenant": null, "branded": false, "logo": null, "icon": null,
                "picture": null, "primary": null, "theme": "choice", "powered_by": "mcp-forge" })
    );
}

#[tokio::test]
async fn odd_names_stay_inside_the_meta_tag() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let odd = "\"></title><script>x</script> R&D's \u{1f6a2}";
    set(&h, json!({ "product_name": odd })).await;
    let (t, _) = tenant(&h, Nothing).await;
    let b = Browser::new(&h);
    for url in [format!("https://{BASE}/"), format!("{}/", site(&t))] {
        let p = b.get(&url).await;
        assert_eq!(tag(&p)["name"], odd);
        assert!(!p.body.contains("<script>x"), "{}", p.body);
    }
}

/// Today's picture has "mcp-forge" drawn on it.
#[tokio::test]
async fn a_named_install_never_shows_the_old_picture() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let (t, d) = tenant(&h, Nothing).await;
    let b = Browser::with_hosts(&h, &[&d]);
    let pages = [
        format!("https://{BASE}/login"),
        format!("{}/auth/login?here=1", site(&t)),
        format!("https://{d}/auth/login?here=1"),
    ];
    // Without a name the rest stays as it was.
    upload(&h, BrandImage::Logo, png(64, 64, "ours")).await;
    let p = b.get(&pages[0]).await;
    assert!(p.body.contains("/auth/static/stack.png"), "{}", p.body);
    set(&h, json!({ "product_name": "Harborline" })).await;
    for url in pages {
        let p = b.get(&url).await;
        assert!(p.body.contains("Harborline"), "{url}: {}", p.body);
        assert!(!p.body.contains("stack.png"), "{url}: {}", p.body);
    }
}
