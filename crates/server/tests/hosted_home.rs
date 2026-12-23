//! The operator's built-in home tenant ("My projects"). One database per
//! test binary and one home tenant per database, so the checks run in order
//! in one test.

mod hosted_common;

use forge_core::{ProjectInput, ToolInput};
use forge_store::HOME_REF;
use hosted_common::{Hosted, BASE, BOOT};
use mcp_forge::hosted::home::{ensure_home, home_slug_candidates};
use reqwest::Method;
use serde_json::json;

const NAME: &str = env!("CARGO_CRATE_NAME");

#[test]
fn home_slugs_start_at_my_projects() {
    let c: Vec<String> = home_slug_candidates().take(3).collect();
    assert_eq!(c, ["my-projects", "my-projects-2", "my-projects-3"]);
}

async fn home_tenants(h: &Hosted) -> Vec<String> {
    // `external_ref` is unique, so there is at most one.
    h.state
        .store
        .operator()
        .tenant_by_external_ref(HOME_REF)
        .await
        .unwrap()
        .map(|t| t.slug)
        .into_iter()
        .collect()
}

async fn base_page(h: &Hosted, path: &str) -> reqwest::Response {
    reqwest::Client::builder()
        .resolve(BASE, h.addr)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(h.url(BASE, path))
        .send()
        .await
        .unwrap()
}

async fn assert_dashboard(h: &Hosted) {
    let r = base_page(h, "/").await;
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("content=\"operator\""));
}

#[tokio::test]
async fn home_tenant_lifecycle() {
    let Some(mut h) = Hosted::start(NAME, false).await else {
        return;
    };

    // An upgraded install: its default tenant is home, nothing is made.
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": "acme", "name": "Acme" }),
    )
    .await;
    let mut upgraded = h.state.clone();
    let mut cfg = (*upgraded.cfg).clone();
    cfg.default_tenant = Some("acme".into());
    upgraded.cfg = std::sync::Arc::new(cfg);
    assert_eq!(ensure_home(&mut upgraded).await.unwrap(), "acme");
    assert!(!upgraded.cfg.home_builtin);
    assert!(home_tenants(&h).await.is_empty());

    let original = h.state.clone();
    h = h.restart_with(upgraded.clone()).await;
    assert_dashboard(&h).await;
    let portal = base_page(&h, "/t/acme/").await;
    assert_eq!(portal.status(), 200);
    assert!(portal.text().await.unwrap().contains("forge-portal"));

    // Portal-only upgrades keep their original landing page.
    std::sync::Arc::make_mut(&mut upgraded.cfg).console = false;
    h = h.restart_with(upgraded).await;
    let r = base_page(&h, "/").await;
    assert_eq!(r.status(), 302);
    assert_eq!(r.headers()["location"], "/t/acme/");
    assert_eq!(base_page(&h, "/console").await.status(), 404);
    h = h.restart_with(original).await;

    // A real tenant already has the slug `my-projects`: home takes the next.
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": "my-projects", "name": "Projects Inc" }),
    )
    .await;
    let mut state = h.state.clone();
    assert_eq!(ensure_home(&mut state).await.unwrap(), "my-projects-2");
    assert!(state.cfg.home_builtin);
    assert_eq!(state.cfg.default_tenant.as_deref(), Some("my-projects-2"));
    let t = h
        .state
        .store
        .operator()
        .tenant_by_slug("my-projects-2")
        .await
        .unwrap();
    assert_eq!(t.name, "My projects");
    assert!(t.policy.inbound.api_key);
    assert!(!t.policy.inbound.oauth);
    assert!(t.policy.capabilities.run_sql);
    let real = h
        .state
        .store
        .operator()
        .tenant_by_slug("my-projects")
        .await
        .unwrap();
    assert_eq!(real.name, "Projects Inc");

    // A restart finds it again.
    let mut again = h.state.clone();
    assert_eq!(ensure_home(&mut again).await.unwrap(), "my-projects-2");
    assert_eq!(home_tenants(&h).await, ["my-projects-2"]);
    let t = h
        .state
        .store
        .operator()
        .tenant_by_slug("my-projects-2")
        .await
        .unwrap();
    assert_eq!(
        h.state.store.tenant(t.id).list_users().await.unwrap().len(),
        1
    );

    // The built-in home has no portal to redirect to: tenants sign in.
    let mut portal_only = state.clone();
    std::sync::Arc::make_mut(&mut portal_only.cfg).console = false;
    h = h.restart_with(portal_only).await;
    let r = base_page(&h, "/").await;
    assert_eq!(r.status(), 302);
    assert_eq!(r.headers()["location"], "/login");

    // Serve with the home tenant from here on.
    h = h.restart_with(state).await;
    assert_dashboard(&h).await;

    // Hidden from the list, still readable by slug; whoami names it.
    let list = h.ok(Method::GET, "/tenants", json!(null)).await;
    let slugs: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["slug"].as_str().unwrap())
        .collect();
    assert!(!slugs.contains(&"my-projects-2"), "{slugs:?}");
    assert!(slugs.contains(&"acme"));
    h.ok(Method::GET, "/tenants/my-projects-2", json!(null))
        .await;
    let me = h.ok(Method::GET, "/whoami", json!(null)).await;
    assert_eq!(me["home_tenant"], "my-projects-2");

    // A home project answers on the short path with a home key only.
    let op = h.state.store.operator();
    let home = op.tenant_by_slug("my-projects-2").await.unwrap();
    let ts = h.state.store.tenant(home.id);
    let p = ts
        .create_project(&ProjectInput {
            name: "P".into(),
            slug: Some("p".into()),
        })
        .await
        .unwrap();
    let tool: ToolInput = serde_json::from_value(json!({
        "name": "ping", "description": "Ping",
        "kind": { "type": "http", "method": "GET", "base_url": "https://example.com", "path_template": "/" }
    }))
    .unwrap();
    ts.create_tool(p.id, &tool).await.unwrap();
    // The console shows the short address for it.
    let eps = h
        .ok(
            Method::GET,
            "/tenants/my-projects-2/mcp-endpoints",
            json!(null),
        )
        .await;
    assert_eq!(
        eps,
        json!([{ "project": "p", "url": format!("https://{BASE}:{}/mcp/p", h.addr.port()) }])
    );
    // Keys need an owner: home has the user `operator` for that.
    let users = h
        .ok(Method::GET, "/tenants/my-projects-2/users", json!(null))
        .await;
    let users = users.as_array().unwrap();
    assert_eq!(users.len(), 1, "{users:?}");
    assert_eq!(users[0]["login"], "operator");
    let made = h
        .ok(
            Method::POST,
            "/tenants/my-projects-2/projects/p/keys",
            json!({ "name": "laptop", "owner": { "user": users[0]["id"] } }),
        )
        .await;
    let key = made["key"].as_str().unwrap_or_default().to_owned();
    assert!(!key.is_empty(), "{made}");
    let c = h.connect_host(BASE, "p", &key).await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "ping");
    c.cancel().await.unwrap();

    let a = op.tenant_by_slug("acme").await.unwrap();
    let ats = h.state.store.tenant(a.id);
    ats.create_project(&ProjectInput {
        name: "P".into(),
        slug: Some("p".into()),
    })
    .await
    .unwrap();
    h.allow_keys("acme").await;
    let other = h.legacy_key("acme", "p").await;
    let r = h
        .http(BASE)
        .post(h.url(BASE, "/mcp/p"))
        .bearer_auth(other)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let _ = BOOT;
}
