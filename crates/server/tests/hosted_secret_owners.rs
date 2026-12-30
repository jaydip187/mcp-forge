//! Each secret of a shared project is managed by the tenant or the operator,
//! and only that owner's value counts.
mod hosted_common;

use std::collections::BTreeMap;
use std::time::Duration;

use forge_core::{ProjectInput, SecretOwner, TenantId, ToolInput};
use forge_hosted::ownership::{SecretChoice, SecretPick};
use forge_store::TenantStore;
use hosted_common::{Hosted, BOOT};
use mcp_forge::hosted::home::ensure_home;
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

fn tool(name: &str) -> ToolInput {
    serde_json::from_value(json!({
        "name": name, "description": name,
        "kind": {"type":"http","method":"GET","base_url":"https://example.com","path_template":"/items"}
    }))
    .unwrap()
}

fn uniq(prefix: &str) -> String {
    format!("{prefix}{}", &Uuid::new_v4().simple().to_string()[..10])
}

async fn with_home() -> Option<Hosted> {
    let h = Hosted::start(env!("CARGO_CRATE_NAME"), false).await?;
    let mut state = h.state.clone();
    ensure_home(&mut state).await.unwrap();
    Some(h.restart_with(state).await)
}

async fn home_store(h: &Hosted) -> TenantStore {
    h.tenant_store(h.state.cfg.default_tenant.as_deref().unwrap())
        .await
}

/// Adds a tool to `source` that sends `sealed:{secret}`.
async fn add_tool(h: &Hosted, source: Uuid, name: &str, secret: &str) {
    let src = home_store(h).await;
    let auth = serde_json::from_value(
        json!({"name":secret,"kind":{"type":"bearer"},"secret_ref":format!("sealed:{secret}")}),
    )
    .unwrap();
    let auth = src.create_auth_config(source, &auth).await.unwrap();
    let mut t = tool(name);
    t.kind.set_auth_ref(Some(auth.id));
    src.create_tool(source, &t).await.unwrap();
}

async fn publish(h: &Hosted, source: Uuid) -> i64 {
    let at = format!("/shared-projects/{source}");
    let preview = h
        .ok(Method::GET, &format!("{at}/preview"), json!(null))
        .await;
    h.ok(
        Method::POST,
        &format!("{at}/publish"),
        json!({"revision":preview["revision"]}),
    )
    .await["version"]
        .as_i64()
        .unwrap()
}

/// A home project with `list_orders`, which needs `ORDERS_TOKEN`, and `ping`,
/// published as version 1.
async fn home_project(h: &Hosted) -> Uuid {
    let slug = uniq("p");
    let input = ProjectInput {
        name: slug.clone(),
        slug: Some(slug),
    };
    let source = home_store(h).await.create_project(&input).await.unwrap().id;
    add_tool(h, source, "list_orders", "ORDERS_TOKEN").await;
    home_store(h)
        .await
        .create_tool(source, &tool("ping"))
        .await
        .unwrap();
    assert_eq!(publish(h, source).await, 1);
    source
}

/// Version 1 of `source` in a new tenant.
struct Share {
    slug: String,
    tenant: TenantId,
    project: Uuid,
    ts: TenantStore,
}

async fn share(h: &Hosted, source: Uuid) -> Share {
    let slug = uniq("t");
    h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
        .await;
    policy(h, &slug, "example.com").await;
    let made = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/assignments"),
            json!({"source_id":source,"version":1,"name":"app","slug":"app"}),
        )
        .await;
    let ts = h.tenant_store(&slug).await;
    Share {
        tenant: ts.tenant(),
        project: made["project_id"].as_str().unwrap().parse().unwrap(),
        slug,
        ts,
    }
}

async fn policy(h: &Hosted, tenant: &str, host: &str) {
    h.ok(
        Method::PATCH,
        &format!("/tenants/{tenant}"),
        json!({"policy":{"egress":{"mode":"allowlist","hosts":[host]}}}),
    )
    .await;
}

/// Sets the tenant's own secret, which rechecks its linked projects.
async fn tenant_secret(h: &Hosted, slug: &str, name: &str) {
    h.ok(
        Method::PUT,
        &format!("/tenants/{slug}/secrets/{name}"),
        json!({"value":format!("{slug}-{name}")}),
    )
    .await;
}

