//! The operator's own branding: its API, who may use it, and the public
//! image addresses.

mod hosted_common;

use forge_core::BrandImage::{Icon, Logo, Picture};
use hosted_common::brand::{alone, png, set, upload};
use hosted_common::{Hosted, BASE, BOOT};
use reqwest::header::HeaderMap;
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

async fn start() -> Option<Hosted> {
    Hosted::start(env!("CARGO_CRATE_NAME"), false).await
}

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

async fn token(h: &Hosted, scopes: &[&str]) -> String {
    h.ok(
        Method::POST,
        "/tokens",
        json!({ "name": uniq("t"), "scopes": scopes }),
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn get(h: &Hosted, host: &str, path: &str) -> (u16, HeaderMap, Vec<u8>) {
    let r = h.http(host).get(h.url(host, path)).send().await.unwrap();
    let (s, hd) = (r.status().as_u16(), r.headers().clone());
    (s, hd, r.bytes().await.unwrap().to_vec())
}

const FOREVER: &str = "public, max-age=31536000, immutable";

#[tokio::test]
async fn branding_needs_its_own_permission() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let tenants = token(&h, &["tenants:read", "tenants:write"]).await;
    let brand = token(&h, &["branding:write"]).await;
    let body = json!({ "product_name": "Harborline" });
    for (m, p, b) in [
        (Method::GET, "/branding", Value::Null),
        (Method::PUT, "/branding", body.clone()),
        (Method::PUT, "/branding/logo", Value::Null),
        (Method::DELETE, "/branding/logo", Value::Null),
        (Method::DELETE, "/branding", Value::Null),
    ] {
        let (s, v) = h.api(m.clone(), p, &tenants, b.clone()).await;
        assert_eq!(s, 403, "{m} {p}: {v}");
        assert!(v.to_string().contains("branding:write"), "{v}");
        let (s, _) = h.api(m.clone(), p, "nobody", b).await;
        assert_eq!(s, 401, "{m} {p}");
    }
    assert_eq!(h.api(Method::PUT, "/branding", &brand, body).await.0, 200);
    let (s, v) = h.api(Method::GET, "/branding", &brand, Value::Null).await;
    assert_eq!((s, &v["product_name"]), (200, &json!("Harborline")));
}

#[tokio::test]
async fn saves_and_lists_settings() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let nothing = json!({
        "product_name": null, "primary_color": null, "theme": "choice",
        "images": { "logo": null, "icon": null, "picture": null },
    });
    assert_eq!(h.ok(Method::GET, "/branding", Value::Null).await, nothing);
    let v = set(
        &h,
        json!({ "product_name": " Harborline ", "primary_color": "#17635A", "theme": "dark" }),
    )
    .await;
    assert_eq!(v["product_name"], "Harborline");
    assert_eq!(v["primary_color"], "#17635a");
    assert_eq!(v["theme"], "dark");
    // PUT replaces: what is left out goes back to the default.
    let v = set(&h, json!({ "product_name": "Harborline" })).await;
    assert_eq!(
        (&v["primary_color"], &v["theme"]),
        (&Value::Null, &json!("choice"))
    );
    let (s, v) = h
        .api(
            Method::PUT,
            "/branding",
            BOOT,
            json!({ "product_name": "", "primary_color": "red" }),
        )
        .await;
    assert_eq!(s, 422);
    let fields: Vec<&str> = v["error"]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["product_name", "primary_color"], "{v}");
    for bad in [
        json!({ "accent_color": "#112233" }),
        json!({ "theme": "blue" }),
    ] {
        assert_eq!(h.api(Method::PUT, "/branding", BOOT, bad).await.0, 422);
    }
}

#[tokio::test]
async fn images_are_checked() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let refused = |(s, v): (u16, Value), field: &str, why: &str| {
        assert_eq!(s, 422, "{v}");
        let f = &v["error"]["fields"][0];
        assert_eq!(f["field"], field, "{v}");
        assert!(f["message"].as_str().unwrap().contains(why), "{v}");
    };
    refused(
        upload(&h, Logo, b"<svg/>".to_vec()).await,
        "logo",
        "PNG or WebP",
    );
    refused(
        upload(&h, Icon, png(640, 200, "")).await,
        "icon",
        "640 by 200",
    );
    for (kind, side, limit) in [
        (Logo, 64, 256 << 10),
        (Icon, 64, 64 << 10),
        (Picture, 300, 1 << 20),
    ] {
        let mut b = png(side, side, "");
        b.resize(limit, 0);
        assert_eq!(upload(&h, kind, b.clone()).await.0, 200, "{kind:?}");
        // One byte over, and far over, say the same.
        for over in [limit + 1, limit + 70_000] {
            b.resize(over, 0);
            refused(upload(&h, kind, b.clone()).await, kind.as_str(), "at most");
        }
    }
    let (s, v) = upload(&h, Logo, png(120, 80, "a")).await;
    assert_eq!(s, 200);
    let logo = &v["images"]["logo"];
    assert_eq!(logo["content_type"], "image/png");
    assert_eq!((&logo["width"], &logo["height"]), (&json!(120), &json!(80)));
    assert_eq!(logo["size"], png(120, 80, "a").len());
    let version = logo["version"].as_str().unwrap();
    assert_eq!(logo["url"], format!("/brand/logo?v={version}"));
    assert_eq!(
        h.api(Method::PUT, "/branding/banner", BOOT, Value::Null)
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn reset_removes_everything_and_changes_are_audited() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    set(&h, json!({ "product_name": "Audited Name" })).await;
    upload(&h, Logo, png(64, 64, "a")).await;
    h.ok(Method::DELETE, "/branding/logo", Value::Null).await;
    upload(&h, Picture, png(300, 300, "a")).await;
    h.ok(Method::DELETE, "/branding", Value::Null).await;
    let v = h.ok(Method::GET, "/branding", Value::Null).await;
    assert_eq!(v["product_name"], Value::Null);
    assert_eq!(v["images"]["picture"], Value::Null);
    let log = h.ok(Method::GET, "/audit", Value::Null).await;
    let actions: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .take(5)
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "DELETE /branding",
            "PUT /branding/picture",
            "DELETE /branding/logo",
            "PUT /branding/logo",
            "PUT /branding",
        ]
    );
    assert!(!log.to_string().contains("Audited Name"));
}

