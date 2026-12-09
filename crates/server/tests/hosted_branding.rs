//! Phase 6b: tenant branding (name, colours, logo) on the portal, the
//! sign-in and consent pages, and the operator's upstream User-Agent.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::{call, Hosted, BASE, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR-logo-bytes";
const WEBP: &[u8] = b"RIFF\x20\0\0\0WEBPVP8 -logo-bytes";

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

async fn tenant(h: &Hosted) -> String {
    let t = uniq("t");
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": "Acme" }),
    )
    .await;
    t
}

fn host(t: &str) -> String {
    format!("{t}.{BASE}")
}

/// Puts a logo through the operator API.
async fn operator_logo(h: &Hosted, t: &str, bytes: &[u8], ct: &str) -> u16 {
    h.http(BASE)
        .put(h.url(BASE, &format!("/operator/v1/tenants/{t}/branding/logo")))
        .bearer_auth(BOOT)
        .header("content-type", ct)
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// GET on a tenant host: status, headers, body bytes.
async fn fetch(h: &Hosted, t: &str, p: &str) -> (u16, reqwest::header::HeaderMap, Vec<u8>) {
    let r = h
        .http(&host(t))
        .get(h.url(&host(t), p))
        .send()
        .await
        .unwrap();
    let (s, hd) = (r.status().as_u16(), r.headers().clone());
    (s, hd, r.bytes().await.unwrap().to_vec())
}

/// An embed-signed-in admin: browser and CSRF token.
async fn admin(h: &Hosted, t: &str, role: &str) -> (Browser, String) {
    let sub = uniq("sub");
    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": sub, "email": format!("{sub}@acme.test"), "role": role }),
        )
        .await;
    let b = Browser::new(h, &[t]);
    assert!(b.follow(link["url"].as_str().unwrap()).await.status < 400);
    let (s, session) = b
        .api(
            Method::GET,
            &format!("https://{}/portal/api/session", host(t)),
            None,
            None,
        )
        .await;
    assert_eq!(s, 200);
    let csrf = session["csrf"].as_str().unwrap().to_owned();
    (b, csrf)
}

