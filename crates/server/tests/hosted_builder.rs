//! The builder API mirrored per tenant for operators:
//! `/operator/v1/tenants/{tenant}/api/...`, with the same sub-paths as the
//! self-hosted `/api/...`.

mod hosted_common;

use forge_core::{AuthConfigInput, DbConnectionInput, ProjectInput, TenantId, ToolInput, ToolKind};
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
    assert_eq!(info["client_id_documents"], false, "{info}");
    assert!(
        info.get("exe").is_none() && info.get("data_dir").is_none(),
        "{info}"
    );
    // What an upstream needs to verify identity assertions.
    let id = &info["identity"];
    let issuer = id["issuer"].as_str().unwrap_or_default();
    assert!(issuer.starts_with("http"), "{info}");
    assert_eq!(
        id["jwks_url"],
        format!("{issuer}/.well-known/jwks.json"),
        "{info}"
    );
    assert!(
        id["claims"]
            .as_array()
            .is_some_and(|c| c.iter().any(|x| x["name"] == "sub")),
        "{info}"
    );
    assert!(
        id["verify_url"]
            .as_str()
            .is_some_and(|u| u.ends_with("/#/verify")),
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

// ---- tenant policy on writes --------------------------------------------------

/// Merges `policy` into tenant `t`'s policy.
async fn set_policy(h: &Hosted, t: &str, policy: Value) {
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "policy": policy }),
    )
    .await;
}

