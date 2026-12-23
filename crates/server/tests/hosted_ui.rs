//! The tenant portal and operator console pages: on the right hosts only,
//! with their security headers, and where sign-in lands.

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::json;
use uuid::Uuid;

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

async fn tenant(h: &Hosted) -> String {
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    t
}

async fn get(h: &Hosted, host: &str, path: &str) -> (u16, reqwest::header::HeaderMap, String) {
    let r = reqwest::Client::builder()
        .resolve(host.split('/').next().unwrap(), h.addr)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(h.url(host, path))
        .send()
        .await
        .unwrap();
    let (s, hd) = (r.status().as_u16(), r.headers().clone());
    (s, hd, r.text().await.unwrap())
}

fn navigation(h: &Hosted, host: &str, path: &str) -> reqwest::RequestBuilder {
    reqwest::Client::builder()
        .resolve(host.split('/').next().unwrap(), h.addr)
        .build()
        .unwrap()
        .get(h.url(host, path))
        .header("accept", "text/html")
}

async fn assert_json_404(r: reqwest::Response) {
    assert_eq!(r.status(), 404);
    assert_eq!(r.headers()["content-type"], "application/json");
    assert!(!r.text().await.unwrap().contains("forge-not-found"));
}

#[tokio::test]
async fn html_navigation_only() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let html = navigation(&h, BASE, "/old/bookmark").send().await.unwrap();
    assert_eq!(html.status(), 404);
    assert!(html.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    assert_eq!(html.headers()["cache-control"], "no-store");
    assert!(html.headers().contains_key("content-security-policy"));
    let body = html.text().await.unwrap();
    assert!(body.contains("forge-not-found"));
    assert!(body.contains("name=\"forge-mode\" content=\"operator\""));
    assert!(body.contains("src=\"/assets/"));
    for path in [
        "/operator/v1/unknown",
        "/operator/auth/unknown",
        "/api/gone",
        "/assets/gone.js",
        "/oauth/gone",
        "/mcp/gone/extra",
        "/auth/gone",
        "/t/acme/gone",
        "/.well-known/gone",
        "/internal/gone",
    ] {
        assert_json_404(navigation(&h, BASE, path).send().await.unwrap()).await;
    }
    assert_json_404(
        navigation(&h, "outside.example", "/gone")
            .send()
            .await
            .unwrap(),
    )
    .await;
    let (s, hd, _) = get(&h, BASE, "/old/bookmark").await;
    assert_eq!(s, 404);
    assert_eq!(hd["content-type"], "application/json");
}

