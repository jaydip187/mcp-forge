//! Several hosted nodes on one Postgres and one Redis acting as one.
//! Needs MCP_FORGE_TEST_REDIS_URL (and MCP_FORGE_PG_ADMIN_URL).
#![cfg(feature = "hosted")]

mod hosted_common;

use std::time::Duration;

use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use rmcp::service::{NotificationContext, RoleClient, RunningService};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, ServiceExt};
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

fn redis_url() -> Option<String> {
    let u = std::env::var("MCP_FORGE_TEST_REDIS_URL").ok();
    if u.is_none() {
        eprintln!("skipped: MCP_FORGE_TEST_REDIS_URL not set");
    }
    u
}

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

/// A node on the shared test database and `redis`.
async fn node(redis: &str) -> Option<Hosted> {
    let r = redis.to_owned();
    Hosted::start_args(env!("CARGO_CRATE_NAME"), false, None, move |a| {
        a.redis_url = Some(r)
    })
    .await
}

/// A tenant with project `shop` holding two tools (`b` disabled) and an
/// access key for it.
async fn tenant(h: &Hosted) -> (String, String) {
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let tool = |name: &str, enabled: bool| {
        json!({
            "name": name, "description": "A tool", "enabled": enabled,
            "kind": { "type": "http", "method": "GET", "base_url": "https://api.example.com", "path_template": "/x" }
        })
    };
    let bundle = json!({ "version": 1, "tools": [tool("a", true), tool("b", false)] }).to_string();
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
    (t, key)
}

/// Forwards `tools/list_changed` notifications to a channel.
#[derive(Clone)]
struct Watcher {
    changed: mpsc::UnboundedSender<()>,
}

impl ClientHandler for Watcher {
    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        let _ = self.changed.send(());
    }
}

async fn watch(
    h: &Hosted,
    tenant: &str,
    key: &str,
) -> (
    RunningService<RoleClient, Watcher>,
    mpsc::UnboundedReceiver<()>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let host = format!("{tenant}.{BASE}");
    let config =
        StreamableHttpClientTransportConfig::with_uri(h.url(&host, "/mcp/shop")).auth_header(key);
    let c = Watcher { changed: tx }
        .serve(StreamableHttpClientTransport::with_client(
            h.http(&host),
            config,
        ))
        .await
        .unwrap();
    (c, rx)
}

#[tokio::test]
async fn change_reaches_other_node() {
    let Some(url) = redis_url() else { return };
    let Some(a) = node(&url).await else { return };
    let Some(b) = node(&url).await else { return };
    let (t, key) = tenant(&a).await;
    let (session, mut changed) = watch(&b, &t, &key).await;
    assert_eq!(session.list_all_tools().await.unwrap().len(), 1);
    // A change through node A...
    a.ok(
        Method::PATCH,
        &format!("/tenants/{t}/projects/shop/tools/b"),
        json!({ "enabled": true }),
    )
    .await;
    // ...reaches the session held by node B.
    tokio::time::timeout(Duration::from_secs(3), changed.recv())
        .await
        .expect("no tools/list_changed on the other node within 3 s")
        .unwrap();
    assert_eq!(session.list_all_tools().await.unwrap().len(), 2);
}

/// One JSON-RPC message over streamable HTTP; the reply's JSON (from a
/// JSON or SSE body) and the session id header.
async fn rpc(
    h: &Hosted,
    tenant: &str,
    key: &str,
    session: Option<&str>,
    body: serde_json::Value,
) -> (u16, Option<serde_json::Value>, Option<String>) {
    let host = format!("{tenant}.{BASE}");
    let mut req = h
        .http(&host)
        .post(h.url(&host, "/mcp/shop"))
        .bearer_auth(key)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18")
        .json(&body);
    if let Some(s) = session {
        req = req.header("mcp-session-id", s);
    }
    let r = req.send().await.unwrap();
    let status = r.status().as_u16();
    let sid = r
        .headers()
        .get("mcp-session-id")
        .map(|v| v.to_str().unwrap().to_owned());
    let text = r.text().await.unwrap();
    let json = serde_json::from_str(&text).ok().or_else(|| {
        text.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<serde_json::Value>(d.trim()).ok())
            .find(|v| v.get("id").is_some())
    });
    (status, json, sid)
}

#[tokio::test]
async fn session_survives_node() {
    let Some(url) = redis_url() else { return };
    let Some(a) = node(&url).await else { return };
    let Some(b) = node(&url).await else { return };
    let (t, key) = tenant(&a).await;
    let (s, init, sid) = rpc(
        &a,
        &t,
        &key,
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "legacy", "version": "1" } } }),
    )
    .await;
    assert_eq!(s, 200, "{init:?}");
    let sid = sid.expect("a session id");
    let (s, _, _) = rpc(
        &a,
        &t,
        &key,
        Some(&sid),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    assert!(s < 300, "{s}");
    // Node A goes away; its sessions end.
    a.state.shutdown.cancel();
    // Node B never saw this session, and serves it anyway.
    let (s, list, _) = rpc(
        &b,
        &t,
        &key,
        Some(&sid),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    assert_eq!(s, 200, "{list:?}");
    let tools = list.unwrap()["result"]["tools"].as_array().unwrap().len();
    assert_eq!(tools, 1);
}

/// A node with tools allowed to reach loopback (for a local upstream).
async fn open_node(redis: &str) -> Option<Hosted> {
    let r = redis.to_owned();
    Hosted::start_args(env!("CARGO_CRATE_NAME"), true, None, move |a| {
        a.redis_url = Some(r)
    })
    .await
}

async fn healthz(h: &Hosted) -> serde_json::Value {
    h.http(BASE)
        .get(h.url(BASE, "/healthz"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

fn init() -> serde_json::Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "e2e", "version": "1" } } })
}

