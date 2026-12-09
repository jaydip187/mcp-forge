//! The Phase 2 ship criterion, over HTTP only: one template, two tenants
//! with their own values and secrets, an edit that survives an automatic
//! update to a new version.
#![cfg(feature = "hosted")]

mod hosted_common;

use std::time::Duration;

use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use rmcp::service::{NotificationContext, RoleClient, RunningService};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, ServiceExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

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
        StreamableHttpClientTransportConfig::with_uri(h.url(&host, "/mcp/crm")).auth_header(key);
    let c = Watcher { changed: tx }
        .serve(StreamableHttpClientTransport::with_client(
            h.http(&host),
            config,
        ))
        .await
        .unwrap();
    (c, rx)
}

const V1: &str = r#"version: 2
variables:
  api: { type: url, description: "The customer's API root" }
secrets:
  key: { description: "The customer's API key" }
overridable: [description, enabled]
auth_configs:
- name: crm
  kind: { type: api_key, location: header, name: x-api-key }
  secret_ref: "{{secret.key}}"
tools:
- name: list_items
  key: list
  description: List items
  auth: crm
  kind: { type: http, method: GET, base_url: "{{var.api}}", path_template: /items }
"#;

const V2_TOOL: &str = r#"- name: count_items
  key: count
  description: Count items
  auth: crm
  kind: { type: http, method: GET, base_url: "{{var.api}}", path_template: /count }
"#;

#[tokio::test]
async fn template_lifecycle_end_to_end() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let upstream = MockServer::start().await;
    for (who, secret) in [("acme", "acme-secret"), ("globex", "globex-secret")] {
        Mock::given(method("GET"))
            .and(path(format!("/{who}/items")))
            .and(header("x-api-key", secret))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "tenant": who })))
            .mount(&upstream)
            .await;
    }

    // The operator's template, rolled out automatically.
    h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": "crm", "name": "CRM", "rollout": "auto" }),
    )
    .await;
    h.ok(
        Method::POST,
        "/templates/crm/versions",
        json!({ "document": V1, "label": "first" }),
    )
    .await;
    h.ok(
        Method::POST,
        "/templates/crm/versions/1/publish",
        Value::Null,
    )
    .await;

    // Two tenants, each with its own API root and key.
    let mut keys = Vec::new();
    for who in ["acme", "globex"] {
        h.ok(
            Method::POST,
            "/tenants",
            json!({ "slug": who, "name": who }),
        )
        .await;
        let r = h
            .ok(
                Method::POST,
                &format!("/tenants/{who}/projects?dry_run=false"),
                json!({ "slug": "crm", "name": "CRM", "template": "crm",
                        "variables": { "api": format!("{}/{who}", upstream.uri()) } }),
            )
            .await;
        assert_eq!(r["policy"]["needs_setup"], json!(["list_items"]), "{r}");
        h.ok(
            Method::PUT,
            &format!("/tenants/{who}/secrets/key"),
            json!({ "value": format!("{who}-secret") }),
        )
        .await;
        h.ok(
            Method::PATCH,
            &format!("/tenants/{who}/projects/crm/tools/list_items"),
            json!({ "enabled": true }),
        )
        .await;
        h.allow_keys(who).await;
        keys.push(
            h.ok(
                Method::POST,
                &format!("/tenants/{who}/projects/crm/keys"),
                json!({ "name": "agent", "owner": h.owner(&who).await }),
            )
            .await["key"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    // Acme rewrites the description, which the template allows.
    h.ok(
        Method::PATCH,
        "/tenants/acme/projects/crm/tools/list_items",
        json!({ "description": "Acme's own items" }),
    )
    .await;

    // Each agent reaches its own tenant's API with its own key.
    let (acme, mut changed) = watch(&h, "acme", &keys[0]).await;
    let (globex, _) = watch(&h, "globex", &keys[1]).await;
    for (c, who) in [(&acme, "acme"), (&globex, "globex")] {
        let r = c
            .call_tool(rmcp::model::CallToolRequestParams::new("list_items"))
            .await
            .unwrap();
        let text: String = r
            .content
            .iter()
            .filter_map(|x| x.as_text().map(|t| t.text.clone()))
            .collect();
        assert_ne!(r.is_error, Some(true), "{text}");
        assert!(text.contains(who), "{who}: {text}");
    }

    // The operator hears when a rollout finishes.
    let hooks = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&hooks)
        .await;
    h.ok(
        Method::POST,
        "/webhooks",
        json!({ "url": format!("{}/in", hooks.uri()), "events": ["template.rollout_completed"] }),
    )
    .await;

    // Version 2 adds a tool; publishing rolls it out to both tenants.
    h.ok(
        Method::POST,
        "/templates/crm/versions",
        json!({ "document": format!("{V1}{V2_TOOL}"), "changelog": "Adds count_items" }),
    )
    .await;
    h.ok(
        Method::POST,
        "/templates/crm/versions/2/publish",
        Value::Null,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), changed.recv())
        .await
        .expect("no tools/list_changed within 5 s")
        .unwrap();
    let mut done = false;
    for _ in 0..50 {
        let st = h
            .ok(Method::GET, "/templates/crm/rollout", Value::Null)
            .await;
        if st["running"] == false && st["instances"]["2"] == 2 {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(done, "the rollout didn't reach both tenants");
    let mut finished = None;
    for _ in 0..50 {
        mcp_forge::hosted::webhooks::deliver_due(&h.state, chrono::Utc::now()).await;
        let got = hooks.received_requests().await.unwrap();
        if let Some(r) = got.first() {
            finished = Some(serde_json::from_slice::<Value>(&r.body).unwrap());
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ev = finished.expect("no template.rollout_completed webhook");
    assert_eq!(ev["type"], "template.rollout_completed");
    assert_eq!(ev["data"]["template"], "crm");
    assert_eq!(ev["data"]["version"], 2);
    assert_eq!(ev["data"]["updated"], 2);
    assert_eq!(ev["data"]["failed"], 0);

    let tools = acme.list_all_tools().await.unwrap();
    let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(names, ["count_items", "list_items"]);
    let list = tools.iter().find(|t| t.name == "list_items").unwrap();
    assert_eq!(list.description.as_deref(), Some("Acme's own items"));
    assert_eq!(globex.list_all_tools().await.unwrap().len(), 2);
    // Still each tenant's own upstream after the update.
    let (c, _) = (h.connect("globex", "crm", &keys[1]).await, ());
    let (is_error, text) = call(&c, "list_items").await;
    assert!(!is_error && text.contains("globex"), "{text}");
}