#[tokio::test]
async fn ui_served_only_where_configured() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    let site = format!("{BASE}/t/{t}");
    // Portal: the tenant's site.
    let (s, _, body) = get(&h, &site, "/").await;
    assert_eq!(s, 200);
    assert!(body.contains("forge-portal"), "{body}");
    assert_eq!(get(&h, BASE, &format!("/t/{t}")).await.0, 200);
    // Console: the base domain only.
    let (s, _, body) = get(&h, BASE, "/").await;
    assert_eq!(s, 200);
    assert!(body.contains("content=\"operator\""), "{body}");
    for query in ["", "?tab=auth&next=//other.example&v=%2F&v=a+b"] {
        let (s, hd, _) = get(&h, BASE, &format!("/console{query}")).await;
        assert_eq!(s, 302);
        assert_eq!(hd["location"], format!("/{query}"));
        assert_eq!(hd["cache-control"], "no-store");
    }
    assert_eq!(get(&h, &site, "/console").await.0, 404);
    // A verified custom domain serves its tenant's portal only.
    let custom = format!("{t}.example.org");
    let id = h
        .state
        .store
        .operator()
        .tenant_by_slug(&t)
        .await
        .unwrap()
        .id;
    let tenant_store = h.state.store.tenant(id);
    tenant_store.add_domain(&custom, 1).await.unwrap();
    tenant_store
        .record_domain_check(&custom, true, None)
        .await
        .unwrap();
    let (s, _, portal) = get(&h, &custom, "/").await;
    assert_eq!(s, 200);
    assert!(portal.contains("forge-portal"));
    assert!(!portal.contains("forge-mode"));
    assert_eq!(get(&h, &custom, "/console").await.0, 404);
    for host in [&site, &custom] {
        assert_json_404(navigation(&h, host, "/gone").send().await.unwrap()).await;
    }
    // An unknown tenant has no portal.
    let ghost = format!("{BASE}/t/{}", uniq("nobody"));
    assert_eq!(get(&h, &ghost, "/").await.0, 404);
    assert_eq!(get(&h, &ghost, "/console").await.0, 404);
    // Built assets are served where the pages are.
    let asset = body
        .split("/assets/")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("the console page loads a bundle")
        .to_owned();
    for host in [BASE, custom.as_str()] {
        let (s, hd, _) = get(&h, host, &format!("/assets/{asset}")).await;
        assert_eq!(s, 200, "{host}");
        assert!(hd["cache-control"].to_str().unwrap().contains("immutable"));
    }

    // The console flag works independently of the portal flag.
    let mut state = h.state.clone();
    std::sync::Arc::make_mut(&mut state.cfg).portal = false;
    let h = h.restart_with(state).await;
    let (s, _, body) = get(&h, BASE, "/").await;
    assert_eq!(s, 200);
    assert!(body.contains("content=\"operator\""));
    assert_eq!(get(&h, BASE, "/console").await.0, 302);
    assert_eq!(get(&h, &site, "/").await.0, 404);
    assert_eq!(get(&h, &custom, "/").await.0, 404);

    // Portal only: no console.
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.ui = "portal".into()
    })
    .await
    else {
        return;
    };
    let t = tenant(&h).await;
    let (s, hd, _) = get(&h, BASE, "/").await;
    assert_eq!((s, hd["location"].to_str().unwrap()), (302, "/login"));
    assert_json_404(navigation(&h, BASE, "/gone").send().await.unwrap()).await;
    assert_eq!(get(&h, BASE, "/console").await.0, 404);
    assert_eq!(get(&h, &format!("{BASE}/t/{t}"), "/").await.0, 200);

    // Headless: neither.
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.ui = "none".into()
    })
    .await
    else {
        return;
    };
    let t = tenant(&h).await;
    let (s, hd, _) = get(&h, BASE, "/").await;
    assert_eq!((s, hd["location"].to_str().unwrap()), (302, "/login"));
    assert_json_404(navigation(&h, BASE, "/gone").send().await.unwrap()).await;
    assert_eq!(get(&h, BASE, "/console").await.0, 404);
    assert_eq!(get(&h, &format!("{BASE}/t/{t}"), "/").await.0, 404);
}

#[tokio::test]
async fn tenant_subdomain_is_not_found() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    let old = format!("{t}.{BASE}");
    for path in [
        "/",
        "/mcp/crm",
        "/auth/login",
        "/auth/link",
        "/.well-known/oauth-authorization-server",
        "/api/branding",
        "/portal/api/session",
        &format!("/t/{t}/"),
    ] {
        assert_eq!(get(&h, &old, path).await.0, 404, "{path}");
    }
    let site = format!("{BASE}/t/{t}");
    assert_eq!(get(&h, &site, "/").await.0, 200);
    assert_eq!(get(&h, &site, "/auth/login?here=1").await.0, 200);
    assert_eq!(get(&h, &site, "/mcp/crm").await.0, 401);
}

#[tokio::test]
async fn longest_slug_opens() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = format!("{}{}", uniq("s"), "a".repeat(64));
    let t = &t[..64];
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": "Long" }),
    )
    .await;
    assert_eq!(get(&h, &format!("{BASE}/t/{t}"), "/").await.0, 200);
}

