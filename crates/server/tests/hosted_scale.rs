//! Several hosted nodes on one Postgres and one Redis acting as one.
//! Needs MCP_FORGE_TEST_REDIS_URL (and MCP_FORGE_PG_ADMIN_URL).
#![cfg(feature = "hosted")]

mod hosted_common;

use std::time::Duration;

use hosted_common::{Hosted, BASE};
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
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/projects/shop/keys"),
            json!({ "name": "agent" }),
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
