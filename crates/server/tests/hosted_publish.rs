//! Managed releases are explicit, scoped and revision-bound.
mod hosted_common;

use forge_core::{AuthConfigInput, ProjectInput, ToolInput};
use hosted_common::{Hosted, BOOT};
use mcp_forge::hosted::home::ensure_home;
use reqwest::Method;
use serde_json::json;

#[tokio::test]
async fn only_confirmed_revision_publishes() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let mut state = h.state.clone();
    let home = ensure_home(&mut state).await.unwrap();
    let h = h.restart_with(state).await;
    let op = h.state.store.operator();
    let ts = h
        .state
        .store
        .tenant(op.tenant_by_slug(&home).await.unwrap().id);
    let input = ProjectInput {
        name: "Orders".into(),
        slug: Some("orders".into()),
    };
    let p = ts.create_project(&input).await.unwrap();
    ts.create_connection(
        p.id,
        &serde_json::from_value(
            json!({"name":"shop","driver":"postgres","dsn_ref":"sealed:DB_DSN"}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    ts.create_resource(
        p.id,
        &serde_json::from_value(json!({"name":"guide","content":"orders guide"})).unwrap(),
    )
    .await
    .unwrap();
    ts.create_prompt(
        p.id,
        &serde_json::from_value(json!({"name":"summary","template":"Summarize orders"})).unwrap(),
    )
    .await
    .unwrap();
    let secret_value = uuid::Uuid::new_v4().to_string();
    h.ok(
        Method::PUT,
        &format!("/tenants/{home}/secrets/ORDERS_TOKEN"),
        json!({"value":secret_value}),
    )
    .await;
    let mut auth: AuthConfigInput = serde_json::from_value(json!({
        "name": "orders", "kind":{"type":"bearer"}, "secret_ref":"sealed:ORDERS_TOKEN"
    }))
    .unwrap();
    let a = ts.create_auth_config(p.id, &auth).await.unwrap();
    let mut tool: ToolInput = serde_json::from_value(json!({
        "name":"get_order","description":"One order",
        "kind":{"type":"http","method":"GET","base_url":"https://example.com","path_template":"/"}
    }))
    .unwrap();
    tool.kind.set_auth_ref(Some(a.id));
    let id = ts.create_tool(p.id, &tool).await.unwrap().id;
    let preview = format!("/shared-projects/{}/preview", p.id);
    let publish = format!("/shared-projects/{}/publish", p.id);
    let first = h.ok(Method::GET, &preview, json!(null)).await;
    assert!(first["version"].is_null());
    assert_eq!(first["changed"], true);
    assert_eq!(first["targets"], json!([]));
    assert_eq!(first["secret_names"], json!(["DB_DSN", "ORDERS_TOKEN"]));
    tool.name = "find_order".into();
    ts.update_tool(p.id, id, &tool).await.unwrap();
    let stale = h
        .api(
            Method::POST,
            &publish,
            BOOT,
            json!({"revision":first["revision"]}),
        )
        .await;
    assert_eq!(stale.0, 409);
    assert!(op.list_templates().await.unwrap().is_empty());

    let second = h.ok(Method::GET, &preview, json!(null)).await;
    let body = json!({"revision":second["revision"]});
    for scopes in [
        vec!["tenants:read", "templates:write"],
        vec!["tenants:read", "projects:write"],
        vec!["templates:write", "projects:write"],
    ] {
        let tok = h
            .ok(
                Method::POST,
                "/tokens",
                json!({"name":uuid::Uuid::new_v4(),"scopes":scopes}),
            )
            .await;
        let token = tok["token"].as_str().unwrap();
        assert_eq!(
            h.api(Method::POST, &publish, token, body.clone()).await.0,
            403
        );
        if !scopes.contains(&"tenants:read") {
            assert_eq!(
                h.api(Method::GET, &preview, token, json!(null)).await.0,
                403
            );
        }
    }
    let (published, replayed) = tokio::join!(
        h.ok(Method::POST, &publish, body.clone()),
        h.ok(Method::POST, &publish, body.clone())
    );
    assert_eq!(published["version"], 1);
    assert_eq!(replayed["version"], 1);
    let t = op.list_templates().await.unwrap().pop().unwrap();
    assert_eq!(op.list_versions(t.id).await.unwrap().len(), 1);
    let doc = op.get_version(t.id, 1).await.unwrap().document.unwrap();
    assert!(doc.contains(&id.to_string()));
    assert!(doc.contains("find_order"));
    assert!(doc.contains("orders guide"));
    assert!(doc.contains("Summarize orders"));
    assert!(doc.contains("{{secret.ORDERS_TOKEN}}"));
    assert!(doc.contains("{{secret.DB_DSN}}"));
    assert!(!doc.contains(&secret_value));
    assert_eq!(
        h.ok(Method::GET, &preview, json!(null)).await["changed"],
        false
    );

    h.ok(
        Method::POST,
        "/templates",
        json!({"slug":"standalone","name":"Standalone"}),
    )
    .await;
    let list = h.ok(Method::GET, "/templates", json!(null)).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["slug"], "standalone");
    for (path, data) in [
        (
            format!("/templates/{}/versions", t.id),
            json!({"document":doc}),
        ),
        (format!("/templates/{}/rollout/promote", t.slug), json!({})),
        (
            format!("/tenants/{home}/projects/orders/template"),
            json!({"template":t.slug}),
        ),
        (
            format!("/tenants/{home}/projects"),
            json!({"template":t.slug,"slug":"copy","name":"Copy"}),
        ),
    ] {
        assert!(
            matches!(h.api(Method::POST, &path, BOOT, data).await.0, 404 | 409),
            "{path}"
        );
    }
    h.ok(
        Method::POST,
        "/tenants",
        json!({"slug":"other","name":"Other"}),
    )
    .await;
    let other = h
        .state
        .store
        .tenant(op.tenant_by_slug("other").await.unwrap().id);
    let foreign = other.create_project(&input).await.unwrap();
    assert_eq!(
        h.api(
            Method::GET,
            &format!("/shared-projects/{}/preview", foreign.id),
            BOOT,
            json!(null)
        )
        .await
        .0,
        404
    );

    // A linked target blocks generic instance writes and source deletion.
    let vars = Default::default();
    other
        .create_instance(foreign.id, t.id, 1, &vars, None, false)
        .await
        .unwrap();
    assert_eq!(other.managed_source(foreign.id).await.unwrap(), Some(p.id));
    assert!(matches!(
        ts.delete_project(p.id).await,
        Err(forge_store::StoreError::Conflict(_))
    ));
    for (method, suffix, body) in [
        (Method::PATCH, "instance", json!({"rollout":"manual"})),
        (Method::POST, "update", json!({"to_version":1})),
    ] {
        assert_eq!(
            h.api(
                method,
                &format!("/tenants/other/projects/orders/{suffix}"),
                BOOT,
                body
            )
            .await
            .0,
            409
        );
    }
    let mut local = tool.clone();
    local.kind.set_auth_ref(None);
    other
        .sync_template(
            foreign.id,
            &forge_store::TemplateSync {
                template_id: t.id,
                version: 1,
                variables: &vars,
                auths: &[],
                conns: &[],
                tools: &[forge_store::SyncTool {
                    key: id.to_string(),
                    input: local.clone(),
                    auth: None,
                    connection: None,
                    overridable: ["description".to_string()].into_iter().collect(),
                    needs_setup: false,
                    secret: None,
                }],
                resources: &[],
                prompts: &[],
                keep_removed: false,
                dry_run: false,
                expect: None,
            },
        )
        .await
        .unwrap();
    let linked = other
        .get_tool_by_name(foreign.id, "find_order")
        .await
        .unwrap();
    local.description = "Local description".into();
    other
        .update_tool(foreign.id, linked.id, &local)
        .await
        .unwrap();

    ts.delete_tool(p.id, id).await.unwrap();
    let removal = h.ok(Method::GET, &preview, json!(null)).await;
    assert_eq!(removal["version"], 1);
    assert_eq!(removal["removed_tools"][0]["name"], "find_order");
    assert_eq!(removal["targets"], json!(["other"]));
    assert_eq!(
        removal["removed_tools"][0]["overrides"],
        json!([{"tenant":"other","fields":["description"]}])
    );
    other.delete_project(foreign.id).await.unwrap();
    assert_eq!(
        h.ok(
            Method::POST,
            &publish,
            json!({"revision":removal["revision"]})
        )
        .await["version"],
        2
    );
    assert_eq!(h.ok(Method::POST, &publish, body).await["version"], 1);

    for header in [
        "Authorization",
        "Ocp-Apim-Subscription-Key",
        "X-Functions-Key",
        "x-CuStOm-kEy",
        "X-Auth",
        "X-Signature",
    ] {
        let mut unsafe_tool = tool.clone();
        let forge_core::ToolKind::Http(http) = &mut unsafe_tool.kind else {
            unreachable!()
        };
        http.params.push(serde_json::from_value(json!({
            "location":"header", "name":"setting", "wire_name":header, "fixed_value":secret_value
        })).unwrap());
        let invalid_tool = ts.create_tool(p.id, &unsafe_tool).await.unwrap();
        let invalid = h.api(Method::GET, &preview, BOOT, json!(null)).await;
        assert_eq!(invalid.0, 422, "{header}");
        assert!(!invalid.1.to_string().contains(&secret_value));
        ts.delete_tool(p.id, invalid_tool.id).await.unwrap();
    }
    let forge_core::ToolKind::Http(http) = &mut tool.kind else {
        unreachable!()
    };
    for (header, value) in [
        ("X-API-Version", "2026-12"),
        ("Idempotency-Key", "orders-bootstrap"),
    ] {
        http.params.push(
            serde_json::from_value(json!({
                "location":"header", "name":header, "fixed_value":value
            }))
            .unwrap(),
        );
    }
    ts.create_tool(p.id, &tool).await.unwrap();
    h.ok(Method::GET, &preview, json!(null)).await;

    auth.secret_ref = forge_core::SecretRef::parse("env:HOME_ONLY").unwrap();
    ts.update_auth_config(p.id, a.id, &auth).await.unwrap();
    let invalid = h.api(Method::GET, &preview, BOOT, json!(null)).await;
    assert_eq!(invalid.0, 422);
    assert!(!invalid.1.to_string().contains("HOME_ONLY"));
    let oauth: AuthConfigInput = serde_json::from_value(json!({
        "name": "oauth", "secret_ref":"sealed:ORDERS_TOKEN",
        "kind":{"type":"oauth2_client_credentials","client_id":"orders",
            "token_url":format!("https://example.com/token?client_secret={secret_value}")}
    }))
    .unwrap();
    auth.secret_ref = forge_core::SecretRef::parse("sealed:ORDERS_TOKEN").unwrap();
    ts.update_auth_config(p.id, a.id, &auth).await.unwrap();
    ts.create_auth_config(p.id, &oauth).await.unwrap();
    let invalid = h.api(Method::GET, &preview, BOOT, json!(null)).await;
    assert_eq!(invalid.0, 422);
    assert!(!invalid.1.to_string().contains(&secret_value));
    ts.delete_project(p.id).await.unwrap();
    assert!(op.get_template(&t.slug).await.is_err());
}