/// The spec's "done when" for Phase 4, on two nodes sharing Postgres and
/// Redis: one rate limit, one concurrency cap and one change stream for
/// both; and with Redis gone a node keeps serving and says so.
#[tokio::test]
async fn two_nodes_end_to_end() {
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let Some(url) = redis_url() else { return };
    let Some(a) = open_node(&url).await else {
        return;
    };
    let Some(b) = open_node(&url).await else {
        return;
    };
    assert_eq!(healthz(&a).await["redis"], "ok");

    // A slow upstream, so a call is still running when the next starts.
    let upstream = MockServer::start().await;
    Mock::given(wiremock::matchers::method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "ok": true }))
                .set_delay(Duration::from_millis(1500)),
        )
        .mount(&upstream)
        .await;

    // A tenant allowed a burst of 5 requests and 1 running call.
    let t = uniq("t");
    a.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": t, "policy": { "limits": {
            "requests_per_sec": 1, "burst": 5, "concurrent_calls": 1 } } }),
    )
    .await;
    let tool = |name: &str, enabled: bool| {
        json!({ "name": name, "description": "A tool", "enabled": enabled,
            "kind": { "type": "http", "method": "GET", "base_url": upstream.uri(), "path_template": "/slow" } })
    };
    let bundle =
        json!({ "version": 1, "tools": [tool("slow", true), tool("later", false)] }).to_string();
    a.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "shop", "name": "Shop", "bundle": bundle }),
    )
    .await;
    a.allow_keys(&t).await;
    let key = a
        .ok(
            Method::POST,
            &format!("/tenants/{t}/projects/shop/keys"),
            json!({ "name": "agent", "owner": a.owner(&t).await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Shared rate limit: 5 requests across both nodes, the 6th is 429
    //    whichever node serves it.
    for i in 0..5 {
        let n = if i % 2 == 0 { &a } else { &b };
        let (s, _, _) = rpc(n, &t, &key, None, init()).await;
        assert_eq!(s, 200, "request {i}");
    }
    let (s, _, _) = rpc(&b, &t, &key, None, init()).await;
    assert_eq!(s, 429, "the 6th request, on node B");
    let (s, _, _) = rpc(&a, &t, &key, None, init()).await;
    assert_eq!(s, 429, "and on node A");

    // Room for the rest of the test.
    a.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "policy": { "limits": { "requests_per_sec": 100, "burst": 200, "concurrent_calls": 1 } } }),
    )
    .await;

    // 2. Shared concurrency cap: a call running on A refuses one on B.
    let ca = a.connect(&t, "shop", &key).await;
    let cb = b.connect(&t, "shop", &key).await;
    let running = tokio::spawn(async move {
        let r = call(&ca, "slow").await;
        (ca, r)
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    let (err, text) = call(&cb, "slow").await;
    assert!(err, "second concurrent call ran: {text}");
    assert!(text.contains("Too many tool calls are running"), "{text}");
    let (ca, (err, text)) = running.await.unwrap();
    assert!(!err, "{text}");
    // Freed afterwards, on either node.
    let (err, text) = call(&cb, "slow").await;
    assert!(!err, "{text}");
    drop(ca);

    // 3. A change through A reaches a session held by B.
    let (session, mut changed) = watch(&b, &t, &key).await;
    a.ok(
        Method::PATCH,
        &format!("/tenants/{t}/projects/shop/tools/later"),
        json!({ "enabled": true }),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(3), changed.recv())
        .await
        .expect("no tools/list_changed on node B within 3 s")
        .unwrap();
    assert_eq!(session.list_all_tools().await.unwrap().len(), 2);

    // 4. Redis gone: a node pointed at a closed port serves, under its own
    //    limits, and reports degraded.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let Some(c) = open_node(&format!("redis://127.0.0.1:{closed}")).await else {
        return;
    };
    let (s, _, _) = rpc(&c, &t, &key, None, init()).await;
    assert_eq!(s, 200);
    let cc = c.connect(&t, "shop", &key).await;
    let (err, text) = call(&cc, "slow").await;
    assert!(!err, "{text}");
    assert_eq!(healthz(&c).await["redis"], "degraded");
}

/// With Redis gone, a session this node doesn't know is "unknown" (404,
/// so the client starts a new one), not a server error.
#[tokio::test]
async fn redis_down_unknown_session_is_404() {
    let Some(url) = redis_url() else { return };
    let Some(a) = node(&url).await else { return };
    let (t, key) = tenant(&a).await;
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let Some(c) = node(&format!("redis://127.0.0.1:{closed}")).await else {
        return;
    };
    let (s, body, _) = rpc(
        &c,
        &t,
        &key,
        Some("not-a-session-this-node-has"),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    assert_eq!(s, 404, "{body:?}");
}