#[tokio::test]
async fn branding_round_trip_and_public_read() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    // Nothing set: defaults.
    let (s, _, b) = fetch(&h, &t, "/api/branding").await;
    assert_eq!(s, 200);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["name"], "Acme");
    assert_eq!(v["product_name"], Value::Null);
    assert_eq!(v["logo_url"], Value::Null);
    assert_eq!(v["hide_powered_by"], false);

    let set =
        json!({ "product_name": "Acme AI", "primary_color": "#112233", "accent_color": "#AABBCC" });
    let got = h
        .ok(Method::PUT, &format!("/tenants/{t}/branding"), set)
        .await;
    assert_eq!(got["product_name"], "Acme AI");
    assert_eq!(
        got["accent_color"], "#aabbcc",
        "colours are stored lower case"
    );
    let got = h
        .ok(Method::GET, &format!("/tenants/{t}/branding"), Value::Null)
        .await;
    assert_eq!(got["primary_color"], "#112233");
    for bad in [
        json!({ "primary_color": "red" }),
        json!({ "accent_color": "#12345" }),
        json!({ "product_name": "x".repeat(61) }),
        json!({ "product_name": "" }),
        json!({ "font": "Comic Sans" }),
    ] {
        let (s, _) = h
            .api(
                Method::PUT,
                &format!("/tenants/{t}/branding"),
                BOOT,
                bad.clone(),
            )
            .await;
        assert_eq!(s, 422, "{bad}");
    }

    assert_eq!(operator_logo(&h, &t, PNG, "image/png").await, 204);
    let (s, _, b) = fetch(&h, &t, "/api/branding").await;
    assert_eq!(s, 200);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["product_name"], "Acme AI");
    assert_eq!(v["primary_color"], "#112233");
    assert_eq!(v["logo_url"], format!("https://{}/branding/logo", host(&t)));
    let (s, hd, b) = fetch(&h, &t, "/branding/logo").await;
    assert_eq!(s, 200);
    assert_eq!(b, PNG);
    assert_eq!(hd["content-type"], "image/png");
    assert_eq!(hd["x-content-type-options"], "nosniff");
    assert_eq!(hd["cache-control"], "public, max-age=300");

    // Path routing reads the same branding.
    let r = h
        .http(BASE)
        .get(h.url(BASE, &format!("/t/{t}/api/branding")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["logo_url"], format!("https://{BASE}/t/{t}/branding/logo"));

    // A portal admin manages the same settings.
    let (b, csrf) = admin(&h, &t, "admin").await;
    let api = format!("https://{}/portal/api/branding", host(&t));
    let (s, v) = b
        .api(
            Method::PUT,
            &api,
            Some(json!({ "product_name": "Acme Tools", "primary_color": "#000000" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["accent_color"], Value::Null, "PUT replaces the settings");
    assert_eq!(
        b.upload(
            Method::PUT,
            &format!("{api}/logo"),
            WEBP.to_vec(),
            "image/webp",
            &csrf
        )
        .await,
        204
    );
    let (_, hd, _) = fetch(&h, &t, "/branding/logo").await;
    assert_eq!(hd["content-type"], "image/webp");
    let (s, _) = b
        .api(Method::DELETE, &format!("{api}/logo"), None, Some(&csrf))
        .await;
    assert_eq!(s, 204);
    assert_eq!(fetch(&h, &t, "/branding/logo").await.0, 404);
    // Members don't manage branding.
    let (m, mcsrf) = admin(&h, &t, "member").await;
    let (s, _) = m
        .api(Method::PUT, &api, Some(json!({})), Some(&mcsrf))
        .await;
    assert_eq!(s, 403);
    let (s, _) = m.api(Method::GET, &api, None, None).await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn logo_must_be_png_or_webp() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
    let html = b"<!doctype html><script>alert(1)</script>";
    for (bytes, ct) in [
        (&svg[..], "image/png"),
        (&svg[..], "image/svg+xml"),
        (&html[..], "image/png"),
        (&b"GIF89a....."[..], "image/gif"),
        (&b""[..], "image/png"),
    ] {
        assert_eq!(operator_logo(&h, &t, bytes, ct).await, 422, "{ct}");
    }
    let mut big = PNG.to_vec();
    big.resize(256 * 1024 + 1, 0);
    assert_eq!(operator_logo(&h, &t, &big, "image/png").await, 422);
    big.truncate(256 * 1024);
    assert_eq!(operator_logo(&h, &t, &big, "image/png").await, 204);
    // The stored type comes from the bytes, not the header.
    assert_eq!(operator_logo(&h, &t, WEBP, "image/png").await, 204);
    let (_, hd, _) = fetch(&h, &t, "/branding/logo").await;
    assert_eq!(hd["content-type"], "image/webp");
    let (s, _) = h
        .api(
            Method::DELETE,
            &format!("/tenants/{t}/branding/logo"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 204);
    assert_eq!(fetch(&h, &t, "/branding/logo").await.0, 404);
}

#[tokio::test]
async fn hide_powered_by_is_operator_only() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    let (b, csrf) = admin(&h, &t, "admin").await;
    let api = format!("https://{}/portal/api/branding", host(&t));
    let (s, _) = b
        .api(
            Method::PUT,
            &api,
            Some(json!({ "hide_powered_by": true })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 403);
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/branding"),
        json!({ "hide_powered_by": true }),
    )
    .await;
    // A portal change keeps the operator's choice.
    let (s, v) = b
        .api(
            Method::PUT,
            &api,
            Some(json!({ "product_name": "Acme AI" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(v["hide_powered_by"], true);
    let (_, _, body) = fetch(&h, &t, "/api/branding").await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["hide_powered_by"], true);
}

#[tokio::test]
async fn consent_page_uses_branding() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = tenant(&h).await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "crm", "name": "CRM", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    let (b, _) = admin(&h, &t, "member").await;
    let origin = format!("https://{}", host(&t));
    let reg = h
        .http(&host(&t))
        .post(h.url(&host(&t), "/oauth/register"))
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
        .append_pair("resource", &format!("{origin}/mcp/crm"));

    let page = b.follow(u.as_str()).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Allow access?"));
    assert!(page.body.contains("Powered by mcp-forge"), "{}", page.body);

    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/branding"),
        json!({ "product_name": "Acme <AI>", "primary_color": "#123456", "hide_powered_by": true }),
    )
    .await;
    assert_eq!(operator_logo(&h, &t, PNG, "image/png").await, 204);
    let page = b.follow(u.as_str()).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Acme &lt;AI&gt;"),
        "escaped product name"
    );
    assert!(!page.body.contains("Acme <AI>"));
    assert!(page.body.contains("#123456"));
    assert!(
        page.body.contains("src=\"/branding/logo\""),
        "{}",
        page.body
    );
    assert!(!page.body.contains("Powered by"));
    let csp = page.headers["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("img-src 'self'"), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
}

#[tokio::test]
async fn upstream_user_agent_is_configurable() {
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, |a| {
        a.user_agent = Some("Acme-MCP/1.0".into())
    })
    .await
    else {
        return;
    };
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ping"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "ok": true })))
        .mount(&up)
        .await;
    let t = tenant(&h).await;
    let bundle = json!({
        "version": 1,
        "tools": [{
            "name": "ping", "description": "Ping",
            "kind": { "type": "http", "method": "GET", "base_url": up.uri(), "path_template": "/ping" }
        }]
    })
    .to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "p", "name": "P", "bundle": bundle }),
    )
    .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}/projects/p/tools/ping"),
        json!({ "enabled": true }),
    )
    .await;
    h.allow_keys(&t).await;
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/projects/p/keys"),
            json!({ "name": "k", "owner": h.owner(&t).await }),
        )
        .await;
    let c = h.connect(&t, "p", key["key"].as_str().unwrap()).await;
    let (is_error, text) = call(&c, "ping").await;
    c.cancel().await.unwrap();
    assert!(!is_error, "{text}");
    let reqs = up.received_requests().await.unwrap();
    assert_eq!(reqs[0].headers["user-agent"], "Acme-MCP/1.0");
}