/// Rechecks the tenant's linked projects and changes nothing else.
async fn recheck(h: &Hosted, slug: &str) {
    tenant_secret(h, slug, "UNRELATED").await;
}

async fn choose(h: &Hosted, tenant: TenantId, project: Uuid, choice: SecretChoice) {
    h.state
        .secrets
        .save_choice(tenant, project, &choice, "test")
        .await
        .unwrap();
}

fn operator_owns(name: &str) -> SecretChoice {
    let pick = SecretPick {
        owner: SecretOwner::Operator,
        value: None,
    };
    SecretChoice {
        secrets: Some(BTreeMap::from([(name.to_owned(), pick)])),
        new_secret_owner: None,
    }
}

async fn enabled(ts: &TenantStore, project: Uuid, name: &str) -> bool {
    ts.get_tool_by_name(project, name).await.unwrap().enabled
}

/// The share's row in the assignments of `source`, once no update is pending.
async fn row(h: &Hosted, source: Uuid, share: &Share) -> Value {
    let at = format!("/shared-projects/{source}/assignments");
    for _ in 0..100 {
        let all = h.ok(Method::GET, &at, json!(null)).await;
        let items = all["items"].as_array().unwrap();
        let row = items.iter().find(|r| r["tenant"] == share.slug).unwrap();
        if row["status"] != "pending" {
            return row.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("still pending: {}", share.slug);
}

#[tokio::test]
async fn operator_secret_holds_the_tool() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    tenant_secret(&h, &s.slug, "ORDERS_TOKEN").await;
    assert!(enabled(&s.ts, s.project, "list_orders").await);

    choose(&h, s.tenant, s.project, operator_owns("ORDERS_TOKEN")).await;
    recheck(&h, &s.slug).await;
    assert!(!enabled(&s.ts, s.project, "list_orders").await);
    assert!(enabled(&s.ts, s.project, "ping").await);
    let held = row(&h, source, &s).await;
    assert_eq!(held["status"], "setup_required", "{held}");
    assert_eq!(
        held["issue"],
        json!({
            "error": "set ORDERS_TOKEN to turn on list_orders",
            "secrets": [],
            "operator_secrets": ["ORDERS_TOKEN"],
            "tools": ["list_orders"],
        })
    );

    h.state
        .secrets
        .put_operator(s.tenant, s.project, "ORDERS_TOKEN", "operator-key", "test")
        .await
        .unwrap();
    recheck(&h, &s.slug).await;
    assert!(enabled(&s.ts, s.project, "list_orders").await);
    let done = row(&h, source, &s).await;
    assert_eq!(done["status"], "applied", "{done}");
}

#[tokio::test]
async fn new_release_follows_new_secret_owner() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let chosen = share(&h, source).await;
    let plain = share(&h, source).await;
    for s in [&chosen, &plain] {
        tenant_secret(&h, &s.slug, "ORDERS_TOKEN").await;
    }
    let choice = SecretChoice {
        secrets: None,
        new_secret_owner: Some(SecretOwner::Operator),
    };
    choose(&h, chosen.tenant, chosen.project, choice).await;
    // `chosen`'s tenant has its own `EXTRA`, which must not count, because the
    // operator owns that name there.
    tenant_secret(&h, &chosen.slug, "EXTRA").await;

    add_tool(&h, source, "extra", "EXTRA").await;
    assert_eq!(publish(&h, source).await, 2);

    let held = row(&h, source, &chosen).await;
    assert_eq!(held["status"], "setup_required", "{held}");
    assert_eq!(held["issue"]["operator_secrets"], json!(["EXTRA"]));
    assert_eq!(held["issue"]["secrets"], json!([]));
    assert!(!enabled(&chosen.ts, chosen.project, "extra").await);
    // The name already in use stays the tenant's.
    assert!(enabled(&chosen.ts, chosen.project, "list_orders").await);

    let held = row(&h, source, &plain).await;
    assert_eq!(held["status"], "setup_required", "{held}");
    assert_eq!(held["issue"]["secrets"], json!(["EXTRA"]));
    assert_eq!(held["issue"]["operator_secrets"], json!([]));
    assert_eq!(held["issue"]["error"], "set EXTRA to turn on extra");
}

