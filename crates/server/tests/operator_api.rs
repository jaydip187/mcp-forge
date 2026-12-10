//! The operator API (`/operator/v1`): tenants, operator tokens, sealed
//! secrets, access keys and MCP endpoints.
#![cfg(feature = "hosted")]

use std::net::SocketAddr;

use forge_core::ToolInput;
use mcp_forge::hosted::{router, startup, HostedArgs, HostedState};
use reqwest::Method;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::ServiceExt;
use serde_json::{json, Value};
use uuid::Uuid;

const NAME: &str = env!("CARGO_CRATE_NAME");
const BASE: &str = "mcp.test";
const BOOT: &str = "bootstrap-token-for-tests-0123456789abcdef";

struct Harness {
    state: HostedState,
    addr: SocketAddr,
    _kek: tempfile::NamedTempFile,
}

impl Harness {
    async fn start() -> Option<Self> {
        forge_store::pg_test::store(NAME).await?;
        let kek = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(kek.path(), "7d".repeat(32)).unwrap();
        let args = HostedArgs {
            database_url: forge_store::pg_test::url_for(NAME, "forge_app"),
            operator_database_url: forge_store::pg_test::url_for(NAME, "forge_operator"),
            base_domain: Some(BASE.into()),
            kms: Some(format!("local:{}", kek.path().display())),
            public_scheme: "https".into(),
            bootstrap_token: Some(BOOT.into()),
            purge_grace_days: 30,
            ..Default::default()
        };
        let state = startup::prepare(&args).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Some(Self {
            state,
            addr,
            _kek: kek,
        })
    }

    fn http(&self, host: &str) -> reqwest::Client {
        reqwest::Client::builder()
            .resolve(host, self.addr)
            .build()
            .unwrap()
    }

    fn url(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.addr.port())
    }

    /// Calls the operator API on the base host.
    async fn api(&self, method: Method, path: &str, token: &str, body: Value) -> (u16, Value) {
        let mut req = self
            .http(BASE)
            .request(method, self.url(BASE, &format!("/operator/v1{path}")))
            .bearer_auth(token);
        if !body.is_null() {
            req = req.json(&body);
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, v) = self.api(method.clone(), path, BOOT, body).await;
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {v}"
        );
        v
    }

    /// A tenant with project `crm` holding one tool; returns its slug.
    async fn tenant(&self) -> String {
        let slug = format!("t{}", &Uuid::new_v4().simple().to_string()[..10]);
        let t = self
            .ok(
                Method::POST,
                "/tenants",
                json!({ "slug": slug, "name": "Acme" }),
            )
            .await;
        let id: forge_core::TenantId = serde_json::from_value(t["id"].clone()).unwrap();
        let ts = self.state.store.tenant(id);
        let p = ts
            .create_project(&forge_core::ProjectInput {
                name: "CRM".into(),
                slug: Some("crm".into()),
            })
            .await
            .unwrap();
        let input: ToolInput = serde_json::from_value(json!({
            "name": "ping", "description": "Ping",
            "kind": { "type": "http", "method": "GET", "base_url": "http://127.0.0.1:9", "path_template": "/" }
        }))
        .unwrap();
        ts.create_tool(p.id, &input).await.unwrap();
        slug
    }

    /// An access-key owner for tenant `slug`: a new user who may use every
    /// project.
    async fn owner(&self, slug: &str) -> Value {
        let t = self
            .state
            .store
            .operator()
            .tenant_by_slug(slug)
            .await
            .unwrap();
        let user = self
            .state
            .store
            .tenant(t.id)
            .add_user(
                &forge_store::NewTenantUser {
                    login: format!("key-owner-{}", Uuid::new_v4().simple()),
                    display_name: "Key owner".into(),
                    projects: None,
                },
                "test",
            )
            .await
            .unwrap();
        json!({ "user": user.id })
    }

    /// Lets tenant `slug` take access keys on its MCP endpoints, as
    /// tenants from before the method switches do (new tenants start with
    /// keys off).
    async fn allow_keys(&self, slug: &str) {
        let op = self.state.store.operator();
        let t = op.tenant_by_slug(slug).await.unwrap();
        let mut policy = t.policy.clone();
        policy.inbound.api_key = true;
        op.update_tenant(
            t.id,
            &forge_store::TenantPatch {
                policy: Some(policy),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        self.state
            .store
            .tenant(t.id)
            .set_inbound_choice(&forge_core::InboundChoice::all_on())
            .await
            .unwrap();
    }

    async fn mcp_status(&self, slug: &str, key: &str) -> (u16, String) {
        let host = format!("{slug}.{BASE}");
        let r = self
            .http(&host)
            .post(self.url(&host, "/mcp/crm"))
            .header("accept", "application/json, text/event-stream")
            .bearer_auth(key)
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "t", "version": "1" } }
            }))
            .send()
            .await
            .unwrap();
        let s = r.status().as_u16();
        (s, r.text().await.unwrap_or_default())
    }

    async fn connect(
        &self,
        slug: &str,
        key: &str,
    ) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
        let host = format!("{slug}.{BASE}");
        let config = StreamableHttpClientTransportConfig::with_uri(self.url(&host, "/mcp/crm"))
            .auth_header(key);
        ().serve(StreamableHttpClientTransport::with_client(
            self.http(&host),
            config,
        ))
        .await
        .unwrap()
    }
}

