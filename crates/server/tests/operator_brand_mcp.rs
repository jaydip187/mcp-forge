//! The name Claude, ChatGPT and other apps show for a server, and that a
//! branded install says "mcp-forge" to nobody.

mod hosted_common;

use std::sync::{Arc, Mutex};

use forge_core::{ProjectInput, ToolInput};
use hosted_common::accounts::uniq;
use hosted_common::brand::{alone, harborline, set};
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, ElicitRequestParams, ElicitResult,
    ElicitationAction, ErrorData, Implementation,
};
use rmcp::service::{RequestContext, RoleClient, RunningService};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientHandler, ServiceExt};
use serde_json::{json, Value};

async fn start() -> Option<Hosted> {
    Hosted::start(env!("CARGO_CRATE_NAME"), true).await
}

/// A client that shows approval questions, and refuses them or lets them
/// time out.
#[derive(Clone, Default)]
struct Asking(Arc<Mutex<Vec<String>>>, /* never answers */ bool);

impl ClientHandler for Asking {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::builder().enable_elicitation().build(),
            Implementation::new("asking-client", "1.0"),
        )
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        let v = serde_json::to_value(&request).unwrap();
        let text = v["message"].as_str().unwrap().to_owned();
        self.0.lock().unwrap().push(text);
        if self.1 {
            std::future::pending::<()>().await;
        }
        Ok(ElicitResult::new(ElicitationAction::Decline))
    }
}

/// A tenant called "Acme Logistics" with `branding`, and a project whose
/// one tool needs approval.
struct Shop {
    slug: String,
    key: String,
}

async fn shop(h: &Hosted, branding: Value, server_name: Option<&str>) -> Shop {
    let slug = uniq("t");
    let body = json!({ "slug": slug, "name": "Acme Logistics" });
    h.ok(Method::POST, "/tenants", body).await;
    h.ok(Method::PUT, &format!("/tenants/{slug}/branding"), branding)
        .await;
    h.allow_keys(&slug).await;
    let ts = h.tenant_store(&slug).await;
    let p = ts
        .create_project(&ProjectInput {
            name: "Orders".into(),
            slug: Some("orders".into()),
        })
        .await
        .unwrap();
    let mut settings = p.settings;
    settings.server_name = server_name.map(Into::into);
    ts.update_project_settings(p.id, &settings).await.unwrap();
    let tool: ToolInput = serde_json::from_value(json!({
        "name": "refund", "description": "Refunds an order", "require_approval": true,
        "kind": { "type": "http", "method": "POST", "base_url": "http://127.0.0.1:9", "path_template": "/refunds" }
    }))
    .unwrap();
    ts.create_tool(p.id, &tool).await.unwrap();
    let key = h.legacy_key(&slug, "orders").await;
    Shop { slug, key }
}

async fn connect(h: &Hosted, s: &Shop, client: Asking) -> RunningService<RoleClient, Asking> {
    let host = format!("{BASE}/t/{}", s.slug);
    let url = h.url(&host, "/mcp/orders");
    let config = StreamableHttpClientTransportConfig::with_uri(url).auth_header(&s.key);
    let transport = StreamableHttpClientTransport::with_client(h.http(&host), config);
    client.serve(transport).await.unwrap()
}

/// The server's name on connecting, and in the question it asks.
async fn names(h: &Hosted, s: &Shop) -> (String, String) {
    let client = Asking::default();
    let asked = client.0.clone();
    let c = connect(h, s, client).await;
    let info = serde_json::to_value(c.peer_info().unwrap()).unwrap();
    let name = info["serverInfo"]["name"].as_str().unwrap().to_owned();
    c.call_tool(CallToolRequestParams::new("refund"))
        .await
        .unwrap();
    c.cancel().await.unwrap();
    let asked = asked.lock().unwrap().pop().expect("nothing was asked");
    let (by, _) = asked
        .split_once(": allow the tool `refund` to run")
        .expect(&asked);
    (name, by.to_owned())
}

fn both(name: &str) -> (String, String) {
    (name.into(), name.into())
}

#[tokio::test]
async fn apps_show_the_right_name() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let inherits = shop(&h, json!({}), None).await;
    let hides = shop(&h, json!({ "hide_powered_by": true }), None).await;
    let named = shop(&h, json!({ "product_name": "Northwind" }), None).await;
    let coloured = shop(&h, json!({ "primary_color": "#2f4b9b" }), None).await;
    let project = shop(
        &h,
        json!({ "product_name": "Northwind" }),
        Some("Orders API"),
    )
    .await;

    // Without a product name nothing changes, whatever else is set.
    for body in [json!({}), json!({ "primary_color": "#17635a" })] {
        set(&h, body).await;
        assert_eq!(names(&h, &inherits).await, both("mcp-forge"));
        assert_eq!(names(&h, &named).await, both("mcp-forge"));
    }
    // The next connection sees a new brand, without a restart.
    harborline(&h).await;
    assert_eq!(names(&h, &inherits).await, both("Harborline"));
    assert_eq!(names(&h, &hides).await, both("Harborline"));
    assert_eq!(names(&h, &named).await, both("Northwind"));
    assert_eq!(names(&h, &coloured).await, both("Acme Logistics"));
    assert_eq!(names(&h, &project).await, both("Orders API"));
    // So does a tenant that names itself, or stops.
    let path = format!("/tenants/{}/branding", inherits.slug);
    let own = json!({ "product_name": "Acme AI" });
    h.ok(Method::PUT, &path, own).await;
    assert_eq!(names(&h, &inherits).await, both("Acme AI"));
    h.ok(Method::PUT, &path, json!({})).await;
    assert_eq!(names(&h, &inherits).await, both("Harborline"));
}

#[tokio::test]
async fn odd_names_arrive_as_typed() {
    let Some(h) = start().await else { return };
    let _one = alone(&h).await;
    let odd = "R&D <\"Tools\"> \u{1f6a2}";
    set(&h, json!({ "product_name": odd })).await;
    let s = shop(&h, json!({}), None).await;
    assert_eq!(names(&h, &s).await, both(odd));
}
