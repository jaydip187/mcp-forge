//! The builder API mirrored per tenant for operators:
//! `/operator/v1/tenants/{tenant}/api/...`, with the same sub-paths as the
//! self-hosted `/api/...`.
#![cfg(feature = "hosted")]

mod hosted_common;

use forge_core::{AuthConfigInput, DbConnectionInput, ProjectInput, TenantId, ToolInput};
use hosted_common::{Hosted, BASE, BOOT};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

async fn start() -> Option<Hosted> {
    Hosted::start(env!("CARGO_CRATE_NAME"), false).await
}

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..10])
}

/// A tenant with project `crm` holding tool `ping`: (slug, id, project id, tool id).
async fn tenant(h: &Hosted) -> (String, TenantId, Uuid, Uuid) {
    let slug = uniq("t");
    let t = h
        .ok(
            Method::POST,
            "/tenants",
            json!({ "slug": slug, "name": "Acme" }),
        )
        .await;
    let id = TenantId(t["id"].as_str().unwrap().parse().unwrap());
    let ts = h.state.store.tenant(id);
    let p = ts
        .create_project(&ProjectInput {
            name: "CRM".into(),
            slug: Some("crm".into()),
        })
        .await
        .unwrap();
    let tool = ts.create_tool(p.id, &tool_input("ping")).await.unwrap();
    (slug, id, p.id, tool.id)
}

fn tool_json(name: &str) -> Value {
    json!({
        "name": name, "description": "Ping the upstream",
        "kind": { "type": "http", "method": "GET", "base_url": "https://api.example.com", "path_template": "/" }
    })
}

fn tool_input(name: &str) -> ToolInput {
    serde_json::from_value(tool_json(name)).unwrap()
}

/// A token holding exactly `scopes`.
async fn token(h: &Hosted, scopes: &[&str]) -> String {
    let v = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": uniq("tok"), "scopes": scopes }),
        )
        .await;
    v["token"].as_str().unwrap().to_owned()
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn operator_edits_tenant_tool() {
    let Some(h) = start().await else { return };
    let (t, _, pid, _) = tenant(&h).await;
    let base = format!("/tenants/{t}/api/projects/{pid}");
    let created = h
        .ok(Method::POST, &format!("{base}/tools"), tool_json("lookup"))
        .await;
    let tid = created["id"].as_str().unwrap();
    let got = h
        .ok(Method::GET, &format!("{base}/tools/{tid}"), Value::Null)
        .await;
    assert_eq!(got["name"], "lookup");
    let list = h
        .ok(
            Method::GET,
            &format!("/tenants/{t}/api/projects"),
            Value::Null,
        )
        .await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");

    // The tenant's MCP endpoint lists the new tool.
    h.allow_keys(&t).await;
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/projects/crm/keys"),
            json!({ "name": "agent", "owner": h.owner(&t).await }),
        )
        .await;
    let c = h.connect(&t, "crm", key["key"].as_str().unwrap()).await;
    let names: Vec<String> = c
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    c.cancel().await.unwrap();
    assert!(names.contains(&"lookup".to_owned()), "{names:?}");
}

