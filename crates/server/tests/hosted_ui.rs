//! The tenant portal and operator console pages: on the right hosts only,
//! with their security headers, and where sign-in lands.
#![cfg(feature = "hosted")]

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
    let r = h.http(host).get(h.url(host, path)).send().await.unwrap();
    let (s, hd) = (r.status().as_u16(), r.headers().clone());
    (s, hd, r.text().await.unwrap())
}

#[tokio::test]
async fn ui_served_only_where_configured() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    let site = format!("{t}.{BASE}");
    // Portal: the tenant's site, both routings.
    let (s, _, body) = get(&h, &site, "/").await;
    assert_eq!(s, 200);
    assert!(body.contains("forge-portal"), "{body}");
    let (s, _, body) = get(&h, BASE, &format!("/t/{t}/")).await;
    assert_eq!(s, 200);
    assert!(body.contains("forge-portal"));
    assert_eq!(get(&h, BASE, &format!("/t/{t}")).await.0, 200);
    // Console: the base domain only.
    let (s, _, body) = get(&h, BASE, "/console").await;
    assert_eq!(s, 200);
    assert!(body.contains("content=\"operator\""), "{body}");
    assert_eq!(get(&h, &site, "/console").await.0, 404);
    assert_eq!(get(&h, BASE, "/").await.0, 404);
    // An unknown tenant has no portal.
    let ghost = format!("{}.{BASE}", uniq("nobody"));
    let r = h.http(&ghost).get(h.url(&ghost, "/")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
    // Built assets are served where the pages are.
    let asset = body
        .split("/assets/")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("the console page loads a bundle")
        .to_owned();
    for host in [BASE, site.as_str()] {
        let (s, hd, _) = get(&h, host, &format!("/assets/{asset}")).await;
        assert_eq!(s, 200, "{host}");
        assert!(hd["cache-control"].to_str().unwrap().contains("immutable"));
    }

    // Portal only: no console.
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.ui = "portal".into()
    })
    .await
    else {
        return;
    };
    let t = tenant(&h).await;
    assert_eq!(get(&h, BASE, "/console").await.0, 404);
    assert_eq!(get(&h, &format!("{t}.{BASE}"), "/").await.0, 200);

    // Headless: neither.
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, |a| {
        a.ui = "none".into()
    })
    .await
    else {
        return;
    };
    let t = tenant(&h).await;
    assert_eq!(get(&h, BASE, "/console").await.0, 404);
    assert_eq!(get(&h, &format!("{t}.{BASE}"), "/").await.0, 404);
}

#[tokio::test]
async fn console_serves_app_with_operator_marker() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (s, hd, body) = get(&h, BASE, "/console").await;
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
    let (_, _, portal) = get(&h, &format!("{t}.{BASE}"), "/").await;
    assert!(!portal.contains("forge-mode"), "{portal}");
}

#[tokio::test]
async fn ui_pages_have_csp_and_base_meta() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    for (host, path, base) in [
        (format!("{t}.{BASE}"), "/".to_owned(), String::new()),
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
    let (s, hd, _) = get(&h, BASE, "/console").await;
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
    let b = Browser::new(&h, &[&t]);
    let first = b.get(link["url"].as_str().unwrap()).await;
    assert_eq!(first.status, 303, "{}", first.body);
    assert_eq!(
        first.location.as_deref(),
        Some(format!("https://{t}.{BASE}/").as_str())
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
    let page = Browser::new(&h, &[&t])
        .get(link["url"].as_str().unwrap())
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("signed in"), "{}", page.body);
}
