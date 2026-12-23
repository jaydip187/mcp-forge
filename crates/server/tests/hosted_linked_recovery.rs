//! Linked projects after renames, interruptions and missed rechecks.
mod hosted_common;

use std::time::Duration;

use forge_core::{ProjectInput, ToolInput};
use hosted_common::{Hosted, BOOT};
use mcp_forge::hosted::home::ensure_home;
use mcp_forge::hosted::templates::rollout;
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

fn tool(name: &str, host: &str) -> ToolInput {
    serde_json::from_value(json!({
        "name": name, "description": name,
        "kind": {"type":"http","method":"GET","base_url":format!("https://{host}"),"path_template":"/items"}
    }))
    .unwrap()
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

async fn rows(h: &Hosted, source: Uuid) -> Vec<Value> {
    h.ok(
        Method::GET,
        &format!("/shared-projects/{source}/assignments"),
        json!(null),
    )
    .await["items"]
        .as_array()
        .unwrap()
        .clone()
}

/// The statuses in tenant order, once no update is pending.
async fn settled(h: &Hosted, source: Uuid) -> Vec<Value> {
    for _ in 0..100 {
        let now = rows(h, source).await;
        if now.iter().all(|r| r["status"] != "pending") {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("still pending: {:?}", rows(h, source).await);
}

async fn assign(h: &Hosted, tenant: &str, source: Uuid, version: i64, slug: &str) -> (u16, Value) {
    h.api(
        Method::POST,
        &format!("/tenants/{tenant}/assignments"),
        BOOT,
        json!({"source_id":source,"version":version,"name":slug,"slug":slug}),
    )
    .await
}

async fn policy(h: &Hosted, tenant: &str, hosts: &[&str]) {
    h.ok(
        Method::PATCH,
        &format!("/tenants/{tenant}"),
        json!({"policy":{"egress":{"mode":"allowlist","hosts":hosts}}}),
    )
    .await;
}

/// A home project `name` with `tools`, version 1 in a new tenant.
async fn shared(h: &Hosted, tools: &[&str]) -> (Uuid, Vec<Uuid>, String, Uuid) {
    let op = h.state.store.operator();
    let home = h.state.cfg.default_tenant.clone().unwrap();
    let src = h
        .state
        .store
        .tenant(op.tenant_by_slug(&home).await.unwrap().id);
    let id = Uuid::new_v4().simple().to_string();
    let (slug, tenant) = (format!("p{}", &id[..8]), format!("t{}", &id[..8]));
    let input = ProjectInput {
        name: slug.clone(),
        slug: Some(slug),
    };
    let source = src.create_project(&input).await.unwrap().id;
    let mut ids = Vec::new();
    for t in tools {
        ids.push(
            src.create_tool(source, &tool(t, "example.com"))
                .await
                .unwrap()
                .id,
        );
    }
    h.ok(
        Method::POST,
        "/tenants",
        json!({"slug":tenant,"name":tenant}),
    )
    .await;
    policy(h, &tenant, &["example.com"]).await;
    assert_eq!(publish(h, source).await, 1);
    let (code, made) = assign(h, &tenant, source, 1, "app").await;
    assert_eq!(code, 201, "{made}");
    let project = made["project_id"].as_str().unwrap().parse().unwrap();
    (source, ids, tenant, project)
}

async fn with_home() -> Option<Hosted> {
    let h = Hosted::start(env!("CARGO_CRATE_NAME"), false).await?;
    let mut state = h.state.clone();
    let slug = ensure_home(&mut state).await.unwrap();
    assert_eq!(state.cfg.default_tenant.as_deref(), Some(slug.as_str()));
    Some(h.restart_with(state).await)
}

/// They share one home tenant.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn exec(h: &Hosted, q: &str, project: Uuid) {
    sqlx::query(q)
        .bind(project.to_string())
        .execute(forge_store::pg_test::operator_pool(&h.state.store))
        .await
        .unwrap();
}

#[tokio::test]
async fn swapped_names_reach_the_tenants() {
    let _one = ONE.lock().await;
    let Some(h) = with_home().await else { return };
    let (source, ids, tenant, project) = shared(&h, &["alpha", "beta"]).await;
    let op = h.state.store.operator();
    let home = h.state.cfg.default_tenant.clone().unwrap();
    let src = h
        .state
        .store
        .tenant(op.tenant_by_slug(&home).await.unwrap().id);
    for (id, name) in [(ids[0], "spare"), (ids[1], "alpha"), (ids[0], "beta")] {
        let mut t = tool(name, "example.com");
        t.description = format!("was {id}");
        src.update_tool(source, id, &t).await.unwrap();
    }
    assert_eq!(publish(&h, source).await, 2);
    let now = settled(&h, source).await;
    assert_eq!(now[0]["status"], "applied", "{}", now[0]);
    let ts = h
        .state
        .store
        .tenant(op.tenant_by_slug(&tenant).await.unwrap().id);
    for (id, name) in [(ids[1], "alpha"), (ids[0], "beta")] {
        let t = ts.get_tool_by_name(project, name).await.unwrap();
        assert_eq!(t.description, format!("was {id}"));
    }
}

#[tokio::test]
async fn interrupted_updates_resume_but_failed_ones_wait() {
    let _one = ONE.lock().await;
    let Some(h) = with_home().await else { return };
    let (source, _, _, stuck) = shared(&h, &["ping"]).await;
    let (other, _, _, failed) = shared(&h, &["pong"]).await;
    let op = h.state.store.operator();
    let home = h.state.cfg.default_tenant.clone().unwrap();
    let src = h
        .state
        .store
        .tenant(op.tenant_by_slug(&home).await.unwrap().id);
    src.create_tool(source, &tool("more", "example.com"))
        .await
        .unwrap();
    src.create_tool(other, &tool("more", "elsewhere.example"))
        .await
        .unwrap();
    for s in [source, other] {
        assert_eq!(publish(&h, s).await, 2);
        settled(&h, s).await;
    }
    // As if the server had stopped before reaching this tenant.
    exec(
        &h,
        "DELETE FROM instance_updates WHERE to_version = 2 AND instance_id IN \
         (SELECT id FROM template_instances WHERE project_id = $1)",
        stuck,
    )
    .await;
    exec(
        &h,
        "UPDATE template_instances SET version = 1 WHERE project_id = $1",
        stuck,
    )
    .await;
    exec(
        &h,
        "DELETE FROM tools WHERE name = 'more' AND project_id = $1",
        stuck,
    )
    .await;
    assert_eq!(rows(&h, source).await[0]["status"], "pending");
    rollout::resume(&h.state).await.unwrap();
    assert_eq!(rows(&h, source).await[0]["status"], "applied");
    assert_eq!(rows(&h, other).await[0]["status"], "failed");
    let tries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM instance_updates u JOIN template_instances i ON i.id = u.instance_id \
         WHERE i.project_id = $1 AND NOT u.ok",
    )
    .bind(failed.to_string())
    .fetch_one(forge_store::pg_test::operator_pool(&h.state.store))
    .await
    .unwrap();
    assert_eq!(tries, 1, "a failed update isn't tried again and again");
}

#[tokio::test]
async fn retry_turns_on_tools_whose_secret_is_set() {
    let _one = ONE.lock().await;
    let Some(h) = with_home().await else { return };
    let (source, _, tenant, project) = shared(&h, &["ping"]).await;
    // The recheck after a secret was saved never happened.
    exec(
        &h,
        "UPDATE tools SET enabled = false, setup_enabled = true WHERE project_id = $1",
        project,
    )
    .await;
    assert_eq!(rows(&h, source).await[0]["status"], "setup_required");
    let retry = format!("/tenants/{tenant}/assignments/{project}/retry");
    let now = h.ok(Method::POST, &retry, json!(null)).await;
    assert_eq!(now["status"], "applied", "{now}");
}

#[tokio::test]
async fn unfinished_first_setup_keeps_the_portal_list() {
    let _one = ONE.lock().await;
    let Some(h) = with_home().await else { return };
    let (_, _, tenant, project) = shared(&h, &["ping"]).await;
    exec(
        &h,
        "UPDATE template_instances SET version = 0 WHERE project_id = $1",
        project,
    )
    .await;
    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{tenant}/embed-sessions"),
            json!({ "subject": "ann", "email": "ann@acme.test", "role": "admin" }),
        )
        .await;
    let b = hosted_common::browser::Browser::new(&h, &[&tenant]);
    b.follow(link["url"].as_str().unwrap()).await;
    let url = format!(
        "https://{tenant}.{}/portal/api/projects",
        hosted_common::BASE
    );
    let (code, v) = b.api(Method::GET, &url, None, None).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v[0]["slug"], "app", "{v}");
}