#[tokio::test]
async fn setup_issue_names_both_owners_missing_secrets() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    choose(&h, s.tenant, s.project, operator_owns("ORDERS_TOKEN")).await;
    add_tool(&h, source, "zed", "ZED_TOKEN").await;
    assert_eq!(publish(&h, source).await, 2);

    let held = row(&h, source, &s).await;
    assert_eq!(held["status"], "setup_required", "{held}");
    assert_eq!(
        held["issue"],
        json!({
            "error": "set ORDERS_TOKEN, ZED_TOKEN to turn on list_orders, zed",
            "secrets": ["ZED_TOKEN"],
            "operator_secrets": ["ORDERS_TOKEN"],
            "tools": ["list_orders", "zed"],
        })
    );
}

#[tokio::test]
async fn failed_recheck_holds_by_owner() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    tenant_secret(&h, &s.slug, "ORDERS_TOKEN").await;
    choose(&h, s.tenant, s.project, operator_owns("ORDERS_TOKEN")).await;
    policy(&h, &s.slug, "elsewhere.example").await;
    assert!(enabled(&s.ts, s.project, "list_orders").await);

    recheck(&h, &s.slug).await;
    assert!(!enabled(&s.ts, s.project, "list_orders").await);
    assert!(enabled(&s.ts, s.project, "ping").await);
}

#[tokio::test]
async fn template_update_follows_the_owner() {
    let Some(h) = with_home().await else { return };
    let (template, slug) = (uniq("tpl"), uniq("t"));
    h.ok(
        Method::POST,
        "/templates",
        json!({"slug":template,"name":"CRM"}),
    )
    .await;
    let document = r#"version: 2
secrets:
  key: { description: "API key" }
auth_configs:
- name: op
  kind: { type: bearer }
  secret_ref: "{{secret.key}}"
tools:
- name: list_items
  description: "List items"
  auth: op
  kind: { type: http, method: GET, base_url: "https://example.com", path_template: /items }
"#;
    let versions = format!("/templates/{template}/versions");
    h.ok(Method::POST, &versions, json!({"document":document}))
        .await;
    h.ok(Method::POST, &format!("{versions}/1/publish"), json!(null))
        .await;
    h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
        .await;
    tenant_secret(&h, &slug, "key").await;
    let projects = format!("/tenants/{slug}/projects");
    h.ok(
        Method::POST,
        &format!("{projects}?dry_run=false"),
        json!({"slug":"crm","name":"CRM","template":template}),
    )
    .await;
    let ts = h.tenant_store(&slug).await;
    let project = ts.get_project_by_slug("crm").await.unwrap().id;
    assert!(enabled(&ts, project, "list_items").await);

    choose(&h, ts.tenant(), project, operator_owns("key")).await;
    let update = format!("{projects}/crm/update");
    h.ok(Method::POST, &update, json!({})).await;
    assert!(!enabled(&ts, project, "list_items").await);
}

#[tokio::test]
async fn bundle_import_follows_the_owner() {
    let Some(h) = with_home().await else { return };
    let slug = uniq("t");
    h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
        .await;
    policy(&h, &slug, "example.com").await;
    let ts = h.tenant_store(&slug).await;
    let input = ProjectInput {
        name: "CRM".into(),
        slug: Some("crm".into()),
    };
    let project = ts.create_project(&input).await.unwrap().id;
    tenant_secret(&h, &slug, "GH").await;
    let choice = SecretChoice {
        secrets: None,
        new_secret_owner: Some(SecretOwner::Operator),
    };
    choose(&h, ts.tenant(), project, choice).await;

    let mut call = serde_json::to_value(tool("call")).unwrap();
    call["auth"] = json!("gh");
    let bundle = json!({
        "version": 1,
        "auth_configs": [{"name":"gh","kind":{"type":"bearer"},"secret_ref":"sealed:GH"}],
        "tools": [call],
    });
    let (code, v) = h
        .api(
            Method::POST,
            &format!("/tenants/{slug}/api/projects/{project}/import/bundle"),
            BOOT,
            json!({"content":bundle.to_string()}),
        )
        .await;
    assert_eq!(code, 200, "{v}");
    assert!(!enabled(&ts, project, "call").await);
}