#[tokio::test]
async fn tenant_isolation_by_ids() {
    let Some(h) = start().await else { return };
    let (a, _, a_pid, _) = tenant(&h).await;
    let (_, b_id, b_pid, b_tool) = tenant(&h).await;
    let bs = h.state.store.tenant(b_id);
    let auth: AuthConfigInput = serde_json::from_value(
        json!({ "name": "gh", "kind": { "type": "bearer" }, "secret_ref": "sealed:gh" }),
    )
    .unwrap();
    let b_auth = bs.create_auth_config(b_pid, &auth).await.unwrap().id;
    let conn: DbConnectionInput = serde_json::from_value(json!({
        "name": "db", "driver": "postgres", "dsn_ref": "sealed:db", "access_mode": "read_only",
    }))
    .unwrap();
    let b_conn = bs.create_connection(b_pid, &conn).await.unwrap().id;

    let under_a = |p: &str| format!("/tenants/{a}/api{p}");
    for path in [
        format!("/projects/{b_pid}"),
        format!("/projects/{b_pid}/tools"),
        format!("/projects/{b_pid}/tools/{b_tool}"),
        format!("/projects/{a_pid}/tools/{b_tool}"),
        format!("/projects/{a_pid}/auth-configs/{b_auth}"),
        format!("/projects/{a_pid}/db-connections/{b_conn}"),
    ] {
        let (st, v) = h.api(Method::GET, &under_a(&path), BOOT, Value::Null).await;
        assert_eq!(st, 404, "GET {path}: {v}");
    }
    for (method, path, body) in [
        (
            Method::PUT,
            format!("/projects/{a_pid}/tools/{b_tool}"),
            tool_json("hijacked"),
        ),
        (
            Method::DELETE,
            format!("/projects/{a_pid}/tools/{b_tool}"),
            Value::Null,
        ),
        (
            Method::DELETE,
            format!("/projects/{a_pid}/auth-configs/{b_auth}"),
            Value::Null,
        ),
        (
            Method::DELETE,
            format!("/projects/{a_pid}/db-connections/{b_conn}"),
            Value::Null,
        ),
        (
            Method::POST,
            format!("/projects/{b_pid}/tools"),
            tool_json("planted"),
        ),
        (Method::DELETE, format!("/projects/{b_pid}"), Value::Null),
    ] {
        let (st, v) = h.api(method.clone(), &under_a(&path), BOOT, body).await;
        assert_eq!(st, 404, "{method} {path}: {v}");
    }
    // B is unchanged.
    let tools = bs.list_tools(b_pid).await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "ping");
    assert!(bs.get_auth_config(b_pid, b_auth).await.is_ok());
    assert!(bs.get_connection(b_pid, b_conn).await.is_ok());
}

