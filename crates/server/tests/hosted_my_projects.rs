//! Copy a My projects project to a tenant, or publish it as a template.

mod hosted_common;

use forge_core::{AuthConfigInput, ProjectInput, ToolInput};
use hosted_common::Hosted;
use mcp_forge::hosted::home::ensure_home;
use reqwest::Method;
use serde_json::json;

const NAME: &str = env!("CARGO_CRATE_NAME");

/// The tests share one database: only one seeds `gh`.
static SEED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A server serving its home tenant, which holds project `gh`: two tools,
/// one behind an auth config sealed as `GH_TOKEN`.
async fn start() -> Option<(Hosted, String)> {
    let h = Hosted::start(NAME, false).await?;
    let mut state = h.state.clone();
    let home = ensure_home(&mut state).await.unwrap();
    let h = h.restart_with(state).await;
    let op = h.state.store.operator();
    let t = op.tenant_by_slug(&home).await.unwrap();
    let ts = h.state.store.tenant(t.id);
    let _seeding = SEED.lock().await;
    if ts.get_project_by_slug("gh").await.is_err() {
        let p = ts
            .create_project(&ProjectInput {
                name: "GH".into(),
                slug: Some("gh".into()),
            })
            .await
            .unwrap();
        let auth: AuthConfigInput = serde_json::from_value(json!({
            "name": "gh", "kind": { "type": "bearer" }, "secret_ref": "sealed:GH_TOKEN"
        }))
        .unwrap();
        let a = ts.create_auth_config(p.id, &auth).await.unwrap();
        for (name, auth) in [("list_repos", Some(a.id)), ("ping", None)] {
            let mut tool: ToolInput = serde_json::from_value(json!({
                "name": name, "description": name,
                "kind": { "type": "http", "method": "GET", "base_url": "https://api.github.com", "path_template": "/" }
            }))
            .unwrap();
            if auth.is_some() {
                tool.kind.set_auth_ref(auth);
            }
            ts.create_tool(p.id, &tool).await.unwrap();
        }
    }
    Some((h, home))
}

async fn tool_names(h: &Hosted, tenant: &str, project: &str) -> Vec<String> {
    let t = h
        .state
        .store
        .operator()
        .tenant_by_slug(tenant)
        .await
        .unwrap();
    let ts = h.state.store.tenant(t.id);
    let p = ts.get_project_by_slug(project).await.unwrap();
    let mut n: Vec<String> = ts
        .list_tools(p.id)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    n.sort();
    n
}

async fn new_tenant(h: &Hosted) -> String {
    let slug = format!("t{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": slug, "name": slug }),
    )
    .await;
    slug
}

#[tokio::test]
async fn copy_into_tenant() {
    let Some((h, home)) = start().await else {
        return;
    };
    let acme = new_tenant(&h).await;
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{home}/projects/gh/copy"),
            json!({ "tenant": acme }),
        )
        .await;
    assert_eq!(v["project"]["slug"], "gh");
    assert_eq!(v["secrets"], json!(["GH_TOKEN"]));
    assert_eq!(tool_names(&h, &acme, "gh").await, ["list_repos", "ping"]);
    assert_eq!(tool_names(&h, &home, "gh").await, ["list_repos", "ping"]);

    // Under another slug too.
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{home}/projects/gh/copy"),
            json!({ "tenant": acme, "slug": "gh-copy" }),
        )
        .await;
    assert_eq!(v["project"]["slug"], "gh-copy");
}

