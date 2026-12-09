//! The Phase 6b ship criterion, over HTTP only: a tenant on its own
//! verified domain, with its own brand, builds its own tool from the
//! portal and an MCP client calls it on that domain.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::{call, Hosted};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

#[tokio::test]
async fn white_label_end_to_end() {
    let doh = MockServer::start().await;
    let doh_url = format!("{}/dns-query", doh.uri());
    let Some(h) = Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, |a| {
        a.doh_url = Some(doh_url)
    })
    .await
    else {
        return;
    };
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/weather"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "sky": "clear" })))
        .mount(&up)
        .await;

    // The operator onboards Acme: self-service on, egress narrowed.
    let t = uniq("acme");
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": "Acme" }),
    )
    .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "policy": { "capabilities": { "http_tools": true },
                            "egress": { "mode": "allowlist", "hosts": ["127.0.0.1"] } } }),
    )
    .await;

    // Acme's domain, proven through DNS.
    let d = format!("{}.acme.example", uniq("mcp"));
    let claim = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/domains"),
            json!({ "domain": d }),
        )
        .await;
    Mock::given(method("GET"))
        .and(path("/dns-query"))
        .and(query_param("name", format!("_mcp-forge.{d}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "Status": 0,
            "Answer": [{ "name": format!("_mcp-forge.{d}."), "type": 16, "TTL": 60,
                         "data": format!("\"{}\"", claim["txt_value"].as_str().unwrap()) }]
        })))
        .mount(&doh)
        .await;
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/domains/{d}/verify"),
            Value::Null,
        )
        .await;
    assert_eq!(v["verified"], true, "{v}");

    // An admin signs in through an embed link, which now points at the
    // domain, and everything after happens there.
    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": "owner-1", "email": "owner@acme.example", "role": "admin" }),
        )
        .await;
    let url = link["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("https://{d}/")), "{url}");
    let b = Browser::with_hosts(&h, &[&t], &[&d]);
    assert!(b.follow(url).await.status < 400);
    let api = |p: &str| format!("https://{d}/portal/api{p}");
    let (s, session) = b.api(Method::GET, &api("/session"), None, None).await;
    assert_eq!(s, 200, "{session}");
    let csrf = session["csrf"].as_str().unwrap().to_owned();

    // Their brand.
    let (s, _) = b
        .api(
            Method::PUT,
            &api("/branding"),
            Some(json!({ "product_name": "Acme Weather", "primary_color": "#0a7c59" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200);
    let public: Value = h
        .http(&d)
        .get(h.url(&d, "/api/branding"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(public["product_name"], "Acme Weather");

    // Their own MCP server and tool, within policy.
    let (s, _) = b
        .api(
            Method::POST,
            &api("/projects"),
            Some(json!({ "slug": "weather", "name": "Weather" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201);
    let bundle = json!({
        "version": 1,
        "tools": [{ "name": "forecast", "description": "Today's sky",
            "kind": { "type": "http", "method": "GET", "base_url": up.uri(), "path_template": "/weather" } }]
    })
    .to_string();
    let (s, v) = b
        .api(
            Method::POST,
            &api("/projects/weather/import?dry_run=false"),
            Some(json!({ "bundle": bundle })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    h.allow_keys(&t).await;
    let (s, key) = b
        .api(
            Method::POST,
            &api("/projects/weather/keys"),
            Some(json!({ "name": "agent", "owner": h.owner(&t).await })),
            Some(&csrf),
        )
        .await;
    assert!(s == 200 || s == 201, "{s} {key}");
    let key = key["key"].as_str().unwrap().to_owned();

    // An MCP client on the custom domain calls it.
    let c = h.connect_host(&d, "weather", &key).await;
    let (is_error, text) = call(&c, "forecast").await;
    c.cancel().await.unwrap();
    assert!(!is_error, "{text}");
    assert!(text.contains("clear"), "{text}");
    // The OAuth metadata on the domain names the domain.
    let meta: Value = h
        .http(&d)
        .get(h.url(&d, "/.well-known/oauth-protected-resource/mcp/weather"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta["resource"], format!("https://{d}/mcp/weather"));
    // And the ingress may get a certificate for it.
    let ask = h
        .http("mcp.test")
        .get(h.url("mcp.test", &format!("/internal/domains/allowed?domain={d}")))
        .send()
        .await
        .unwrap();
    assert_eq!(ask.status().as_u16(), 200);
}