fn assert_error(v: &Value, code: &str) {
    assert_eq!(v["error"]["code"], code, "{v}");
    assert_eq!(
        v["error"]["type"],
        format!("https://mcp-forge.dev/errors/{code}"),
        "{v}"
    );
}

#[tokio::test]
async fn bootstrap_token_creates_scoped_token() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let (s, v) = h.api(Method::GET, "/tenants", "nope", Value::Null).await;
    assert_eq!(s, 401);
    assert_error(&v, "unauthorized");
    let t = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": format!("ro-{}", Uuid::new_v4().simple()), "scopes": ["tenants:read"] }),
        )
        .await;
    let token = t["token"].as_str().unwrap();
    assert!(token.starts_with("mcpop_"));
    assert_eq!(t["scopes"], json!(["tenants:read"]));
    assert_eq!(
        h.api(Method::GET, "/tenants", token, Value::Null).await.0,
        200
    );
    let (s, v) = h
        .api(
            Method::POST,
            "/tenants",
            token,
            json!({ "slug": "nope", "name": "x" }),
        )
        .await;
    assert_eq!(s, 403);
    assert_error(&v, "forbidden");
}

#[tokio::test]
async fn whoami_returns_name_and_scopes_without_secret() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let name = format!("who-{}", Uuid::new_v4().simple());
    let t = h
        .ok(
            Method::POST,
            "/tokens",
            json!({ "name": name, "scopes": ["tenants:read", "calls:read"] }),
        )
        .await;
    let token = t["token"].as_str().unwrap();
    let (s, v) = h.api(Method::GET, "/whoami", token, Value::Null).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["name"], name);
    assert_eq!(v["token_id"], t["id"]);
    assert_eq!(v["scopes"], json!(["calls:read", "tenants:read"]));
    assert!(!v.to_string().contains(token), "{v}");
    assert!(v.get("token").is_none(), "{v}");
    let (s, _) = h.api(Method::GET, "/whoami", "nope", Value::Null).await;
    assert_eq!(s, 401);
    let b = h.ok(Method::GET, "/whoami", Value::Null).await;
    assert_eq!(b["name"], "bootstrap");
    assert!(b["scopes"]
        .as_array()
        .unwrap()
        .contains(&json!("projects:write")));
}

#[tokio::test]
async fn projects_write_scope_can_be_granted() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let t = h
        .ok(
            Method::POST,
            "/tokens",
            json!({
                "name": format!("pw-{}", Uuid::new_v4().simple()),
                "scopes": ["projects:write"]
            }),
        )
        .await;
    assert_eq!(t["scopes"], json!(["projects:write"]));
    let token = t["token"].as_str().unwrap();
    let (s, v) = h.api(Method::GET, "/whoami", token, Value::Null).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["scopes"], json!(["projects:write"]));
}

