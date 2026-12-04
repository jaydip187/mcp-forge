//! Hosted tools can't reach private, loopback or metadata addresses, by any
//! spelling, and neither can OAuth token requests.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::{call, Hosted};
use reqwest::Method;
use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn hosted_ssrf_suite() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    // Listening on loopback: it must never be reached.
    let trap = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&trap)
        .await;
    let port = trap.address().port();
    let targets = [
        ("loopback", format!("http://127.0.0.1:{port}")),
        ("metadata", "http://169.254.169.254".to_owned()),
        ("ipv6_loopback", format!("http://[::1]:{port}")),
        ("localhost", format!("http://localhost:{port}")),
        ("hex_loopback", format!("http://0x7f000001:{port}")),
        ("private", "http://10.0.0.1".to_owned()),
        ("mapped_v6", format!("http://[::ffff:127.0.0.1]:{port}")),
    ];
    let mut tools: Vec<_> = targets
        .iter()
        .map(|(name, url)| {
            json!({
                "name": name, "description": "Reach somewhere",
                "kind": { "type": "http", "method": "GET", "base_url": url, "path_template": "/" }
            })
        })
        .collect();
    tools.push(json!({
        "name": "oauth_private", "description": "Token from a private address",
        "kind": { "type": "http", "method": "GET", "base_url": "https://api.example.com", "path_template": "/" },
        "auth": "cc"
    }));
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "cc",
            "kind": { "type": "oauth2_client_credentials", "token_url": "https://10.0.0.1/token", "client_id": "app" },
            "secret_ref": "env:CC_SECRET"
        }],
        "tools": tools
    })
    .to_string();
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": "acme", "name": "Acme" }),
    )
    .await;
    h.ok(
        Method::PUT,
        "/tenants/acme/secrets/CC_SECRET",
        json!({ "value": "s" }),
    )
    .await;
    let v = h
        .ok(
            Method::POST,
            "/tenants/acme/projects?dry_run=false",
            json!({ "slug": "p", "name": "P", "bundle": bundle }),
        )
        .await;
    assert_eq!(v["policy"]["needs_setup"], json!([]), "{v}");
    let key = h
        .ok(
            Method::POST,
            "/tenants/acme/projects/p/keys",
            json!({ "name": "agent" }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let c = h.connect("acme", "p", &key).await;
    let names = targets.iter().map(|(n, _)| *n).chain(["oauth_private"]);
    for name in names {
        let (is_error, text) = call(&c, name).await;
        assert!(is_error, "{name}: {text}");
        assert!(text.contains("destination not allowed"), "{name}: {text}");
    }
    c.cancel().await.unwrap();
    // `expect(0)` is checked when the trap drops.
}
