//! Hosted mode: an internal error names its reference everywhere it shows.

mod hosted_common;

use forge_store::{pg_test, ApiKeyInput};
use hosted_common::{Hosted, BASE, BOOT};
use reqwest::Method;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use serde_json::{json, Value};
use sqlx::ConnectOptions;

#[derive(Clone, Default)]
struct Logs(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Requests of a long MCP session run in tasks of their own: their log
/// lines still name the reference, the tenant and the project, also for an
/// access key without an owner.
async fn in_a_session(h: &Hosted) {
    let logs = Logs::default();
    let sink = logs.clone();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_env_filter("error")
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .finish(),
    )
    .unwrap();
    let t = format!("s{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let policy = json!({ "inbound": { "api_key": true } });
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": t, "policy": policy }),
    )
    .await;
    let id = h
        .state
        .store
        .operator()
        .tenant_by_slug(&t)
        .await
        .unwrap()
        .id;
    let ts = h.state.store.tenant(id);
    ts.set_inbound_choice(&forge_core::InboundChoice::all_on())
        .await
        .unwrap();
    let project = forge_core::ProjectInput {
        name: "Shop".into(),
        slug: Some("shop".into()),
    };
    let project = ts.create_project(&project).await.unwrap();
    let key = ApiKeyInput {
        name: "ci".into(),
        tools: None,
        expires_at: None,
    };
    let (_, key) = ts
        .create_api_key(project.id, &key, None, None)
        .await
        .unwrap();
    // The access check still works; reading tools and prompts doesn't.
    // Before connecting, as a session keeps the tools it has read.
    let admin: sqlx::postgres::PgConnectOptions = std::env::var("MCP_FORGE_PG_ADMIN_URL")
        .unwrap()
        .parse()
        .unwrap();
    let options = pg_test::app_pool(&h.state.store).connect_options();
    let mut owner = admin
        .database(options.get_database().unwrap())
        .connect()
        .await
        .unwrap();
    sqlx::query("REVOKE SELECT ON tools, prompts FROM forge_app")
        .execute(&mut owner)
        .await
        .unwrap();
    let site = format!("{BASE}/t/{t}");
    let config = StreamableHttpClientTransportConfig::with_uri(h.url(&site, "/mcp/shop"))
        .auth_header(key.as_str());
    let c = ()
        .serve(StreamableHttpClientTransport::with_client(
            h.http(&site),
            config,
        ))
        .await
        .unwrap();
    let list = c.list_all_prompts().await.unwrap_err().to_string();
    let call = match c.call_tool(CallToolRequestParams::new("ping")).await {
        Ok(r) => format!("{r:?}"),
        Err(e) => e.to_string(),
    };
    sqlx::query("GRANT SELECT ON tools, prompts TO forge_app")
        .execute(&mut owner)
        .await
        .unwrap();
    c.list_all_prompts().await.unwrap();
    c.cancel().await.unwrap();
    let log = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    for answer in [list, call] {
        let (_, rest) = answer
            .split_once("Something went wrong. Reference ")
            .unwrap_or_else(|| panic!("{answer}"));
        let reference = &rest[..8];
        let line = log
            .lines()
            .find(|l| l.contains(reference) && l.contains("store error"))
            .unwrap_or_else(|| panic!("{reference} isn't in {log}"));
        assert!(line.contains(&t) && line.contains("shop"), "{line}");
    }
}

#[tokio::test]
async fn internal_errors_name_their_reference() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let t = format!("f{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    let refused = h
        .http(BASE)
        .get(h.url(BASE, "/operator/v1/tenants/nobody"))
        .bearer_auth(BOOT)
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 404);
    assert!(!refused.headers().contains_key("x-error-reference"));

    in_a_session(&h).await;

    // Without its database every lookup is an internal error.
    forge_store::pg_test::operator_pool(&h.state.store)
        .close()
        .await;
    let mut seen = std::collections::HashSet::new();
    for path in [
        "/operator/v1/tenants".to_owned(),
        format!("/t/{t}/mcp/shop"),
        format!("/t/{t}/portal/api/session"),
    ] {
        let r = h
            .http(BASE)
            .get(h.url(BASE, &path))
            .bearer_auth(BOOT)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 500, "{path}");
        let header = r.headers()["x-error-reference"]
            .to_str()
            .unwrap()
            .to_owned();
        let body: Value = r.json().await.unwrap();
        assert_eq!(
            body["error"]["reference"],
            header.as_str(),
            "{path}: {body}"
        );
        assert_eq!(
            body["error"]["message"],
            format!("Something went wrong. Reference {header}."),
            "{path}"
        );
        assert!(seen.insert(header), "a reference was used twice");
    }
}