#[tokio::test]
async fn tenant_lifecycle() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = format!("life{}", &Uuid::new_v4().simple().to_string()[..8]);
    let (s, t) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": slug, "name": "Life", "external_ref": "cus_9" }),
        )
        .await;
    assert_eq!(s, 201, "{t}");
    assert_eq!(t["status"], "active");
    let id = t["id"].as_str().unwrap().to_owned();
    let (s, v) = h
        .api(
            Method::POST,
            "/tenants",
            BOOT,
            json!({ "slug": slug, "name": "Again" }),
        )
        .await;
    assert_eq!(s, 409);
    assert_error(&v, "conflict");
    assert_eq!(
        h.ok(Method::GET, &format!("/tenants/{slug}"), Value::Null)
            .await["id"],
        id
    );
    assert_eq!(
        h.ok(Method::GET, &format!("/tenants/{id}"), Value::Null)
            .await["slug"],
        slug
    );
    // Limits: valid change, then an invalid one.
    let v = h
        .ok(
            Method::PATCH,
            &format!("/tenants/{slug}"),
            json!({ "policy": { "limits": { "requests_per_sec": 5, "burst": 10 } } }),
        )
        .await;
    assert_eq!(v["policy"]["limits"]["requests_per_sec"], 5);
    assert_eq!(v["policy"]["limits"]["max_timeout_ms"], 30000);
    let (s, v) = h
        .api(
            Method::PATCH,
            &format!("/tenants/{slug}"),
            BOOT,
            json!({ "policy": { "limits": { "burst": 0 } } }),
        )
        .await;
    assert_eq!(s, 422);
    assert_error(&v, "validation");
    // Paging.
    let page = h.ok(Method::GET, "/tenants?limit=1", Value::Null).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let next = page["next"].as_str().unwrap();
    let page2 = h
        .ok(
            Method::GET,
            &format!("/tenants?limit=1&after={next}"),
            Value::Null,
        )
        .await;
    assert_ne!(page2["items"][0]["slug"], page["items"][0]["slug"]);
    assert_eq!(
        h.api(Method::GET, "/tenants?limit=500", BOOT, Value::Null)
            .await
            .0,
        200
    );
    // Suspend, resume, delete, purge.
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/suspend"),
            Value::Null,
        )
        .await;
    assert_eq!(v["status"], "suspended");
    let v = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/resume"),
            Value::Null,
        )
        .await;
    assert_eq!(v["status"], "active");
    let (s, _) = h
        .api(
            Method::DELETE,
            &format!("/tenants/{slug}"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 202);
    h.state
        .store
        .operator()
        .purge_deleted(std::time::Duration::ZERO)
        .await
        .unwrap();
    let (s, v) = h
        .api(Method::GET, &format!("/tenants/{slug}"), BOOT, Value::Null)
        .await;
    assert_eq!(s, 404);
    assert_error(&v, "not_found");
}

