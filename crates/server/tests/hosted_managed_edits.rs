//! Linked instances keep local preferences, while definitions follow the source.
mod hosted_common;

use axum::response::IntoResponse;
use forge_core::ProjectInput;
use hosted_common::{browser::Browser, Hosted, BASE, BOOT};
use mcp_forge::hosted::templates::rollout::apply_update;
use reqwest::Method;
use serde_json::json;

const V1: &str = r#"version: 2
overridable: [description, enabled, tags, require_approval, response_shape]
tools:
- name: list_items
  key: list
  description: List items
  enabled: true
  kind: { type: http, method: GET, base_url: https://example.com, path_template: /items }
- name: count_items
  key: count
  description: Count items
  enabled: false
  kind: { type: http, method: GET, base_url: https://example.com, path_template: /count }
"#;

#[tokio::test]
async fn linked_edits() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    for slug in ["source", "northwind"] {
        h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
            .await;
    }
    let op = h.state.store.operator();
    let home = op.tenant_by_slug("source").await.unwrap();
    let target = op.tenant_by_slug("northwind").await.unwrap();
    let ts = h.state.store.tenant(target.id);
    let input = ProjectInput {
        slug: Some("crm".into()),
        name: "CRM".into(),
    };
    let src = h
        .state
        .store
        .tenant(home.id)
        .create_project(&input)
        .await
        .unwrap();
    let (tpl, _) = op
        .lock_source(home.id, src.id)
        .await
        .unwrap()
        .publish("one", V1)
        .await
        .unwrap();
    let pid = ts.create_project(&input).await.unwrap().id;
    ts.create_instance(pid, tpl, 1, &Default::default(), None, false)
        .await
        .unwrap();
    let sync = |v| apply_update(&h.state, &target, pid, Some(v), None, "test", false, false);
    assert!(sync(1).await.is_ok());
    let list = ts.get_tool_by_name(pid, "list_items").await.unwrap();
    let builder = format!("/tenants/northwind/api/projects/{pid}");
    let tool = format!("{builder}/tools/{}", list.id);
    let direct = "/tenants/northwind/projects/crm/tools/list_items";
    for (m, path) in [
        (Method::POST, format!("{builder}/import/bundle")),
        (Method::POST, format!("{builder}/import/openapi")),
        (Method::POST, format!("{builder}/specs/{pid}/reimport")),
        (Method::POST, format!("{builder}/auth-configs")),
        (Method::POST, format!("{builder}/resources")),
        (Method::POST, format!("{builder}/db-connections")),
        (Method::POST, format!("{builder}/prompts")),
        (Method::POST, format!("{builder}/tools")),
        (Method::PUT, tool.clone()),
        (Method::DELETE, tool.clone()),
    ] {
        assert_eq!(h.api(m, &path, BOOT, json!({})).await.0, 403, "{path}");
    }
    assert_eq!(
        h.api(
            Method::POST,
            "/tenants/northwind/projects?dry_run=false",
            BOOT,
            json!({"slug":"crm","name":"CRM","bundle":"version: 1"})
        )
        .await
        .0,
        403
    );
    for scopes in [
        vec!["tenants:write"],
        vec!["projects:write"],
        vec!["tenants:read"],
    ] {
        let tok = h
            .ok(
                Method::POST,
                "/tokens",
                json!({"name":scopes[0].replace(':',"-"),"scopes":scopes}),
            )
            .await;
        let token = tok["token"].as_str().unwrap();
        assert_eq!(
            h.api(Method::PATCH, direct, token, json!({"enabled":false}))
                .await
                .0,
            403
        );
        assert_eq!(
            h.api(
                Method::POST,
                &format!("{tool}/overrides/reset"),
                token,
                json!({})
            )
            .await
            .0,
            403
        );
    }
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({"name":"override","scopes":["tenants:read","projects:write"]}),
        )
        .await;
    let token = tok["token"].as_str().unwrap();
    assert_eq!(
        h.api(
            Method::PATCH,
            direct,
            token,
            json!({"kind.base_url":"https://elsewhere.example"})
        )
        .await
        .0,
        422
    );
    assert_eq!(
        h.api(
            Method::PATCH,
            direct,
            token,
            json!({"enabled":false,"tags":["private"]})
        )
        .await
        .0,
        200
    );
    h.ok(
        Method::PATCH,
        "/tenants/northwind/projects/crm/tools/count_items",
        json!({"enabled":true}),
    )
    .await;
    let link = h
        .ok(
            Method::POST,
            "/tenants/northwind/embed-sessions",
            json!({"subject":"local","email":"local@example.org","role":"admin"}),
        )
        .await;
    let b = Browser::new(&h, &["northwind"]);
    assert!(b.follow(link["url"].as_str().unwrap()).await.status < 400);
    let portal = format!("https://northwind.{BASE}/portal/api");
    let (_, session) = b
        .api(Method::GET, &format!("{portal}/session"), None, None)
        .await;
    let csrf = session["csrf"].as_str().unwrap();
    let portal_tool = format!("{portal}/projects/crm/tools/list_items");
    let patch = |body| b.api(Method::PATCH, &portal_tool, Some(body), Some(csrf));
    assert_eq!(patch(json!({"kind.auth_ref":null})).await.0, 422);
    assert_eq!(patch(json!({"description":"Northwind only"})).await.0, 200);

    let v2 = V1
        .replace("list_items", "renamed")
        .replace("List items", "New list")
        .replace("  kind:", "  auth: crm\n  kind:")
        + r#"secrets:
  key: { description: Tenant key }
auth_configs:
- name: crm
  kind: { type: bearer }
  secret_ref: "{{secret.key}}"
"#;
    op.lock_source(home.id, src.id)
        .await
        .unwrap()
        .publish("two", &v2)
        .await
        .unwrap();
    assert!(sync(2).await.is_ok());
    let renamed = ts.get_tool(pid, list.id).await.unwrap();
    assert_eq!(renamed.name, "renamed");
    assert_eq!(renamed.description, "Northwind only");
    assert!(!renamed.enabled);
    assert!(
        !ts.get_tool_by_name(pid, "count_items")
            .await
            .unwrap()
            .enabled
    );
    let read = h.ok(Method::GET, &builder, json!(null)).await;
    assert_eq!(read["managed"]["source_id"], json!(src.id));
    assert_eq!(read["managed"]["version"], 2);
    let meta = &read["managed"]["tools"];
    assert_eq!(meta["list"]["inherited"]["description"], "New list");
    assert_eq!(meta["list"]["setup_enabled"], false);
    assert_eq!(meta["count"]["setup_enabled"], true);

    let v3 = v2
        .replace("description, enabled", "enabled")
        .replace("New list", "Third list");
    op.lock_source(home.id, src.id)
        .await
        .unwrap()
        .publish("three", &v3)
        .await
        .unwrap();
    let conflict = sync(3).await.err().unwrap();
    let reason = ts.list_updates(pid, 1).await.unwrap()[0].report.to_string();
    assert!(reason.contains("list") && reason.contains("description"));
    assert_eq!(conflict.into_response().status(), 409);
    assert_eq!(
        ts.instance_for_project(pid).await.unwrap().unwrap().version,
        2
    );
    let secret = "/tenants/northwind/secrets/key";
    for _ in 0..2 {
        h.ok(Method::PUT, secret, json!({"value":uuid::Uuid::new_v4()}))
            .await;
        assert!(!ts.get_tool(pid, list.id).await.unwrap().enabled);
        assert!(
            ts.get_tool_by_name(pid, "count_items")
                .await
                .unwrap()
                .enabled
        );
    }
    h.ok(Method::POST, &format!("{secret}/restore"), json!(null))
        .await;
    assert!(
        ts.get_tool_by_name(pid, "count_items")
            .await
            .unwrap()
            .enabled
    );
    h.ok(Method::DELETE, secret, json!(null)).await;
    assert!(
        !ts.get_tool_by_name(pid, "count_items")
            .await
            .unwrap()
            .enabled
    );
    let (status, reset) = h
        .api(
            Method::POST,
            &format!("{tool}/overrides/reset"),
            token,
            json!({"fields":["description"]}),
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(reset["description"], "New list");
    assert_eq!(reset["tags"], json!(["private"]));
    assert!(sync(3).await.is_ok());
    assert_eq!(
        ts.get_tool(pid, list.id).await.unwrap().description,
        "Third list"
    );
    h.ok(Method::POST, &format!("{tool}/overrides/reset"), json!({}))
        .await;
    assert!(!ts.get_tool(pid, list.id).await.unwrap().enabled);
    // A choice made while the secret is missing is saved, not applied.
    let count = "/tenants/northwind/projects/crm/tools/count_items";
    for on in [false, true, false] {
        let shown = h.ok(Method::PATCH, count, json!({"enabled":on})).await;
        assert_eq!(shown["enabled"], false);
        let read = h.ok(Method::GET, &builder, json!(null)).await;
        assert_eq!(read["managed"]["tools"]["count"]["setup_enabled"], on);
    }
    h.ok(Method::PUT, secret, json!({"value":uuid::Uuid::new_v4()}))
        .await;
    assert!(ts.get_tool(pid, list.id).await.unwrap().enabled);
    let read = h.ok(Method::GET, &builder, json!(null)).await;
    assert!(read["managed"]["tools"]["count"]["setup_enabled"].is_null());
    assert!(
        !ts.get_tool_by_name(pid, "count_items")
            .await
            .unwrap()
            .enabled
    );
}
