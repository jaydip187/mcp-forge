//! Prometheus metrics on their own listener.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::json;
use uuid::Uuid;

/// The metrics listener for `h`, on a port of its own.
async fn metrics_url(h: &Hosted) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = mcp_forge::hosted::metrics::router(h.state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/metrics")
}

/// The value of the series starting with `prefix` (0 when absent).
fn value(text: &str, prefix: &str) -> u64 {
    text.lines()
        .find(|l| l.starts_with(prefix))
        .and_then(|l| l.rsplit(' ').next())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

#[tokio::test]
async fn metrics_only_on_their_port() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let url = metrics_url(&h).await;
    let r = reqwest::get(&url).await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/plain; version=0.0.4"));
    let text = r.text().await.unwrap();
    assert!(text.contains("forge_build_info{version=\""), "{text}");
    // Not on the public listener, under any host.
    for host in [BASE.to_owned(), format!("acme.{BASE}")] {
        let r = h
            .http(&host)
            .get(h.url(&host, "/metrics"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404, "{host}");
    }
}

#[tokio::test]
async fn counters_move_after_traffic() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let url = metrics_url(&h).await;
    let before = reqwest::get(&url).await.unwrap().text().await.unwrap();

    let t = format!("m{}", &Uuid::new_v4().simple().to_string()[..10]);
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    // Loopback is refused in hosted mode: the call runs and fails.
    let tool = json!({
        "name": "a", "description": "A tool", "enabled": true,
        "kind": { "type": "http", "method": "GET", "base_url": "http://127.0.0.1:9", "path_template": "/x" }
    });
    let bundle = json!({ "version": 1, "tools": [tool] }).to_string();
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    h.allow_keys(&t).await;
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/projects/shop/keys"),
            json!({ "name": "agent", "owner": h.owner(&t).await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let c = h.connect(&t, "shop", &key).await;
    let (_, text) = call(&c, "a").await;
    assert!(text.contains("not allowed"), "{text}");
    // Calls are counted when logged.
    let mut after = String::new();
    for _ in 0..40 {
        after = reqwest::get(&url).await.unwrap().text().await.unwrap();
        if value(&after, "forge_tool_calls_total{status=\"error\"}")
            > value(&before, "forge_tool_calls_total{status=\"error\"}")
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    for series in [
        "forge_tool_calls_total{status=\"error\"}",
        "forge_tool_call_duration_seconds_count",
        "forge_mcp_requests_total{method=\"POST\"}",
        "forge_http_requests_total{route=\"/operator/v1/tenants\",status=\"2xx\"}",
    ] {
        assert!(
            value(&after, series) > value(&before, series),
            "{series}:\n{after}"
        );
    }
    // No tenant in any label.
    assert!(!after.contains(&t), "{after}");
}
