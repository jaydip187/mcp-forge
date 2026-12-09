//! Two tenants on one Postgres store: neither can read, change or point at
//! the other's data, and a connection with no tenant set sees nothing.
#![cfg(feature = "pg")]

use chrono::{SubsecRound, Utc};
use forge_core::{
    AuthConfigInput, CallEntry, CallStatus, DbConnectionInput, ProjectInput, PromptInput,
    ResourceInput, ToolDef, ToolInput,
};
use forge_store::{
    pg_test, ApiKeyInput, CallFilter, ConflictPolicy, Store, StoreError, TenantStore,
};
use serde_json::json;
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");

fn project(name: &str) -> ProjectInput {
    ProjectInput {
        name: name.into(),
        slug: None,
    }
}

fn tool(name: &str, auth_ref: Option<Uuid>) -> ToolInput {
    serde_json::from_value(json!({
        "name": name,
        "description": "Fetch a user",
        "kind": {
            "type": "http", "method": "GET", "base_url": "https://api.example.com",
            "path_template": "/users/{id}",
            "params": [{ "name": "id", "location": "path", "required": true }],
            "auth_ref": auth_ref,
        }
    }))
    .unwrap()
}

fn auth(name: &str) -> AuthConfigInput {
    serde_json::from_value(json!({
        "name": name, "kind": { "type": "bearer" }, "secret_ref": "env:TOKEN"
    }))
    .unwrap()
}

fn conn(name: &str) -> DbConnectionInput {
    serde_json::from_value(json!({ "name": name, "driver": "postgres", "dsn_ref": "env:DB_URL" }))
        .unwrap()
}

fn call(project_id: Uuid) -> CallEntry {
    CallEntry {
        id: Uuid::new_v4(),
        project_id,
        ts: Utc::now().trunc_subsecs(3),
        tool_id: None,
        tool_name: "get_user".into(),
        origin: "mcp".into(),
        client: None,
        arguments: json!({}),
        status: CallStatus::Ok,
        duration_ms: 1,
        response_chars: 2,
        upstream_status: Some(200),
        error: None,
        approval: None,
        api_key: None,
        parent_id: None,
        trace_id: None,
    }
}

/// Tenant A's ids, after filling a project with one of everything.
struct Filled {
    project: Uuid,
    tool: Uuid,
    auth: Uuid,
    conn: Uuid,
    resource: Uuid,
    prompt: Uuid,
    key: Uuid,
    call: Uuid,
}

async fn fill(a: &TenantStore) -> Filled {
    let p = a.create_project(&project("CRM")).await.unwrap();
    let au = a.create_auth_config(p.id, &auth("api")).await.unwrap();
    let t = a
        .create_tool(p.id, &tool("get_user", Some(au.id)))
        .await
        .unwrap();
    let c = a.create_connection(p.id, &conn("shop")).await.unwrap();
    let r = a
        .create_resource(
            p.id,
            &ResourceInput {
                name: "guide".into(),
                description: String::new(),
                mime_type: "text/plain".into(),
                content: "hello".into(),
            },
        )
        .await
        .unwrap();
    let pr = a
        .create_prompt(
            p.id,
            &PromptInput {
                name: "triage".into(),
                description: String::new(),
                arguments: vec![],
                template: "Look at it".into(),
            },
        )
        .await
        .unwrap();
    let (k, _) = a
        .create_api_key(
            p.id,
            &ApiKeyInput {
                name: "ci".into(),
                tools: None,
                expires_at: None,
            },
            None,
            None,
        )
        .await
        .unwrap();
    let e = call(p.id);
    a.append_call(&e).await.unwrap();
    Filled {
        project: p.id,
        tool: t.id,
        auth: au.id,
        conn: c.id,
        resource: r.id,
        prompt: pr.id,
        key: k.id,
        call: e.id,
    }
}

async fn two_tenants() -> Option<(Store, TenantStore, TenantStore)> {
    let store = pg_test::store(NAME).await?;
    let a = store.tenant(pg_test::new_tenant(&store).await);
    let b = store.tenant(pg_test::new_tenant(&store).await);
    Some((store, a, b))
}

fn not_found<T: std::fmt::Debug>(r: Result<T, StoreError>) {
    assert!(matches!(r, Err(StoreError::NotFound(_))), "{r:?}");
}