#[tokio::test]
async fn suspend_blocks_live_key_and_session() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = h.tenant().await;
    h.allow_keys(&slug).await;
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/projects/crm/keys"),
            json!({ "name": "agent", "owner": h.owner(&slug).await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let c = h.connect(&slug, &key).await;
    assert_eq!(c.list_all_tools().await.unwrap().len(), 1);
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/suspend"),
        Value::Null,
    )
    .await;
    assert!(c.list_all_tools().await.is_err(), "live session must stop");
    let (s, body) = h.mcp_status(&slug, &key).await;
    assert_eq!(s, 403);
    assert!(body.contains("tenant_suspended"), "{body}");
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/resume"),
        Value::Null,
    )
    .await;
    let c = h.connect(&slug, &key).await;
    assert_eq!(c.list_all_tools().await.unwrap().len(), 1);
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn secrets_are_write_only() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = h.tenant().await;
    let path = format!("/tenants/{slug}/secrets/crm.token");
    let v = h
        .ok(
            Method::PUT,
            &path,
            json!({ "value": "very-secret-value-1" }),
        )
        .await;
    assert_eq!(
        (v["name"].as_str(), v["version"].as_i64()),
        (Some("crm.token"), Some(1))
    );
    let v = h
        .ok(
            Method::PUT,
            &path,
            json!({ "value": "very-secret-value-2" }),
        )
        .await;
    assert_eq!(v["version"], 2);
    let list = h
        .ok(
            Method::GET,
            &format!("/tenants/{slug}/secrets"),
            Value::Null,
        )
        .await;
    assert_eq!(list[0]["name"], "crm.token");
    assert_eq!(list[0]["version"], 2);
    assert!(!list.to_string().contains("very-secret-value"));
    for bad in ["has space", "x".repeat(65).as_str(), "semi;colon"] {
        let (s, _) = h
            .api(
                Method::PUT,
                &format!("/tenants/{slug}/secrets/{}", urlencode(bad)),
                BOOT,
                json!({ "value": "v" }),
            )
            .await;
        assert_eq!(s, 422, "{bad}");
    }
    let (s, _) = h
        .api(Method::PUT, &path, BOOT, json!({ "value": "" }))
        .await;
    assert_eq!(s, 422);
    let (s, _) = h
        .api(
            Method::PUT,
            &path,
            BOOT,
            json!({ "value": "x".repeat(16 * 1024 + 1) }),
        )
        .await;
    assert_eq!(s, 422);
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn keys_issue_and_revoke() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = h.tenant().await;
    h.allow_keys(&slug).await;
    let (s, k) = h
        .api(
            Method::POST,
            &format!("/tenants/{slug}/projects/crm/keys"),
            BOOT,
            json!({ "name": "agent", "owner": h.owner(&slug).await, "tools": ["ping"] }),
        )
        .await;
    assert_eq!(s, 201, "{k}");
    let key = k["key"].as_str().unwrap().to_owned();
    assert_eq!(h.mcp_status(&slug, &key).await.0, 200);
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{slug}/projects/crm/keys"),
            BOOT,
            json!({ "name": "agent", "owner": h.owner(&slug).await }),
        )
        .await;
    assert_eq!(s, 409);
    let (s, _) = h
        .api(
            Method::POST,
            &format!("/tenants/{slug}/projects/nope/keys"),
            BOOT,
            json!({ "name": "x" }),
        )
        .await;
    assert_eq!(s, 404);
    let id = k["id"].as_str().unwrap();
    let (s, _) = h
        .api(
            Method::DELETE,
            &format!("/tenants/{slug}/keys/{id}"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 204);
    assert_eq!(h.mcp_status(&slug, &key).await.0, 401);
    // Another tenant can't revoke it (it's gone anyway, and ids don't cross).
    let other = h.tenant().await;
    let (s, _) = h
        .api(
            Method::DELETE,
            &format!("/tenants/{other}/keys/{id}"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn operator_lists_keys_without_secrets() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = h.tenant().await;
    let owner = h.owner(&slug).await;
    let made = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/projects/crm/keys"),
            json!({ "name": "agent", "owner": owner, "expires_at": "2099-01-01T00:00:00Z" }),
        )
        .await;
    let secret = made["key"].as_str().unwrap().to_owned();
    let list = h
        .ok(
            Method::GET,
            &format!("/tenants/{slug}/projects/crm/keys"),
            Value::Null,
        )
        .await;
    let keys = list.as_array().unwrap();
    assert_eq!(keys.len(), 1, "{list}");
    let k = &keys[0];
    assert_eq!(k["id"], made["id"]);
    assert_eq!(k["name"], "agent");
    assert_eq!(k["owner"], owner);
    assert!(
        k["expires_at"].as_str().unwrap().starts_with("2099-01-01"),
        "{k}"
    );
    assert!(k.get("key").is_none(), "{k}");
    let text = list.to_string();
    assert!(!text.contains(&secret), "the secret leaked: {text}");
    assert!(!text.contains("hash"), "a hash field leaked: {text}");
    let hash = forge_store::key_hash(&secret);
    assert!(!text.contains(&hash), "the hash leaked: {text}");
    // Another tenant's project is not reachable through this tenant.
    let other = format!("t{}", &Uuid::new_v4().simple().to_string()[..10]);
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": other, "name": "Other" }),
    )
    .await;
    let (s, _) = h
        .api(
            Method::GET,
            &format!("/tenants/{other}/projects/crm/keys"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn operator_lists_users() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = h.tenant().await;
    let empty = h
        .ok(Method::GET, &format!("/tenants/{slug}/users"), Value::Null)
        .await;
    assert_eq!(empty, json!([]));
    let owner = h.owner(&slug).await;
    let list = h
        .ok(Method::GET, &format!("/tenants/{slug}/users"), Value::Null)
        .await;
    let users = list.as_array().unwrap();
    assert_eq!(users.len(), 1, "{list}");
    assert_eq!(users[0]["id"], owner["user"]);
    assert!(users[0]["login"]
        .as_str()
        .unwrap()
        .starts_with("key-owner-"));
    assert!(users[0]["projects"].is_null(), "{list}");
    assert!(users[0]["created_at"].is_string(), "{list}");
    // Users don't cross tenants.
    let other = h.tenant().await;
    let none = h
        .ok(Method::GET, &format!("/tenants/{other}/users"), Value::Null)
        .await;
    assert_eq!(none, json!([]));
}

#[tokio::test]
async fn mcp_endpoints_use_canonical_origin() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = h.tenant().await;
    let r = h
        .http(BASE)
        .get(h.url(BASE, &format!("/operator/v1/tenants/{slug}/mcp-endpoints")))
        .bearer_auth(BOOT)
        .header("x-forwarded-host", "evil.example")
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(
        v,
        json!([{ "project": "crm", "url": format!("https://{slug}.mcp.test/mcp/crm") }])
    );
}

#[tokio::test]
async fn calls_are_scoped_to_the_tenant() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let slug = h.tenant().await;
    let v = h
        .ok(
            Method::GET,
            &format!("/tenants/{slug}/calls?project=crm"),
            Value::Null,
        )
        .await;
    assert_eq!(v, json!([]));
    let (s, _) = h
        .api(
            Method::GET,
            &format!("/tenants/{slug}/calls?project=nope"),
            BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn openapi_document_lists_every_route() {
    let Some(h) = Harness::start().await else {
        return;
    };
    let doc = h.ok(Method::GET, "/openapi.json", Value::Null).await;
    let paths = doc["paths"].as_object().unwrap();
    for (method, path) in [
        ("post", "/operator/v1/tokens"),
        ("get", "/operator/v1/whoami"),
        ("post", "/operator/v1/tenants"),
        ("get", "/operator/v1/tenants"),
        ("get", "/operator/v1/tenants/{tenant}"),
        ("patch", "/operator/v1/tenants/{tenant}"),
        ("delete", "/operator/v1/tenants/{tenant}"),
        ("post", "/operator/v1/tenants/{tenant}/suspend"),
        ("post", "/operator/v1/tenants/{tenant}/resume"),
        ("put", "/operator/v1/tenants/{tenant}/secrets/{name}"),
        ("get", "/operator/v1/tenants/{tenant}/secrets"),
        (
            "post",
            "/operator/v1/tenants/{tenant}/projects/{project}/keys",
        ),
        ("delete", "/operator/v1/tenants/{tenant}/keys/{id}"),
        (
            "get",
            "/operator/v1/tenants/{tenant}/projects/{project}/keys",
        ),
        ("get", "/operator/v1/tenants/{tenant}/users"),
        ("get", "/operator/v1/tenants/{tenant}/mcp-endpoints"),
        ("get", "/operator/v1/tenants/{tenant}/calls"),
        ("post", "/operator/v1/tenants/{tenant}/projects"),
        (
            "patch",
            "/operator/v1/tenants/{tenant}/projects/{project}/tools/{tool}",
        ),
        ("post", "/operator/v1/templates"),
        ("get", "/operator/v1/templates/{template}/rollout"),
        ("get", "/operator/v1/tenants/{tenant}/members"),
        ("post", "/operator/v1/tenants/{tenant}/members"),
        ("patch", "/operator/v1/tenants/{tenant}/members/{id}"),
        ("delete", "/operator/v1/tenants/{tenant}/members/{id}"),
        (
            "post",
            "/operator/v1/tenants/{tenant}/members/{id}/reset-link",
        ),
        ("get", "/operator/v1/tenants/{tenant}/grants"),
        ("delete", "/operator/v1/tenants/{tenant}/grants/{id}"),
        ("post", "/operator/v1/tenants/{tenant}/embed-sessions"),
        ("get", "/operator/v1/audit"),
        ("get", "/operator/v1/tenants/{tenant}/projects"),
        ("delete", "/operator/v1/tenants/{tenant}/secrets/{name}"),
        ("get", "/operator/v1/templates"),
        ("get", "/operator/v1/templates/{template}"),
        ("post", "/operator/v1/templates/{template}/versions"),
        ("get", "/operator/v1/templates/{template}/versions"),
        (
            "get",
            "/operator/v1/templates/{template}/versions/{version}",
        ),
        (
            "delete",
            "/operator/v1/templates/{template}/versions/{version}",
        ),
        (
            "post",
            "/operator/v1/templates/{template}/versions/{version}/publish",
        ),
        (
            "post",
            "/operator/v1/tenants/{tenant}/projects/{project}/update",
        ),
        (
            "patch",
            "/operator/v1/tenants/{tenant}/projects/{project}/instance",
        ),
        (
            "get",
            "/operator/v1/tenants/{tenant}/projects/{project}/updates",
        ),
    ] {
        assert!(
            paths.get(path).and_then(|p| p.get(method)).is_some(),
            "{method} {path}"
        );
    }
}

fn bundle(upstream: &str, with_sqlite: bool) -> String {
    let mut b = json!({
        "version": 1,
        "auth_configs": [
            { "name": "api", "kind": { "type": "bearer" }, "secret_ref": "keyring:SHOP_TOKEN" }
        ],
        "tools": [{
            "name": "get_item", "description": "Fetch an item",
            "kind": { "type": "http", "method": "GET", "base_url": upstream, "path_template": "/items" },
            "auth": "api"
        }]
    });
    if with_sqlite {
        b["db_connections"] = json!([{ "name": "local", "driver": "sqlite", "dsn_ref": "env:DB" }]);
    }
    b.to_string()
}

#[tokio::test]
async fn bundle_policy_and_dry_run() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let Some(mut h) = Harness::start().await else {
        return;
    };
    // The upstream is a local mock: this test lets tools reach loopback.
    h.state.exec = forge_mcp::Executors::new(h.state.secrets.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    h.addr = listener.local_addr().unwrap();
    let app = router(h.state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let upstream = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/items"))
        .and(header("authorization", "Bearer tok-123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "items": [1, 2] })))
        .expect(1)
        .mount(&upstream)
        .await;
    let slug = h.tenant().await;
    let projects = format!("/tenants/{slug}/projects");
    let count = |h: &Harness, slug: String| {
        let store = h.state.store.clone();
        async move {
            let t = store.operator().tenant_by_slug(&slug).await.unwrap();
            store.tenant(t.id).list_projects().await.unwrap().len()
        }
    };
    // Rejected by policy: nothing written.
    let (s, v) = h
        .api(
            Method::POST,
            &projects,
            BOOT,
            json!({ "slug": "shop", "name": "Shop", "bundle": bundle(&upstream.uri(), true) }),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert_error(&v, "policy");
    assert_eq!(v["error"]["fields"][0]["path"], "db_connections[0].driver");
    assert_eq!(count(&h, slug.clone()).await, 1);
    // Dry run by default.
    let body = json!({ "slug": "shop", "name": "Shop", "bundle": bundle(&upstream.uri(), false) });
    let (s, v) = h.api(Method::POST, &projects, BOOT, body.clone()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["report"]["tools_created"], json!(["get_item"]));
    assert_eq!(v["policy"]["secrets_to_provide"], json!(["SHOP_TOKEN"]));
    assert_eq!(count(&h, slug.clone()).await, 1);
    // Committed.
    let (s, v) = h
        .api(
            Method::POST,
            &format!("{projects}?dry_run=false"),
            BOOT,
            body,
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["dry_run"], false);
    assert_eq!(v["policy"]["needs_setup"], json!(["get_item"]));
    assert_eq!(count(&h, slug.clone()).await, 2);
    let t = h
        .state
        .store
        .operator()
        .tenant_by_slug(&slug)
        .await
        .unwrap();
    let ts = h.state.store.tenant(t.id);
    let shop = ts.get_project_by_slug("shop").await.unwrap();
    let tool = ts.list_tools(shop.id).await.unwrap().remove(0);
    assert!(!tool.enabled);
    let auth = ts.list_auth_configs(shop.id).await.unwrap().remove(0);
    assert_eq!(auth.secret_ref.as_str(), "sealed:SHOP_TOKEN");
    // Set the secret, enable the tool, call it.
    h.ok(
        Method::PUT,
        &format!("/tenants/{slug}/secrets/SHOP_TOKEN"),
        json!({ "value": "tok-123" }),
    )
    .await;
    let mut input = tool.input();
    input.enabled = true;
    ts.update_tool(shop.id, tool.id, &input).await.unwrap();
    h.allow_keys(&slug).await;
    let key = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/projects/shop/keys"),
            json!({ "name": "agent", "owner": h.owner(&slug).await }),
        )
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let host = format!("{slug}.{BASE}");
    let config = StreamableHttpClientTransportConfig::with_uri(h.url(&host, "/mcp/shop"))
        .auth_header(key.as_str());
    let c = ()
        .serve(StreamableHttpClientTransport::with_client(
            h.http(&host),
            config,
        ))
        .await
        .unwrap();
    let r = c
        .call_tool(rmcp::model::CallToolRequestParams::new("get_item"))
        .await
        .unwrap();
    assert_ne!(r.is_error, Some(true), "{r:?}");
    c.cancel().await.unwrap();
}
