//! One shared project in several tenants: assignment, releases, failures,
//! retry and recovery.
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

fn versions(rows: &[Value]) -> Vec<i64> {
    rows.iter()
        .map(|r| r["version"].as_i64().unwrap())
        .collect()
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

#[tokio::test]
async fn two_tenant_release() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let mut state = h.state.clone();
    let home = ensure_home(&mut state).await.unwrap();
    let h = h.restart_with(state).await;
    for slug in ["contoso", "northwind", "suspended"] {
        h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
            .await;
    }
    let op = h.state.store.operator();
    let store = |slug: &'static str| {
        let (op, s) = (h.state.store.operator(), h.state.store.clone());
        async move { s.tenant(op.tenant_by_slug(slug).await.unwrap().id) }
    };
    let src = h
        .state
        .store
        .tenant(op.tenant_by_slug(&home).await.unwrap().id);
    let input = ProjectInput {
        name: "Orders".into(),
        slug: Some("orders".into()),
    };
    let source = src.create_project(&input).await.unwrap().id;
    let auth = src
        .create_auth_config(
            source,
            &serde_json::from_value(
                json!({"name":"api","kind":{"type":"bearer"},"secret_ref":"sealed:ORDERS_TOKEN"}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let mut list = tool("list_orders", "example.com");
    list.kind.set_auth_ref(Some(auth.id));
    let list_id = src.create_tool(source, &list).await.unwrap().id;
    src.create_tool(source, &tool("ping", "example.com"))
        .await
        .unwrap();

    // Nothing to assign before the first release, or to home itself.
    let offered = |t: &'static str| format!("/shared-projects?tenant={t}");
    let item = h.ok(Method::GET, &offered("northwind"), json!(null)).await["items"][0].clone();
    assert_eq!(item["id"], json!(source));
    assert!(item["version"].is_null());
    assert_eq!(item["assigned"], false);
    assert_eq!(assign(&h, "northwind", source, 1, "crm").await.0, 409);
    assert_eq!(publish(&h, source).await, 1);
    let item = h.ok(Method::GET, &offered("northwind"), json!(null)).await["items"][0].clone();
    assert_eq!(item["version"], 1);
    assert_eq!(item["secret_names"], json!(["ORDERS_TOKEN"]));
    assert_eq!(
        h.ok(
            Method::GET,
            &format!("/shared-projects?tenant={home}"),
            json!(null)
        )
        .await["items"],
        json!([])
    );
    let own = h
        .api(
            Method::POST,
            &format!("/tenants/{home}/assignments"),
            BOOT,
            json!({"source_id":source,"version":1,"name":"Own","slug":"own"}),
        )
        .await;
    assert_eq!(own.0, 422);

    // Each scope is needed.
    for scopes in [vec!["tenants:read"], vec!["projects:write"]] {
        let tok = h
            .ok(
                Method::POST,
                "/tokens",
                json!({"name":Uuid::new_v4(),"scopes":scopes}),
            )
            .await;
        let denied = h
            .api(
                Method::POST,
                "/tenants/northwind/assignments",
                tok["token"].as_str().unwrap(),
                json!({"source_id":source,"version":1,"name":"a","slug":"a"}),
            )
            .await;
        assert_eq!(denied.0, 403);
    }

    // One assignment per tenant, however many ask at once.
    let (a, b) = tokio::join!(
        assign(&h, "northwind", source, 1, "orders"),
        assign(&h, "northwind", source, 1, "orders-two")
    );
    let mut codes = [a.0, b.0];
    codes.sort();
    assert_eq!(codes, [201, 409], "{a:?} {b:?}");
    let made = if a.0 == 201 { a.1 } else { b.1 };
    assert_eq!(made["status"], "setup_required");
    assert_eq!(made["secret_names"], json!(["ORDERS_TOKEN"]));
    let north = store("northwind").await;
    let projects = north.list_projects().await.unwrap();
    assert_eq!(projects.len(), 1);
    let north_id = projects[0].id;
    let row = h
        .ok(Method::GET, "/tenants/northwind/projects", json!(null))
        .await[0]
        .clone();
    assert_eq!(row["linked"]["source_id"], json!(source));
    assert_eq!(row["linked"]["version"], 1);
    assert_eq!(row["linked"]["status"], "setup_required");
    assert_eq!(row["linked"]["issue"]["secrets"], json!(["ORDERS_TOKEN"]));
    assert!(row["template"].is_null());

    // Refusals leave nothing behind.
    let contoso = store("contoso").await;
    let taken = contoso
        .create_project(&ProjectInput {
            name: "Taken".into(),
            slug: Some("taken".into()),
        })
        .await
        .unwrap();
    assert_eq!(assign(&h, "contoso", source, 1, "taken").await.0, 409);
    assert_eq!(assign(&h, "contoso", source, 2, "crm").await.0, 409);
    assert_eq!(assign(&h, "contoso", Uuid::new_v4(), 1, "crm").await.0, 404);
    policy(&h, "contoso", &["elsewhere.example"]).await;
    assert_eq!(assign(&h, "contoso", source, 1, "crm").await.0, 422);
    contoso.delete_project(taken.id).await.unwrap();
    assert!(contoso.list_projects().await.unwrap().is_empty());
    h.ok(Method::POST, "/tenants/suspended/suspend", json!(null))
        .await;
    assert_eq!(assign(&h, "suspended", source, 1, "crm").await.0, 403);
    policy(&h, "contoso", &["example.com"]).await;
    let (code, made) = assign(&h, "contoso", source, 1, "crm").await;
    assert_eq!(code, 201, "{made}");
    let contoso_id: Uuid = made["project_id"].as_str().unwrap().parse().unwrap();

    // Each tenant has its own secret.
    for t in ["northwind", "contoso"] {
        h.ok(
            Method::PUT,
            &format!("/tenants/{t}/secrets/ORDERS_TOKEN"),
            json!({"value":format!("{t}-key")}),
        )
        .await;
    }
    let sealed = |ts: forge_store::TenantStore| async move {
        ts.active_secret("ORDERS_TOKEN")
            .await
            .unwrap()
            .unwrap()
            .ciphertext
    };
    assert_ne!(sealed(north.clone()).await, sealed(contoso.clone()).await);
    let now = settled(&h, source).await;
    assert_eq!(now[0]["tenant"], "contoso");
    assert_eq!(now[1]["tenant"], "northwind");
    assert!(now
        .iter()
        .all(|r| r["status"] == "applied" && r["issue"].is_null()));

    // Saving changes nothing; publishing reaches the tenant that allows it.
    let slug = &projects[0].slug;
    h.ok(
        Method::PATCH,
        &format!("/tenants/northwind/projects/{slug}/tools/list_orders"),
        json!({"description":"Northwind orders"}),
    )
    .await;
    list.name = "find_orders".into();
    src.update_tool(source, list_id, &list).await.unwrap();
    let extra = src
        .create_tool(source, &tool("extra", "api.example.org"))
        .await
        .unwrap();
    assert_eq!(versions(&rows(&h, source).await), [1, 1]);
    assert_eq!(publish(&h, source).await, 2);
    let now = settled(&h, source).await;
    assert_eq!(versions(&now), [1, 2]);
    assert_eq!(now[0]["status"], "failed");
    assert!(
        now[0]["issue"].to_string().contains("api.example.org"),
        "{}",
        now[0]
    );
    assert_eq!(now[1]["status"], "applied");
    let renamed = north
        .get_tool_by_name(north_id, "find_orders")
        .await
        .unwrap();
    assert_eq!(renamed.description, "Northwind orders");
    assert!(
        contoso
            .get_tool_by_name(contoso_id, "list_orders")
            .await
            .unwrap()
            .enabled
    );

    // A restart tries again, and never moves the other tenant back.
    let state = h.state.clone();
    let h = h.restart_with(state).await;
    rollout::catch_up(&h.state);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(versions(&settled(&h, source).await), [1, 2]);
    let north_tenant = op.tenant_by_slug("northwind").await.unwrap();
    let late = rollout::apply_update(
        &h.state,
        &north_tenant,
        north_id,
        Some(1),
        None,
        "rollout",
        false,
        true,
    )
    .await;
    assert!(matches!(late, Ok(None)));

    let retry = format!("/tenants/contoso/assignments/{contoso_id}/retry");
    let still = h.ok(Method::POST, &retry, json!(null)).await;
    assert_eq!(still["status"], "failed");
    assert_eq!(still["version"], 1);
    policy(&h, "contoso", &["example.com", "api.example.org"]).await;
    let fixed = h.ok(Method::POST, &retry, json!(null)).await;
    assert_eq!(fixed["status"], "applied", "{fixed}");
    assert_eq!(versions(&rows(&h, source).await), [2, 2]);
    assert_eq!(
        h.api(
            Method::POST,
            &format!("/tenants/contoso/assignments/{}/retry", Uuid::new_v4()),
            BOOT,
            json!(null)
        )
        .await
        .0,
        404
    );

    // An assignment cut short before its first sync is finished later.
    let op_suspended = op.tenant_by_slug("suspended").await.unwrap();
    let cut = h.state.store.tenant(op_suspended.id);
    let template = op.list_templates().await.unwrap().pop().unwrap().id;
    let half = cut
        .create_linked_project(&input, template, source, None)
        .await
        .unwrap();
    assert_eq!(rows(&h, source).await[2]["status"], "pending");
    // Until then it opens as an empty project, not a missing one.
    let at = format!("/tenants/suspended/api/projects/{}", half.id);
    let opened = h.ok(Method::GET, &at, json!(null)).await;
    assert_eq!(opened["managed"]["version"], 0);
    assert_eq!(opened["managed"]["tools"], json!({}));
    h.ok(Method::POST, "/tenants/suspended/resume", json!(null))
        .await;
    let now = settled(&h, source).await;
    assert_eq!(versions(&now), [2, 2, 2]);
    assert_eq!(cut.list_tools(half.id).await.unwrap().len(), 3);

    // An assignment racing a release ends on the new version.
    h.ok(
        Method::DELETE,
        &format!("/tenants/suspended/api/projects/{}", half.id),
        json!(null),
    )
    .await;
    src.delete_tool(source, extra.id).await.unwrap();
    let (raced, v) = tokio::join!(
        assign(&h, "suspended", source, 2, "again"),
        publish(&h, source)
    );
    assert_eq!(v, 3);
    assert!(matches!(raced.0, 201 | 409), "{raced:?}");
    let now = settled(&h, source).await;
    assert!(versions(&now).iter().all(|v| *v == 3), "{now:?}");
    assert!(north.get_tool_by_name(north_id, "extra").await.is_err());

    // Removing one target leaves the source and the others.
    let delete = format!("/tenants/{home}/api/projects/{source}");
    assert_eq!(
        h.api(Method::DELETE, &delete, BOOT, json!(null)).await.0,
        409
    );
    h.ok(
        Method::DELETE,
        &format!("/tenants/contoso/api/projects/{contoso_id}"),
        json!(null),
    )
    .await;
    assert!(rows(&h, source)
        .await
        .iter()
        .all(|r| r["tenant"] != "contoso"));
    assert!(north.get_project(north_id).await.is_ok());
    assert!(src.get_project(source).await.is_ok());
    let audit = h
        .ok(Method::GET, "/audit?limit=200", json!(null))
        .await
        .to_string();
    for action in [
        "project.assign",
        "project.assign_failed",
        "project.retry",
        "project.update_failed",
    ] {
        assert!(audit.contains(&format!("\"{action}\"")), "{action}");
    }
    assert!(!audit.contains("northwind-key"));
}