#[tokio::test]
async fn other_tenant_sees_nothing() {
    let Some((_s, a, b)) = two_tenants().await else {
        return;
    };
    let f = fill(&a).await;
    not_found(b.get_project(f.project).await);
    assert!(b.list_projects().await.unwrap().is_empty());
    not_found(b.list_tools(f.project).await);
    not_found(b.get_tool(f.project, f.tool).await);
    not_found(b.get_auth_config(f.project, f.auth).await);
    not_found(b.get_connection(f.project, f.conn).await);
    not_found(b.get_resource(f.project, f.resource).await);
    not_found(b.get_prompt(f.project, f.prompt).await);
    not_found(b.list_api_keys(f.project).await);
    not_found(b.list_calls(f.project, &CallFilter::default(), 50).await);
    not_found(b.get_call(f.project, f.call).await);
    not_found(
        b.update_tool(f.project, f.tool, &tool("renamed", None))
            .await,
    );
    not_found(b.delete_tool(f.project, f.tool).await);
    not_found(b.delete_api_key(f.project, f.key).await);
    not_found(b.delete_project(f.project).await);
    // A's data is untouched.
    let t: ToolDef = a.get_tool(f.project, f.tool).await.unwrap();
    assert_eq!(t.name, "get_user");
    assert_eq!(a.list_api_keys(f.project).await.unwrap().len(), 1);
    assert_eq!(a.list_projects().await.unwrap().len(), 1);
}

#[tokio::test]
async fn cross_tenant_reference_is_rejected() {
    let Some((_s, a, b)) = two_tenants().await else {
        return;
    };
    let f = fill(&a).await;
    let bp = b.create_project(&project("CRM")).await.unwrap();
    let r = b.create_tool(bp.id, &tool("steal", Some(f.auth))).await;
    assert!(r.is_err(), "{r:?}");
    // Bundles name their references, so they can only reach their own tenant.
    let r = b
        .import_bundle(bp.id, &[], &[], &[], ConflictPolicy::Fail)
        .await;
    assert!(r.is_ok(), "{r:?}");
}

#[tokio::test]
async fn slugs_are_per_tenant() {
    let Some((_s, a, b)) = two_tenants().await else {
        return;
    };
    let pa = a.create_project(&project("CRM")).await.unwrap();
    let pb = b.create_project(&project("CRM")).await.unwrap();
    assert_eq!(pa.slug, pb.slug);
    assert_eq!(a.get_project_by_slug("crm").await.unwrap().id, pa.id);
    assert_eq!(b.get_project_by_slug("crm").await.unwrap().id, pb.id);
}

#[tokio::test]
async fn unset_tenant_sees_nothing() {
    let Some((s, a, _b)) = two_tenants().await else {
        return;
    };
    fill(&a).await;
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM tools")
        .fetch_one(pg_test::app_pool(&s))
        .await
        .unwrap();
    assert_eq!(n, 0);
    // And can't write either: the row's tenant would be empty.
    let r = sqlx::query("INSERT INTO projects (id, name, slug, created_at, updated_at) VALUES ('x', 'x', 'x', now(), now())")
        .execute(pg_test::app_pool(&s))
        .await;
    assert!(r.is_err());
}

/// The same edits give the same results on SQLite and Postgres.
#[tokio::test]
async fn same_results_as_sqlite() {
    let Some((_s, a, _b)) = two_tenants().await else {
        return;
    };
    let lite_store = Store::open_in_memory().await.unwrap();
    let lite = lite_store.local();
    let mut out = Vec::new();
    for s in [&lite, &a] {
        let p = s.create_project(&project("Parity")).await.unwrap();
        let au = s.create_auth_config(p.id, &auth("api")).await.unwrap();
        let fp0 = s.project_fingerprint(p.id).await.unwrap();
        for n in ["b_tool", "a_tool", "c_tool"] {
            s.create_tool(p.id, &tool(n, Some(au.id))).await.unwrap();
        }
        let first = s.list_tools(p.id).await.unwrap()[0].clone();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let mut input = first.input();
        input.description = "changed".into();
        s.update_tool(p.id, first.id, &input).await.unwrap();
        let fp1 = s.project_fingerprint(p.id).await.unwrap();
        assert_ne!(fp0, fp1);
        let summary: Vec<(String, String, bool)> = s
            .list_tools(p.id)
            .await
            .unwrap()
            .into_iter()
            .map(|t| (t.name, t.description, t.enabled))
            .collect();
        let calls = {
            s.append_call(&call(p.id)).await.unwrap();
            s.list_calls(p.id, &CallFilter::default(), 10)
                .await
                .unwrap()
                .len()
        };
        out.push((summary, calls));
    }
    assert_eq!(out[0], out[1]);
}