#[tokio::test]
async fn console_serves_app_with_operator_marker() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (s, hd, body) = get(&h, BASE, "/").await;
    assert_eq!(s, 200);
    assert_eq!(hd["cache-control"], "no-store");
    // The one app (index.html's root), told it is in operator mode.
    assert!(body.contains("<div id=\"root\">"), "{body}");
    assert!(
        body.contains("<meta name=\"forge-mode\" content=\"operator\">"),
        "{body}"
    );
    assert_eq!(body.matches("name=\"forge-mode\"").count(), 1, "{body}");
    assert!(!body.contains("forge-console"), "{body}");
    // The tenant portal is not in operator mode.
    let t = tenant(&h).await;
    let (_, _, portal) = get(&h, &format!("{BASE}/t/{t}"), "/").await;
    assert!(!portal.contains("forge-mode"), "{portal}");
}

#[tokio::test]
async fn ui_pages_have_csp_and_base_meta() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    let id = h
        .state
        .store
        .operator()
        .tenant_by_slug(&t)
        .await
        .unwrap()
        .id;
    let custom = format!("{t}.example.org");
    let ts = h.state.store.tenant(id);
    ts.add_domain(&custom, 1).await.unwrap();
    ts.record_domain_check(&custom, true, None).await.unwrap();
    for (host, path, base) in [
        (custom, "/".to_owned(), String::new()),
        (BASE.to_owned(), format!("/t/{t}/"), format!("/t/{t}")),
    ] {
        let (_, hd, body) = get(&h, &host, &path).await;
        let csp = hd["content-security-policy"].to_str().unwrap();
        assert!(
            csp.contains("frame-ancestors 'none'") && csp.contains("default-src 'self'"),
            "{csp}"
        );
        assert_eq!(hd["cache-control"], "no-store");
        assert_eq!(hd["x-content-type-options"], "nosniff");
        assert!(
            body.contains(&format!("<meta name=\"forge-base\" content=\"{base}\">")),
            "{path}: {body}"
        );
    }
    // The console (the app in operator mode) has the same headers.
    let (s, hd, _) = get(&h, BASE, "/").await;
    assert_eq!(s, 200);
    let csp = hd["content-security-policy"].to_str().unwrap();
    assert!(
        csp.contains("frame-ancestors 'none'") && csp.contains("default-src 'self'"),
        "{csp}"
    );
    assert_eq!(hd["cache-control"], "no-store");
    assert_eq!(hd["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn sign_in_lands_on_portal() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": uniq("s"), "role": "member" }),
        )
        .await;
    let b = Browser::new(&h);
    let first = b.get(link["url"].as_str().unwrap()).await;
    assert_eq!(first.status, 303, "{}", first.body);
    assert_eq!(
        first.location.as_deref(),
        Some(format!("https://{BASE}/t/{t}/").as_str())
    );
    // Headless deployments keep the plain "signed in" page.
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.ui = "none".into()
    })
    .await
    else {
        return;
    };
    let t = tenant(&h).await;
    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": uniq("s"), "role": "member" }),
        )
        .await;
    let page = Browser::new(&h).get(link["url"].as_str().unwrap()).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("signed in"), "{}", page.body);
}

#[tokio::test]
async fn operator_sign_in_has_its_own_address() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    for path in ["/operator/login", "/operator/forgot-password"] {
        let (s, hd, body) = get(&h, BASE, path).await;
        assert_eq!(s, 200, "{path}");
        assert!(body.contains("content=\"operator\""), "{body}");
        // Light from the first paint, whatever the computer's theme.
        assert!(
            body.contains("html{background:#fcfaf6!important}"),
            "{body}"
        );
        assert_eq!(hd["cache-control"], "no-store");
        assert!(hd.contains_key("content-security-policy"));
        assert_eq!(
            get(&h, &format!("{BASE}/t/{t}"), path).await.0,
            404,
            "{path}"
        );
        assert_eq!(get(&h, BASE, &format!("/t/{t}{path}")).await.0, 404);
    }
    let (_, _, dashboard) = get(&h, BASE, "/").await;
    assert!(!dashboard.contains("#fcfaf6!important"));
    let Some(off) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.ui = "portal".into()
    })
    .await
    else {
        return;
    };
    for path in ["/operator/login", "/operator/forgot-password"] {
        assert_eq!(get(&off, BASE, path).await.0, 404, "dashboard off");
    }
}