/// The field names of a 422.
fn fields(v: &Value) -> Vec<String> {
    v["error"]["fields"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| f["field"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Expects a 422 naming `field`.
fn refused_on(st: u16, v: &Value, field: &str) {
    assert_eq!(st, 422, "{v}");
    assert!(fields(v).iter().any(|f| f == field), "{field}: {v}");
}

#[tokio::test]
async fn non_sealed_secret_ref_refused() {
    let Some(h) = start().await else { return };
    let (t, id, pid, _) = tenant(&h).await;
    set_policy(
        &h,
        &t,
        json!({ "capabilities": { "db_connections": true } }),
    )
    .await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let auth = |r: &str| json!({ "name": "gh", "kind": { "type": "bearer" }, "secret_ref": r });

    let (st, v) = h
        .api(Method::POST, &p("/auth-configs"), BOOT, auth("env:GH"))
        .await;
    refused_on(st, &v, "secret_ref");
    let (st, v) = h
        .api(Method::POST, &p("/auth-configs"), BOOT, auth("keyring:GH"))
        .await;
    refused_on(st, &v, "secret_ref");
    let ts = h.state.store.tenant(id);
    assert!(ts.list_auth_configs(pid).await.unwrap().is_empty());

    let made = h
        .ok(Method::POST, &p("/auth-configs"), auth("sealed:GH"))
        .await;
    let aid = made["id"].as_str().unwrap();
    let (st, v) = h
        .api(
            Method::PUT,
            &p(&format!("/auth-configs/{aid}")),
            BOOT,
            auth("env:GH"),
        )
        .await;
    refused_on(st, &v, "secret_ref");
    let saved = ts.list_auth_configs(pid).await.unwrap();
    assert_eq!(saved[0].secret_ref.to_string(), "sealed:GH");

    // Connection DSNs too, on create and update.
    let conn = |r: &str| json!({ "name": "db", "driver": "postgres", "dsn_ref": r, "access_mode": "read_only" });
    let (st, v) = h
        .api(Method::POST, &p("/db-connections"), BOOT, conn("env:DB"))
        .await;
    refused_on(st, &v, "dsn_ref");
    let made = h
        .ok(Method::POST, &p("/db-connections"), conn("sealed:DB"))
        .await;
    let cid = made["id"].as_str().unwrap();
    let (st, v) = h
        .api(
            Method::PUT,
            &p(&format!("/db-connections/{cid}")),
            BOOT,
            conn("env:DB"),
        )
        .await;
    refused_on(st, &v, "dsn_ref");

    // And the project's Anthropic key reference.
    let (st, v) = h
        .api(
            Method::PUT,
            &p("/settings"),
            BOOT,
            json!({ "anthropic_key_ref": "env:ANTHROPIC_API_KEY" }),
        )
        .await;
    refused_on(st, &v, "anthropic_key_ref");
}

#[tokio::test]
async fn blocked_upstream_url_refused() {
    let Some(h) = start().await else { return };
    let (t, id, pid, tid) = tenant(&h).await;
    set_policy(
        &h,
        &t,
        json!({ "egress": { "mode": "allowlist", "hosts": ["api.example.com"] } }),
    )
    .await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let evil = |name: &str| {
        json!({
            "name": name, "description": "Ping elsewhere",
            "kind": { "type": "http", "method": "GET", "base_url": "https://evil.example.net", "path_template": "/" }
        })
    };

    // Tools: create and update.
    let (st, v) = h.api(Method::POST, &p("/tools"), BOOT, evil("away")).await;
    refused_on(st, &v, "kind.base_url");
    let (st, v) = h
        .api(
            Method::PUT,
            &p(&format!("/tools/{tid}")),
            BOOT,
            evil("ping"),
        )
        .await;
    refused_on(st, &v, "kind.base_url");
    let (st, v) = h
        .api(Method::POST, &p("/tools"), BOOT, tool_json("allowed"))
        .await;
    assert_eq!(st, 201, "{v}");

    // Auth configs: token and authorization URLs.
    let cc = |url: &str| {
        json!({
            "name": "cc", "secret_ref": "sealed:CC",
            "kind": { "type": "oauth2_client_credentials", "token_url": url, "client_id": "forge" }
        })
    };
    let (st, v) = h
        .api(
            Method::POST,
            &p("/auth-configs"),
            BOOT,
            cc("https://evil.example.net/token"),
        )
        .await;
    refused_on(st, &v, "kind.token_url");
    let made = h
        .ok(
            Method::POST,
            &p("/auth-configs"),
            cc("https://api.example.com/token"),
        )
        .await;
    let aid = made["id"].as_str().unwrap();
    let (st, v) = h
        .api(
            Method::PUT,
            &p(&format!("/auth-configs/{aid}")),
            BOOT,
            cc("https://evil.example.net/token"),
        )
        .await;
    refused_on(st, &v, "kind.token_url");
    let (st, v) = h
        .api(
            Method::POST,
            &p("/auth-configs"),
            BOOT,
            json!({
                "name": "ac", "secret_ref": "sealed:AC",
                "kind": {
                    "type": "oauth2_authorization_code", "client_id": "forge",
                    "auth_url": "https://evil.example.net/authorize",
                    "token_url": "https://api.example.com/token"
                }
            }),
        )
        .await;
    refused_on(st, &v, "kind.auth_url");

    // Nothing refused was saved: `ping` and `allowed` only.
    let names: Vec<String> = h
        .state
        .store
        .tenant(id)
        .list_tools(pid)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[tokio::test]
async fn capability_flag_off_refuses_db_connection() {
    let Some(h) = start().await else { return };
    let (t, _, pid, _) = tenant(&h).await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let conn = |driver: &str, mode: &str| json!({ "name": "db", "driver": driver, "dsn_ref": "sealed:DB", "access_mode": mode });
    // New tenants have database connections off.
    let (st, v) = h
        .api(
            Method::POST,
            &p("/db-connections"),
            BOOT,
            conn("postgres", "read_only"),
        )
        .await;
    refused_on(st, &v, "driver");

    set_policy(
        &h,
        &t,
        json!({ "capabilities": { "db_connections": true } }),
    )
    .await;
    let (st, v) = h
        .api(
            Method::POST,
            &p("/db-connections"),
            BOOT,
            conn("sqlite", "read_only"),
        )
        .await;
    refused_on(st, &v, "driver");
    let made = h
        .ok(
            Method::POST,
            &p("/db-connections"),
            conn("postgres", "read_only"),
        )
        .await;
    let cid = made["id"].as_str().unwrap();
    // curated_write is a capability of its own.
    let (st, v) = h
        .api(
            Method::PUT,
            &p(&format!("/db-connections/{cid}")),
            BOOT,
            conn("postgres", "curated_write"),
        )
        .await;
    refused_on(st, &v, "access_mode");
    // So is the agent-written SQL tool.
    let (st, v) = h
        .api(
            Method::POST,
            &p(&format!("/db-connections/{cid}/exploration-tools")),
            BOOT,
            json!({ "modes": ["run_sql"] }),
        )
        .await;
    refused_on(st, &v, "modes[0].kind.mode");
    let (st, v) = h
        .api(
            Method::POST,
            &p("/tools"),
            BOOT,
            json!({
                "name": "q", "description": "Run SQL",
                "kind": { "type": "sql", "connection_id": cid, "mode": { "type": "run_sql" } }
            }),
        )
        .await;
    refused_on(st, &v, "kind.mode");
}

#[tokio::test]
async fn bundle_import_checked() {
    let Some(h) = start().await else { return };
    let (t, id, pid, _) = tenant(&h).await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let import = |bundle: Value| json!({ "content": bundle.to_string() });

    // Database connections are off for this tenant.
    let (st, v) = h
        .api(
            Method::POST,
            &p("/import/bundle"),
            BOOT,
            import(json!({
                "version": 1,
                "db_connections": [{ "name": "db", "driver": "postgres", "dsn_ref": "sealed:DB" }]
            })),
        )
        .await;
    refused_on(st, &v, "db_connections[0]");

    set_policy(
        &h,
        &t,
        json!({ "egress": { "mode": "allowlist", "hosts": ["api.example.com"] } }),
    )
    .await;
    let tool = |url: &str| {
        json!({
            "name": "far", "description": "Somewhere",
            "kind": { "type": "http", "method": "GET", "base_url": url, "path_template": "/" },
            "auth": "gh"
        })
    };
    let bundle = |url: &str| {
        json!({
            "version": 1,
            "auth_configs": [{ "name": "gh", "kind": { "type": "bearer" }, "secret_ref": "env:GH" }],
            "tools": [tool(url)]
        })
    };
    let (st, v) = h
        .api(
            Method::POST,
            &p("/import/bundle"),
            BOOT,
            import(bundle("https://evil.example.net")),
        )
        .await;
    refused_on(st, &v, "tools[0].kind.base_url");
    let ts = h.state.store.tenant(id);
    assert_eq!(ts.list_tools(pid).await.unwrap().len(), 1);

    // An allowed bundle imports, with its secret references made sealed.
    let (st, v) = h
        .api(
            Method::POST,
            &p("/import/bundle"),
            BOOT,
            import(bundle("https://api.example.com")),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let auths = ts.list_auth_configs(pid).await.unwrap();
    assert_eq!(auths[0].secret_ref.to_string(), "sealed:GH");
}

#[tokio::test]
async fn slug_change_refused() {
    let Some(h) = start().await else { return };
    let (t, id, pid, _) = tenant(&h).await;
    let p = format!("/tenants/{t}/api/projects/{pid}");
    let (st, v) = h
        .api(
            Method::PUT,
            &p,
            BOOT,
            json!({ "name": "CRM", "slug": "crm-two" }),
        )
        .await;
    refused_on(st, &v, "slug");
    assert_eq!(
        h.state
            .store
            .tenant(id)
            .get_project(pid)
            .await
            .unwrap()
            .slug,
        "crm"
    );
    // Renaming, with the slug left out or unchanged, is fine.
    let v = h
        .ok(Method::PUT, &p, json!({ "name": "CRM 2", "slug": "crm" }))
        .await;
    assert_eq!(v["slug"], "crm", "{v}");
    let v = h.ok(Method::PUT, &p, json!({ "name": "CRM 3" })).await;
    assert_eq!(
        (v["name"].as_str(), v["slug"].as_str()),
        (Some("CRM 3"), Some("crm"))
    );
    // Projects can still be created.
    let (st, v) = h
        .api(
            Method::POST,
            &format!("/tenants/{t}/api/projects"),
            BOOT,
            json!({ "name": "Billing", "slug": "billing" }),
        )
        .await;
    assert_eq!(st, 201, "{v}");
}

/// A small OpenAPI document served from `server`.
fn users_spec(server: &str) -> Value {
    json!({
        "openapi": "3.0.3",
        "info": { "title": "Users", "version": "1.0" },
        "servers": [{ "url": server }],
        "paths": {
            "/users": { "get": { "operationId": "listUsers", "summary": "List users" } },
            "/users/{id}": {
                "get": {
                    "operationId": "getUser", "summary": "Get a user",
                    "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }]
                }
            }
        }
    })
}

fn users_spec_v2(server: &str) -> Value {
    let mut v = users_spec(server);
    v["info"]["version"] = json!("2.0");
    v["paths"]["/users/{id}"]["get"]["summary"] = json!("Fetch one user");
    v["paths"]["/users"]["post"] =
        json!({ "operationId": "createUser", "summary": "Create a user" });
    v
}

#[tokio::test]
async fn hosted_spec_import_and_reimport() {
    let Some(h) = start().await else { return };
    let (t, id, pid, _) = tenant(&h).await;
    set_policy(
        &h,
        &t,
        json!({ "egress": { "mode": "allowlist", "hosts": ["api.example.com"] } }),
    )
    .await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let ok_spec = users_spec("https://api.example.com").to_string();

    let pv = h
        .ok(
            Method::POST,
            &p("/import/openapi/preview"),
            json!({ "content": ok_spec }),
        )
        .await;
    assert_eq!(pv["operations"].as_array().unwrap().len(), 2, "{pv}");
    let done = h
        .ok(
            Method::POST,
            &p("/import/openapi"),
            json!({
                "content": ok_spec,
                "operations": [{ "key": "GET /users" }, { "key": "GET /users/{id}" }]
            }),
        )
        .await;
    let spec_id = done["spec"]["id"].as_str().unwrap().to_owned();
    assert_eq!(done["created"].as_array().unwrap().len(), 2, "{done}");
    let specs = h.ok(Method::GET, &p("/specs"), Value::Null).await;
    assert_eq!(specs.as_array().unwrap().len(), 1, "{specs}");
    let ts = h.state.store.tenant(id);
    let names: Vec<String> = ts
        .list_tools(pid)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(
        names.contains(&"listUsers".to_owned()) && names.contains(&"getUser".to_owned()),
        "{names:?}"
    );

    // Re-import: preview, then apply.
    let v2 = users_spec_v2("https://api.example.com").to_string();
    let reimport = p(&format!("/specs/{spec_id}/reimport"));
    let pv = h
        .ok(
            Method::POST,
            &format!("{reimport}/preview"),
            json!({ "content": v2 }),
        )
        .await;
    assert_eq!(pv["changed"].as_array().unwrap().len(), 1, "{pv}");
    assert_eq!(pv["added"][0]["key"], "POST /users", "{pv}");
    let res = h
        .ok(
            Method::POST,
            &reimport,
            json!({ "content": v2, "add": ["POST /users"] }),
        )
        .await;
    assert_eq!(res["spec"]["version"], "2.0", "{res}");
    assert_eq!(res["result"]["created"][0]["name"], "createUser", "{res}");
    assert_eq!(res["result"]["updated"].as_array().unwrap().len(), 1);
    assert_eq!(
        ts.get_tool_by_name(pid, "getUser")
            .await
            .unwrap()
            .description,
        "Fetch one user"
    );

    // A spec whose servers the tenant may not reach is refused, on import
    // and on re-import.
    let evil = users_spec("https://evil.example.net").to_string();
    let (st, v) = h
        .api(
            Method::POST,
            &p("/import/openapi"),
            BOOT,
            json!({ "content": evil, "operations": [{ "key": "GET /users" }] }),
        )
        .await;
    assert_eq!(st, 422, "{v}");
    assert!(
        fields(&v).iter().any(|f| f.starts_with("operations[0]")),
        "{v}"
    );
    let (st, v) = h
        .api(
            Method::POST,
            &reimport,
            BOOT,
            json!({ "content": users_spec_v2("https://evil.example.net").to_string(), "base_url": "" }),
        )
        .await;
    refused_on(st, &v, "base_url");
    assert_eq!(ts.list_specs(pid).await.unwrap().len(), 1);
    let kept = ts.get_tool_by_name(pid, "getUser").await.unwrap();
    assert_eq!(
        serde_json::to_value(&kept.kind).unwrap()["base_url"],
        "https://api.example.com"
    );
}

#[tokio::test]
async fn spec_url_fetch_blocks_private() {
    let Some(h) = start().await else { return };
    let (t, _, pid, _) = tenant(&h).await;
    // A reachable local server holding a spec: hosted mode must not fetch it.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = users_spec("https://api.example.com").to_string();
    let app = axum::Router::new().route(
        "/openapi.json",
        axum::routing::get(move || {
            let b = body.clone();
            async move { b }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("http://{addr}/openapi.json");
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let (st, v) = h
        .api(
            Method::POST,
            &p("/import/openapi/preview"),
            BOOT,
            json!({ "url": url }),
        )
        .await;
    assert_eq!(st, 400, "{v}");
    assert!(v.to_string().contains("private"), "{v}");
}

#[tokio::test]
async fn tenant_isolation_spec_id() {
    let Some(h) = start().await else { return };
    let (a, _, a_pid, _) = tenant(&h).await;
    let (_, b_id, b_pid, _) = tenant(&h).await;
    let bs = h.state.store.tenant(b_id);
    let spec = forge_store::NewSpec {
        kind: "openapi3".into(),
        title: "B".into(),
        version: "1".into(),
        source_url: None,
        filename: None,
        raw: users_spec("https://api.example.com").to_string(),
        options: json!({}),
    };
    let (b_spec, _) = bs.import_tools(b_pid, &spec, &[]).await.unwrap();
    let id = b_spec.id;
    let under_a = |p: &str| format!("/tenants/{a}/api/projects/{a_pid}{p}");
    for path in [
        format!("/specs/{id}/reimport/preview"),
        format!("/specs/{id}/reimport"),
    ] {
        let (st, v) = h.api(Method::POST, &under_a(&path), BOOT, json!({})).await;
        assert_eq!(st, 404, "POST {path}: {v}");
    }
    let (st, v) = h
        .api(Method::GET, &under_a("/specs"), BOOT, Value::Null)
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(v.as_array().unwrap().is_empty(), "{v}");
    let got = bs.get_spec(b_pid, id).await.unwrap();
    assert_eq!(got.title, "B");
    assert!(got.updated_at.is_none());
    assert_eq!(bs.list_specs(b_pid).await.unwrap().len(), 1);
}

/// An HTTP tool calling `url` (with auth config `auth`), made in the store.
async fn http_tool(h: &Hosted, id: TenantId, pid: Uuid, url: &str, auth: Option<Uuid>) -> Uuid {
    let input: ToolInput = serde_json::from_value(json!({
        "name": uniq("call"), "description": "Call the upstream",
        "kind": { "type": "http", "method": "GET", "base_url": url, "path_template": "/", "auth_ref": auth }
    }))
    .unwrap();
    h.state
        .store
        .tenant(id)
        .create_tool(pid, &input)
        .await
        .unwrap()
        .id
}

/// Runs a tool from the test console: status, body and `Retry-After`.
async fn test_run(h: &Hosted, t: &str, pid: Uuid, tool: Uuid) -> (u16, Value, Option<String>) {
    let path = format!("/operator/v1/tenants/{t}/api/projects/{pid}/tools/{tool}/test");
    let r = h
        .http(BASE)
        .post(h.url(BASE, &path))
        .bearer_auth(BOOT)
        .json(&json!({ "arguments": {} }))
        .send()
        .await
        .unwrap();
    let retry = r
        .headers()
        .get("retry-after")
        .map(|v| v.to_str().unwrap().to_owned());
    (
        r.status().as_u16(),
        r.json().await.unwrap_or(Value::Null),
        retry,
    )
}

/// The project's call log once it holds `n` entries (it is written in batches).
async fn calls_until(h: &Hosted, id: TenantId, pid: Uuid, n: usize) -> Vec<forge_core::CallEntry> {
    let ts = h.state.store.tenant(id);
    let mut got = Vec::new();
    for _ in 0..60 {
        got = ts
            .list_calls(pid, &forge_store::CallFilter::default(), 50)
            .await
            .unwrap();
        if got.len() >= n {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    got
}

#[tokio::test]
async fn test_run_counts_against_limits_before_any_mcp_call() {
    let Some(h) = start().await else { return };
    let (t, id, pid, _) = tenant(&h).await;
    let op = h.state.store.operator();
    let mut policy = op.get_tenant(id).await.unwrap().policy;
    policy.limits.tool_calls_per_min = 1;
    op.update_tenant(
        id,
        &forge_store::TenantPatch {
            policy: Some(policy),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Loopback: refused at once by hosted egress, but still a counted call.
    let tool = http_tool(&h, id, pid, "http://127.0.0.1:9", None).await;
    let (st, v, _) = test_run(&h, &t, pid, tool).await;
    assert_eq!(st, 200, "{v}");
    let (st, v, retry) = test_run(&h, &t, pid, tool).await;
    assert_eq!(st, 429, "{v}");
    assert_eq!(code(&v), "rate_limited", "{v}");
    let secs: u64 = retry.expect("Retry-After").parse().unwrap();
    assert!((1..=60).contains(&secs), "{secs}");
    // Both logged as self-hosted logs console runs, by the operator.
    let me = h.ok(Method::GET, "/whoami", Value::Null).await;
    let calls = calls_until(&h, id, pid, 2).await;
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls
        .iter()
        .all(|c| c.origin == "console" && c.client.as_deref() == me["name"].as_str()));
    assert!(calls
        .iter()
        .any(|c| c.status == forge_core::CallStatus::Limited));
}

#[tokio::test]
async fn test_run_uses_tenant_secret() {
    use wiremock::matchers::header;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let upstream = MockServer::start().await;
    Mock::given(header("authorization", "Bearer s3cret-value"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
        .expect(1)
        .mount(&upstream)
        .await;
    let (t, id, pid, _) = tenant(&h).await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/GH"),
        json!({ "value": "s3cret-value" }),
    )
    .await;
    let auth: AuthConfigInput = serde_json::from_value(
        json!({ "name": "gh", "kind": { "type": "bearer" }, "secret_ref": "sealed:GH" }),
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
    let tool = http_tool(&h, id, pid, &upstream.uri(), Some(aid)).await;
    let (st, v, _) = test_run(&h, &t, pid, tool).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["agent_view"]["is_error"], false, "{v}");
    assert_eq!(v["response"]["status"], 200, "{v}");
}

#[tokio::test]
async fn test_run_blocks_private_egress() {
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let Some(h) = start().await else { return };
    let trap = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&trap)
        .await;
    let (t, id, pid, _) = tenant(&h).await;
    let tool = http_tool(&h, id, pid, &trap.uri(), None).await;
    let (st, v, _) = test_run(&h, &t, pid, tool).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["agent_view"]["is_error"], true, "{v}");
    assert_eq!(v["error"]["kind"], "request", "{v}");
}

#[tokio::test]
async fn test_run_applies_egress_allowlist() {
    use wiremock::{Mock, MockServer, ResponseTemplate};
    // Loopback reachable, so only the tenant's allowlist stops the call.
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let upstream = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&upstream)
        .await;
    let (t, id, pid, _) = tenant(&h).await;
    let tool = http_tool(&h, id, pid, &upstream.uri(), None).await;
    set_policy(
        &h,
        &t,
        json!({ "egress": { "mode": "allowlist", "hosts": ["api.example.com"] } }),
    )
    .await;
    let (st, v, _) = test_run(&h, &t, pid, tool).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["agent_view"]["is_error"], true, "{v}");
    assert!(v.to_string().contains("egress allowlist"), "{v}");
}

#[tokio::test]
async fn introspection_respects_egress_allowlist() {
    use wiremock::{Mock, MockServer, ResponseTemplate};
    // Loopback reachable, so only the tenant's allowlist stops the fetch.
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let upstream = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .expect(0)
        .mount(&upstream)
        .await;
    let (t, id, pid, _) = tenant(&h).await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/GH"),
        json!({ "value": "s3cret-value" }),
    )
    .await;
    let auth: AuthConfigInput = serde_json::from_value(
        json!({ "name": "gh", "kind": { "type": "bearer" }, "secret_ref": "sealed:GH" }),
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
    set_policy(
        &h,
        &t,
        json!({ "egress": { "mode": "allowlist", "hosts": ["api.example.com"] } }),
    )
    .await;
    let p = format!("/tenants/{t}/api/projects/{pid}/import/openapi/preview");
    let (st, v) = h
        .api(
            Method::POST,
            &p,
            BOOT,
            json!({ "graphql": true, "url": format!("{}/graphql", upstream.uri()), "auth_ref": aid }),
        )
        .await;
    refused_on(st, &v, "url");
    // A plain spec URL too.
    let (st, v) = h
        .api(
            Method::POST,
            &p,
            BOOT,
            json!({ "url": format!("{}/openapi.json", upstream.uri()) }),
        )
        .await;
    refused_on(st, &v, "url");
    upstream.verify().await;
}

#[tokio::test]
async fn exploration_tools_all_or_nothing() {
    let Some(h) = start().await else { return };
    let (t, id, pid, _) = tenant(&h).await;
    set_policy(
        &h,
        &t,
        json!({ "capabilities": { "db_connections": true } }),
    )
    .await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let made = h
        .ok(
            Method::POST,
            &p("/db-connections"),
            json!({ "name": "db", "driver": "postgres", "dsn_ref": "sealed:DB", "access_mode": "read_only" }),
        )
        .await;
    let cid = made["id"].as_str().unwrap();
    let before = h
        .state
        .store
        .tenant(id)
        .list_tools(pid)
        .await
        .unwrap()
        .len();
    // run_sql is off for this tenant: nothing is created, list_tables included.
    let (st, v) = h
        .api(
            Method::POST,
            &p(&format!("/db-connections/{cid}/exploration-tools")),
            BOOT,
            json!({ "modes": ["list_tables", "run_sql"] }),
        )
        .await;
    refused_on(st, &v, "modes[1].kind.mode");
    let after = h
        .state
        .store
        .tenant(id)
        .list_tools(pid)
        .await
        .unwrap()
        .len();
    assert_eq!(after, before, "no tools may be created");
}

/// A param filled from the tenant ID: the agent can't see or set it, and each
/// tenant's query only reaches its own rows.
#[tokio::test]
async fn tenant_id_param_pins_queries_to_the_tenant() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let admin = std::env::var("MCP_FORGE_PG_ADMIN_URL").unwrap();
    let table = uniq("orders_");
    let mut db = <sqlx::PgConnection as sqlx::Connection>::connect(&admin)
        .await
        .unwrap();
    sqlx::raw_sql(&format!(
        "CREATE TABLE {table} (id int, customer_id int);
         INSERT INTO {table} VALUES (1, 42), (2, 42), (3, 7);"
    ))
    .execute(&mut db)
    .await
    .unwrap();

    let (t, id, pid, _) = tenant(&h).await;
    set_policy(
        &h,
        &t,
        json!({ "capabilities": { "db_connections": true } }),
    )
    .await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/DB"),
        json!({ "value": admin }),
    )
    .await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let conn = h
        .ok(
            Method::POST,
            &p("/db-connections"),
            json!({ "name": "db", "driver": "postgres", "dsn_ref": "sealed:DB", "access_mode": "read_only" }),
        )
        .await;
    let tool = h
        .ok(
            Method::POST,
            &p("/tools"),
            json!({
                "name": "my_orders", "description": "List this customer's orders",
                "kind": { "type": "sql", "connection_id": conn["id"],
                    "mode": { "type": "query",
                        "sql": format!("SELECT id FROM {table} WHERE customer_id = :cid ORDER BY id"),
                        "params": [{ "name": "cid", "schema": { "type": "integer" }, "source": "tenant_id" }] } }
            }),
        )
        .await;
    let tid: Uuid = tool["id"].as_str().unwrap().parse().unwrap();
    let stored = h.state.store.tenant(id).get_tool(pid, tid).await.unwrap();
    let ToolKind::Sql(spec) = &stored.kind else {
        panic!("not a SQL tool")
    };
    assert_eq!(spec.derive_input().schema["properties"], json!({}));

    // No tenant ID yet: a clear error, no query.
    let (st, v, _) = test_run(&h, &t, pid, tid).await;
    assert_eq!(st, 200, "{v}");
    assert!(v.to_string().contains("has none"), "{v}");

    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "external_ref": "42" }),
    )
    .await;
    let (_, v, _) = test_run(&h, &t, pid, tid).await;
    assert_eq!(v["request"]["params"], json!([42]), "{v}");
    assert_eq!(v["response"]["rows"], json!([[1], [2]]), "{v}");

    // An agent can't pass the ID itself.
    let path = format!("/operator/v1/tenants/{t}/api/projects/{pid}/tools/{tid}/test");
    let v: Value = h
        .http(BASE)
        .post(h.url(BASE, &path))
        .bearer_auth(BOOT)
        .json(&json!({ "arguments": { "cid": 7 } }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["error"]["kind"], "invalid_args", "{v}");

    sqlx::raw_sql(&format!("DROP TABLE {table}"))
        .execute(&mut db)
        .await
        .unwrap();
}

/// Rights taken from a tenant stop its saved tools on the next call, and
/// giving them back starts the tools again.
#[tokio::test]
async fn database_rights_apply_to_saved_tools() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let admin = std::env::var("MCP_FORGE_PG_ADMIN_URL").unwrap();
    let table = uniq("rights_");
    let mut db = <sqlx::PgConnection as sqlx::Connection>::connect(&admin)
        .await
        .unwrap();
    sqlx::raw_sql(&format!(
        "CREATE TABLE {table} (n int); INSERT INTO {table} VALUES (0);"
    ))
    .execute(&mut db)
    .await
    .unwrap();

    let (t, _, pid, _) = tenant(&h).await;
    let rights = |db: bool, write: bool, sql: bool| {
        json!({ "capabilities": {
            "db_connections": db, "curated_write": write, "run_sql": sql } })
    };
    set_policy(&h, &t, rights(true, true, true)).await;
    h.ok(
        Method::PUT,
        &format!("/tenants/{t}/secrets/DB"),
        json!({ "value": admin }),
    )
    .await;
    let p = |s: &str| format!("/tenants/{t}/api/projects/{pid}{s}");
    let conn = h
        .ok(
            Method::POST,
            &p("/db-connections"),
            json!({ "name": "db", "driver": "postgres", "dsn_ref": "sealed:DB", "access_mode": "curated_write" }),
        )
        .await;
    let mut ids = Vec::new();
    for (name, mode) in [
        (
            "read",
            json!({ "type": "query", "sql": format!("SELECT n FROM {table}") }),
        ),
        (
            "write",
            json!({ "type": "query", "sql": format!("UPDATE {table} SET n = n + 1 WHERE true") }),
        ),
        ("free", json!({ "type": "run_sql" })),
    ] {
        let tool = h
            .ok(
                Method::POST,
                &p("/tools"),
                json!({ "name": name, "description": "Work with the numbers",
                    "kind": { "type": "sql", "connection_id": conn["id"], "mode": mode } }),
            )
            .await;
        ids.push(tool["id"].as_str().unwrap().to_owned());
    }
    // What each tool answers: read, write, free.
    let answers = || async {
        let mut out = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let args = if i == 2 {
                json!({ "sql": format!("SELECT n FROM {table}") })
            } else {
                json!({})
            };
            let path = format!("/operator/v1/tenants/{t}/api/projects/{pid}/tools/{id}/test");
            let v: Value = h
                .http(BASE)
                .post(h.url(BASE, &path))
                .bearer_auth(BOOT)
                .json(&json!({ "arguments": args }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            out.push(v);
        }
        out
    };
    let ran = |v: &Value| v["error"].is_null();

    let a = answers().await;
    assert!(a.iter().all(ran), "{a:?}");

    // No free SQL; saved tools go on.
    set_policy(&h, &t, rights(true, true, false)).await;
    let a = answers().await;
    assert!(ran(&a[0]) && ran(&a[1]) && !ran(&a[2]), "{a:?}");
    assert!(a[2].to_string().contains("run_sql"), "{}", a[2]);

    // No writes; reads go on and nothing changes.
    set_policy(&h, &t, rights(true, false, true)).await;
    let a = answers().await;
    assert!(ran(&a[0]) && !ran(&a[1]) && ran(&a[2]), "{a:?}");
    assert_eq!(a[2]["response"]["rows"], json!([[2]]), "{}", a[2]);

    // No databases at all.
    set_policy(&h, &t, rights(false, true, true)).await;
    let a = answers().await;
    for v in &a {
        assert!(!ran(v), "{v}");
        assert!(v.to_string().contains("aren't enabled"), "{v}");
    }

    set_policy(&h, &t, rights(true, true, true)).await;
    let a = answers().await;
    assert!(a.iter().all(ran), "{a:?}");
    assert_eq!(a[2]["response"]["rows"], json!([[3]]), "{}", a[2]);

    sqlx::raw_sql(&format!("DROP TABLE {table}"))
        .execute(&mut db)
        .await
        .unwrap();
}
