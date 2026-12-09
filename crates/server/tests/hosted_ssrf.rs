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
    h.allow_keys("acme").await;
    let key = h
        .ok(
            Method::POST,
            "/tenants/acme/projects/p/keys",
            json!({ "name": "agent", "owner": h.owner("acme").await }),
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

#[tokio::test]
async fn database_connections_cant_reach_private_hosts() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    // A plain TCP listener on loopback: no driver may connect to it.
    let trap = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let port = trap.local_addr().unwrap().port();
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": "dbco", "name": "DB Co" }),
    )
    .await;
    h.ok(
        Method::PATCH,
        "/tenants/dbco",
        json!({ "policy": { "capabilities": { "db_connections": true } } }),
    )
    .await;
    let conns = [
        (
            "pg",
            "postgres",
            format!("postgres://u:p@127.0.0.1:{port}/db"),
        ),
        (
            "pg_param",
            "postgres",
            format!("postgres://u:p@db.example.com/db?host=127.0.0.1&port={port}"),
        ),
        ("es", "elasticsearch", "http://10.0.0.1:9200".to_owned()),
        ("cache", "redis", format!("redis://localhost:{port}")),
        (
            "docs",
            "mongodb",
            format!("mongodb://a.example.com:27017,[::1]:{port}/db"),
        ),
    ];
    for (name, _, dsn) in &conns {
        h.ok(
            Method::PUT,
            &format!("/tenants/dbco/secrets/{}", name.to_uppercase()),
            json!({ "value": dsn }),
        )
        .await;
    }
    let bundle = json!({
        "version": 1,
        "db_connections": conns.iter().map(|(name, driver, _)| json!({
            "name": name, "driver": driver, "dsn_ref": format!("env:{}", name.to_uppercase())
        })).collect::<Vec<_>>(),
        "tools": [
            { "name": "q_pg", "description": "Query", "connection": "pg",
              "kind": { "type": "sql", "mode": { "type": "query", "sql": "SELECT 1", "params": [] } } },
            { "name": "q_pg_param", "description": "Query", "connection": "pg_param",
              "kind": { "type": "sql", "mode": { "type": "query", "sql": "SELECT 1", "params": [] } } },
            { "name": "q_es", "description": "Search", "connection": "es",
              "kind": { "type": "nosql", "operation": "search", "target": "products" } },
            { "name": "q_cache", "description": "Get", "connection": "cache",
              "kind": { "type": "nosql", "operation": "get", "target": "k" } },
            { "name": "q_docs", "description": "Find", "connection": "docs",
              "kind": { "type": "nosql", "operation": "find", "target": "products" } }
        ]
    })
    .to_string();
    let v = h
        .ok(
            Method::POST,
            "/tenants/dbco/projects?dry_run=false",
            json!({ "slug": "p", "name": "P", "bundle": bundle }),
        )
        .await;
    assert_eq!(v["policy"]["needs_setup"], json!([]), "{v}");
    h.allow_keys("dbco").await;
    let key = h
        .ok(
            Method::POST,
            "/tenants/dbco/projects/p/keys",
            json!({ "name": "agent", "owner": h.owner("dbco").await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let c = h.connect("dbco", "p", &key).await;
    for name in ["q_pg", "q_pg_param", "q_es", "q_cache", "q_docs"] {
        let (is_error, text) = call(&c, name).await;
        assert!(is_error, "{name}: {text}");
        assert!(text.contains("destination not allowed"), "{name}: {text}");
    }
    c.cancel().await.unwrap();
    assert!(
        trap.accept().is_err(),
        "a driver connected to the loopback trap"
    );
}