#[tokio::test]
async fn scopes_per_route() {
    let Some(h) = start().await else { return };
    let (t, _, pid, tid) = tenant(&h).await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let read = token(&h, &["tenants:read"]).await;
    let write = token(&h, &["projects:write"]).await;
    let calls = token(&h, &["calls:read"]).await;
    let audit = token(&h, &["audit:read"]).await;

    let (st, _) = h.api(Method::GET, &p("/tools"), &read, Value::Null).await;
    assert_eq!(st, 200);
    let (st, v) = h
        .api(
            Method::PUT,
            &p(&format!("/tools/{tid}")),
            &read,
            tool_json("ping"),
        )
        .await;
    assert_eq!(st, 403, "{v}");
    let (st, v) = h
        .api(
            Method::PUT,
            &p(&format!("/tools/{tid}")),
            &write,
            tool_json("ping"),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    // Writing needs no read scope, reading needs it.
    let (st, _) = h.api(Method::GET, &p("/tools"), &write, Value::Null).await;
    assert_eq!(st, 403);

    // The call log needs `calls:read`.
    let (st, _) = h.api(Method::GET, &p("/calls"), &read, Value::Null).await;
    assert_eq!(st, 403);
    let (st, v) = h.api(Method::GET, &p("/calls"), &calls, Value::Null).await;
    assert_eq!(st, 200, "{v}");
    let (st, _) = h
        .api(Method::GET, &p("/calls/summary"), &calls, Value::Null)
        .await;
    assert_eq!(st, 200);
    let (st, _) = h.api(Method::GET, &p("/tools"), &calls, Value::Null).await;
    assert_eq!(st, 403);

    // The project audit needs `audit:read`.
    let (st, _) = h.api(Method::GET, &p("/audit"), &read, Value::Null).await;
    assert_eq!(st, 403);
    let (st, v) = h.api(Method::GET, &p("/audit"), &audit, Value::Null).await;
    assert_eq!(st, 200, "{v}");

    // An unknown tenant is 404, a missing token 401.
    let (st, _) = h
        .api(
            Method::GET,
            &format!("/tenants/{}/api/projects", uniq("nope")),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(st, 404);
    let r = h
        .http(BASE)
        .get(h.url(BASE, &format!("/operator/v1{}", p("/tools"))))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    // Unknown sub-paths need a token too.
    let r = h
        .http(BASE)
        .get(h.url(BASE, &format!("/operator/v1/tenants/{t}/api/nothing-here")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
}

#[tokio::test]
async fn suspended_tenant_reads_but_refuses_writes() {
    let Some(h) = start().await else { return };
    let (t, _, pid, tid) = tenant(&h).await;
    h.ok(Method::POST, &format!("/tenants/{t}/suspend"), Value::Null)
        .await;
    let base = format!("/tenants/{t}/api/projects/{pid}");
    let (st, _) = h
        .api(
            Method::GET,
            &format!("{base}/tools/{tid}"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(st, 200);
    let (st, v) = h
        .api(
            Method::POST,
            &format!("{base}/tools"),
            BOOT,
            tool_json("more"),
        )
        .await;
    assert_eq!(st, 409, "{v}");
}

#[tokio::test]
async fn refused_in_hosted_mode() {
    let Some(h) = start().await else { return };
    let (t, id, pid, tid) = tenant(&h).await;
    let auth: AuthConfigInput = serde_json::from_value(
        json!({ "name": "gh", "kind": { "type": "bearer" }, "secret_ref": "sealed:gh" }),
    )
    .unwrap();
    let aid = h
        .state
        .store
        .tenant(id)
        .create_auth_config(pid, &auth)
        .await
        .unwrap()
        .id;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    for (method, path) in [
        // Improve with Claude.
        (Method::POST, p(&format!("/tools/{tid}/improve"))),
        // Self-hosted access keys, connected apps and upstream OAuth.
        (Method::GET, p("/api-keys")),
        (Method::POST, p("/api-keys")),
        (Method::DELETE, p(&format!("/api-keys/{}", Uuid::new_v4()))),
        (Method::GET, p("/connected-apps")),
        (
            Method::DELETE,
            p(&format!("/connected-apps/{}", Uuid::new_v4())),
        ),
        (Method::GET, p("/oauth")),
        (Method::POST, p(&format!("/auth-configs/{aid}/oauth/start"))),
        (Method::DELETE, p(&format!("/auth-configs/{aid}/oauth"))),
    ] {
        let (st, v) = h.api(method.clone(), &path, BOOT, json!({})).await;
        assert_eq!(st, 404, "{method} {path}: {v}");
        assert_eq!(
            code(&v),
            "not_available_in_hosted_mode",
            "{method} {path}: {v}"
        );
    }
    // Spec import never reads the server's files.
    let (st, v) = h
        .api(
            Method::POST,
            &p("/import/openapi/preview"),
            BOOT,
            json!({ "url": "file:///etc/passwd" }),
        )
        .await;
    assert_eq!(st, 400, "{v}");
    // Server-local settings aren't reported.
    let info = h
        .ok(Method::GET, &format!("/tenants/{t}/api/info"), Value::Null)
        .await;
    assert_eq!(info["mode"], "hosted", "{info}");
    assert!(
        info.get("exe").is_none() && info.get("data_dir").is_none(),
        "{info}"
    );
}

#[tokio::test]
async fn session_cookie_not_accepted() {
    let Some(h) = start().await else { return };
    let (t, _, pid, _) = tenant(&h).await;
    let url = h.url(
        BASE,
        &format!("/operator/v1/tenants/{t}/api/projects/{pid}/tools"),
    );
    let cookie = format!(
        "{}=whatever; forge_csrf=x",
        mcp_forge::login::cookie_name(h.addr.port())
    );
    let r = h
        .http(BASE)
        .get(&url)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let r = h
        .http(BASE)
        .post(&url)
        .header("cookie", &cookie)
        .header("x-csrf-token", "x")
        .json(&tool_json("sneaky"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
}

#[tokio::test]
async fn one_audit_entry_per_write() {
    let Some(h) = start().await else { return };
    let (t, _, pid, _) = tenant(&h).await;
    let tok = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": uniq("builder"), "scopes": ["projects:write"] }),
        )
        .await;
    let (tok_id, tok_name, secret) = (
        tok["id"].as_str().unwrap().to_owned(),
        tok["name"].as_str().unwrap().to_owned(),
        tok["token"].as_str().unwrap().to_owned(),
    );
    let (st, v) = h
        .api(
            Method::POST,
            &format!("/tenants/{t}/api/projects/{pid}/tools"),
            &secret,
            tool_json("audited"),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    let rows = h
        .ok(Method::GET, &format!("/audit?tenant={t}"), Value::Null)
        .await;
    let rows: Vec<&Value> = rows
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["action"].as_str().unwrap_or_default().contains("/api/"))
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let r = rows[0];
    assert_eq!(
        r["action"],
        "POST /tenants/{tenant}/api/projects/{project_id}/tools"
    );
    assert_eq!(r["actor"], format!("operator:{tok_name}"));
    assert_eq!(r["details"]["token_id"], tok_id.as_str(), "{r}");
    assert_eq!(
        r["target"],
        format!("/tenants/{t}/api/projects/{pid}/tools")
    );
    // No request body is kept.
    assert!(!r.to_string().contains("Ping the upstream"), "{r}");
}
