//! The Phase 1 ship criterion, over HTTP only: an operator sets up a tenant
//! and an agent's MCP calls reach the upstream with the tenant's secret.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn operator_to_agent_end_to_end() {
    // The upstream is a local mock, so tools may reach loopback here.
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(header("x-api-key", "upstream-secret-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "orders": ["A-1"] })))
        .expect(1)
        .mount(&upstream)
        .await;

    // 1. Tenant.
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": "acme", "name": "Acme" }),
    )
    .await;
    // 2. Project from a bundle.
    let bundle = json!({
        "version": 1,
        "auth_configs": [{
            "name": "shop", "kind": { "type": "api_key", "location": "header", "name": "x-api-key" },
            "secret_ref": "env:UPSTREAM_KEY"
        }],
        "tools": [{
            "name": "list_orders", "description": "List the shop's orders",
            "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": "/orders" },
            "auth": "shop"
        }]
    })
    .to_string();
    let v = h
        .ok(
            Method::POST,
            "/tenants/acme/projects?dry_run=false",
            json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
        )
        .await;
    assert_eq!(v["policy"]["secrets_to_provide"], json!(["UPSTREAM_KEY"]));
    assert_eq!(v["policy"]["needs_setup"], json!(["list_orders"]));
    // 3. Secret.
    h.ok(
        Method::PUT,
        "/tenants/acme/secrets/UPSTREAM_KEY",
        json!({ "value": "upstream-secret-1" }),
    )
    .await;
    // 4. Enable the tool.
    let v = h
        .ok(
            Method::PATCH,
            "/tenants/acme/projects/shop/tools/list_orders",
            json!({ "enabled": true }),
        )
        .await;
    assert_eq!(v["enabled"], true);
    // 5. Key.
    h.allow_keys("acme").await;
    let key = h
        .ok(
            Method::POST,
            "/tenants/acme/projects/shop/keys",
            json!({ "name": "agent", "owner": h.owner("acme").await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    // 6. The agent lists and calls the tool.
    let c = h.connect("acme", "shop", &key).await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "list_orders");
    let (is_error, text) = call(&c, "list_orders").await;
    assert!(!is_error, "{text}");
    assert!(text.contains("A-1"), "{text}");
    c.cancel().await.unwrap();

    // 7. Another tenant's key doesn't open acme.
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": "globex", "name": "Globex" }),
    )
    .await;
    h.ok(
        Method::POST,
        "/tenants/globex/projects?dry_run=false",
        json!({ "slug": "shop", "name": "Shop", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    h.allow_keys("globex").await;
    let other = h
        .ok(
            Method::POST,
            "/tenants/globex/projects/shop/keys",
            json!({ "name": "agent", "owner": h.owner("globex").await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let host = format!("acme.{BASE}");
    let r = h
        .http(&host)
        .post(h.url(&host, "/mcp/shop"))
        .header("accept", "application/json, text/event-stream")
        .bearer_auth(&other)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // The operator API itself isn't open to MCP keys.
    let (s, _) = h.api(Method::GET, "/tenants", &key, json!(null)).await;
    assert_eq!(s, 401);
}