#[tokio::test]
async fn images_are_cached_by_version() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let (one, two) = (png(64, 64, "one"), png(64, 64, "two"));
    assert_eq!(get(&h, BASE, "/brand/logo").await.0, 404);
    let v = upload(&h, Logo, one.clone()).await.1;
    let old = v["images"]["logo"]["url"].as_str().unwrap().to_owned();
    let (s, hd, b) = get(&h, BASE, &old).await;
    assert_eq!((s, b), (200, one));
    assert_eq!(hd["cache-control"], FOREVER);
    assert_eq!(hd["content-type"], "image/png");
    assert_eq!(hd["x-content-type-options"], "nosniff");
    let v = upload(&h, Logo, two.clone()).await.1;
    let new = v["images"]["logo"]["url"].as_str().unwrap().to_owned();
    assert_ne!(old, new);
    // A page opened before the change still shows a logo, never cached.
    for stale in [
        old.as_str(),
        "/brand/logo",
        "/brand/logo?v=",
        "/brand/logo?x=1",
    ] {
        let (s, hd, b) = get(&h, BASE, stale).await;
        assert_eq!((s, &b), (200, &two), "{stale}");
        assert_eq!(hd["cache-control"], "no-store", "{stale}");
    }
    assert_eq!(get(&h, BASE, &new).await.1["cache-control"], FOREVER);
    assert_eq!(get(&h, BASE, "/brand/picture").await.0, 404);
    assert_eq!(get(&h, BASE, "/brand/banner").await.0, 404);
    h.ok(Method::DELETE, "/branding/logo", Value::Null).await;
    assert_eq!(get(&h, BASE, &new).await.0, 404);
}

#[tokio::test]
async fn images_are_served_on_verified_domains_only() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let v = upload(&h, Logo, png(64, 64, "one")).await.1;
    let url = v["images"]["logo"]["url"].as_str().unwrap().to_owned();
    let (t, domain) = (uniq("t"), format!("{}.example.org", uniq("d")));
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let ts = h.tenant_store(&t).await;
    ts.add_domain(&domain, 5).await.unwrap();
    assert_eq!(get(&h, "other.example.org", &url).await.0, 404);
    ts.record_domain_check(&domain, true, None).await.unwrap();
    let (s, hd, _) = get(&h, &domain, &url).await;
    assert_eq!((s, hd["cache-control"].to_str().unwrap()), (200, FOREVER));
}

#[tokio::test]
async fn icon_falls_back() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let svg = |b: Vec<u8>| String::from_utf8(b).unwrap();
    // Nothing set: the "M".
    let (s, hd, b) = get(&h, BASE, "/brand/icon").await;
    assert_eq!(
        (s, hd["content-type"].to_str().unwrap()),
        (200, "image/svg+xml")
    );
    assert_eq!(hd["content-security-policy"], "default-src 'none'");
    assert_eq!(hd["x-content-type-options"], "nosniff");
    assert!(svg(b).contains("M9 22V10l7 7 7-7v12"));
    // A name: its first letter in the main colour, escaped.
    set(
        &h,
        json!({ "product_name": "<élan> & Co", "primary_color": "#17635a" }),
    )
    .await;
    let b = svg(get(&h, BASE, "/brand/icon").await.2);
    assert!(b.contains(">É</text>") && b.contains("#17635a"), "{b}");
    assert!(!b.contains("<é") && !b.contains("M9 22"), "{b}");
    // No letter or number at all: just the square.
    set(&h, json!({ "product_name": "<&>" })).await;
    assert!(!svg(get(&h, BASE, "/brand/icon").await.2).contains("text"));
    // A square logo serves as icon; a wide one can't.
    upload(&h, Logo, png(200, 64, "wide")).await;
    assert_eq!(
        get(&h, BASE, "/brand/icon").await.1["content-type"],
        "image/svg+xml"
    );
    upload(&h, Logo, png(64, 64, "square")).await;
    assert_eq!(get(&h, BASE, "/brand/icon").await.2, png(64, 64, "square"));
    upload(&h, Icon, png(32, 32, "icon")).await;
    assert_eq!(get(&h, BASE, "/brand/icon").await.2, png(32, 32, "icon"));
}