#[tokio::test]
async fn copy_errors() {
    let Some((h, home)) = start().await else {
        return;
    };
    let path = format!("/tenants/{home}/projects/gh/copy");
    let boot = hosted_common::BOOT;
    // Missing tenant.
    let (s, _) = h
        .api(Method::POST, &path, boot, json!({ "tenant": "no-such" }))
        .await;
    assert_eq!(s, 404);
    // Into home itself.
    let (s, _) = h
        .api(Method::POST, &path, boot, json!({ "tenant": home }))
        .await;
    assert_eq!(s, 422);
    // A slug the target already uses: 409, the target's project untouched.
    let acme = new_tenant(&h).await;
    let t = h
        .state
        .store
        .operator()
        .tenant_by_slug(&acme)
        .await
        .unwrap();
    let ts = h.state.store.tenant(t.id);
    ts.create_project(&ProjectInput {
        name: "Mine".into(),
        slug: Some("gh".into()),
    })
    .await
    .unwrap();
    let (s, _) = h
        .api(Method::POST, &path, boot, json!({ "tenant": acme }))
        .await;
    assert_eq!(s, 409);
    assert!(tool_names(&h, &acme, "gh").await.is_empty());
    // Only from the home tenant.
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{acme}/projects/gh/copy"),
            boot,
            json!({ "tenant": acme, "slug": "x" }),
        )
        .await;
    assert_eq!(s, 422);
}

#[tokio::test]
async fn make_template_then_publish_again() {
    let Some((h, home)) = start().await else {
        return;
    };
    let path = format!("/tenants/{home}/projects/gh/template");
    let v = h
        .ok(
            Method::POST,
            &path,
            json!({ "template": "gh-tpl", "name": "GitHub", "changelog": "first" }),
        )
        .await;
    assert_eq!(v["template"]["slug"], "gh-tpl");
    assert_eq!(v["version"]["version"], 1);
    assert!(v["version"]["published_at"].is_string(), "{v}");
    let doc = v["version"]["document"].as_str().unwrap();
    assert!(doc.contains("{{secret.GH_TOKEN}}"), "{doc}");

    let v = h
        .ok(Method::POST, &path, json!({ "template": "gh-tpl" }))
        .await;
    assert_eq!(v["version"]["version"], 2);
}

#[tokio::test]
async fn make_template_needs_scope() {
    let Some((h, home)) = start().await else {
        return;
    };
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": format!("p{}", uuid::Uuid::new_v4().simple()), "scopes": ["projects:write", "tenants:read"] }),
        )
        .await;
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{home}/projects/gh/template"),
            tok["token"].as_str().unwrap(),
            json!({ "template": "nope" }),
        )
        .await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn copy_into_suspended_tenant_is_409() {
    let Some((h, home)) = start().await else {
        return;
    };
    let acme = new_tenant(&h).await;
    h.ok(Method::POST, &format!("/tenants/{acme}/suspend"), json!({}))
        .await;
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{home}/projects/gh/copy"),
            hosted_common::BOOT,
            json!({ "tenant": acme }),
        )
        .await;
    assert_eq!(s, 409);
    let t = h
        .state
        .store
        .operator()
        .tenant_by_slug(&acme)
        .await
        .unwrap();
    assert!(h
        .state
        .store
        .tenant(t.id)
        .list_projects()
        .await
        .unwrap()
        .is_empty());
}

/// An upgraded install: its default tenant is home, without the marker.
#[tokio::test]
async fn upgraded_default_tenant_can_share() {
    let Some((h, _)) = start().await else {
        return;
    };
    let up = new_tenant(&h).await;
    let t = h.state.store.operator().tenant_by_slug(&up).await.unwrap();
    h.state
        .store
        .tenant(t.id)
        .create_project(&ProjectInput {
            name: "Old".into(),
            slug: Some("old".into()),
        })
        .await
        .unwrap();
    let mut state = h.state.clone();
    let mut cfg = (*state.cfg).clone();
    cfg.default_tenant = Some(up.clone());
    cfg.home_builtin = false;
    state.cfg = std::sync::Arc::new(cfg);
    let h = h.restart_with(state).await;
    let acme = new_tenant(&h).await;
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{up}/projects/old/copy"),
            json!({ "tenant": acme }),
        )
        .await;
    assert_eq!(v["project"]["slug"], "old");
}