#[tokio::test]
async fn home_tenant_cant_be_deleted_or_block_the_purge() {
    let _one = ONE.lock().await;
    let Some(h) = with_home().await else { return };
    let (_, _, tenant, _) = shared(&h, &["ping"]).await;
    let home = h.state.cfg.default_tenant.clone().unwrap();
    let refused = h
        .api(
            Method::DELETE,
            &format!("/tenants/{home}"),
            BOOT,
            json!(null),
        )
        .await;
    assert_eq!(refused.0, 409, "{}", refused.1);
    let gone = format!("gone{}", &Uuid::new_v4().simple().to_string()[..8]);
    h.ok(Method::POST, "/tenants", json!({"slug":gone,"name":gone}))
        .await;
    h.ok(Method::DELETE, &format!("/tenants/{gone}"), json!(null))
        .await;
    // Marked before deleting it was refused; its projects are still linked.
    let op = h.state.store.operator();
    let id = op.tenant_by_slug(&home).await.unwrap().id;
    op.set_status(id, forge_core::TenantStatus::Deleting)
        .await
        .unwrap();
    let purged = op.purge_deleted(Duration::ZERO).await;
    op.set_status(id, forge_core::TenantStatus::Active)
        .await
        .unwrap();
    purged.unwrap();
    assert!(op.tenant_by_slug(&gone).await.is_err());
    assert!(op.tenant_by_slug(&tenant).await.is_ok());
}
