//! Phase 6b: tenant admins build their own MCP servers from the portal,
//! within the operator's policy, and never touch template-backed ones.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::{call, Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEMPLATE: &str = r#"version: 2
variables:
  api: { type: url, description: "API root" }
tools:
- name: list_items
  key: list
  description: List items
  kind: { type: http, method: GET, base_url: "{{var.api}}", path_template: /items }
"#;

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

struct World {
    h: Hosted,
    t: String,
    up: MockServer,
}

/// A tenant whose egress is limited to 127.0.0.1, with `caps`.
async fn world(caps: Value) -> Option<World> {
    let h = Hosted::start(env!("CARGO_CRATE_NAME"), true).await?;
    let up = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/ping"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "pong": true })))
        .mount(&up)
        .await;
    let t = uniq("t");
    h.ok(Method::POST, "/tenants", json!({ "slug": t, "name": t }))
        .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{t}"),
        json!({ "policy": {
            "capabilities": caps,
            "egress": { "mode": "allowlist", "hosts": ["127.0.0.1"] }
        } }),
    )
    .await;
    Some(World { h, t, up })
}

impl World {
    fn api(&self, p: &str) -> String {
        format!("https://{}.{BASE}/portal/api{p}", self.t)
    }

    async fn person(&self, role: &str) -> (Browser, String) {
        let sub = uniq("sub");
        let link = self
            .h
            .ok(
                Method::POST,
                &format!("/tenants/{}/embed-sessions", self.t),
                json!({ "subject": sub, "email": format!("{sub}@acme.test"), "role": role }),
            )
            .await;
        let b = Browser::new(&self.h, &[&self.t]);
        assert!(b.follow(link["url"].as_str().unwrap()).await.status < 400);
        let (s, session) = b.api(Method::GET, &self.api("/session"), None, None).await;
        assert_eq!(s, 200);
        (b, session["csrf"].as_str().unwrap().to_owned())
    }

    fn http_bundle(&self, base: &str) -> String {
        json!({
            "version": 1,
            "tools": [{
                "name": "ping", "description": "Ping",
                "kind": { "type": "http", "method": "GET", "base_url": base, "path_template": "/ping" }
            }]
        })
        .to_string()
    }
}

#[tokio::test]
async fn admin_creates_project_and_imports_within_policy() {
    let Some(w) = world(json!({ "http_tools": true })).await else {
        return;
    };
    let (b, csrf) = w.person("admin").await;
    let (_, session) = b.api(Method::GET, &w.api("/session"), None, None).await;
    assert_eq!(
        session["self_service"],
        json!({ "http_tools": true, "db_connections": false })
    );

    let (s, v) = b
        .api(
            Method::POST,
            &w.api("/projects"),
            Some(json!({ "slug": "mine", "name": "Mine" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["slug"], "mine");
    let (s, _) = b
        .api(
            Method::POST,
            &w.api("/projects"),
            Some(json!({ "slug": "mine", "name": "Again" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 409);

    let body = json!({ "bundle": w.http_bundle(&w.up.uri()) });
    // A dry run by default: nothing written.
    let (s, v) = b
        .api(
            Method::POST,
            &w.api("/projects/mine/import"),
            Some(body.clone()),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["dry_run"], true);
    let (_, p) = b
        .api(Method::GET, &w.api("/projects/mine"), None, None)
        .await;
    assert_eq!(p["tools"].as_array().map(Vec::len), Some(0), "{p}");
    let (s, v) = b
        .api(
            Method::POST,
            &w.api("/projects/mine/import?dry_run=false"),
            Some(body),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let (_, p) = b
        .api(Method::GET, &w.api("/projects/mine"), None, None)
        .await;
    assert_eq!(p["tools"][0]["name"], "ping", "{p}");
    // As with operator imports, the bundle says whether a tool is on.
    assert_eq!(p["tools"][0]["enabled"], true);

    let (s, _) = b
        .api(
            Method::PATCH,
            &w.api("/projects/mine/tools/ping"),
            Some(json!({ "enabled": true })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200);
    w.h.allow_keys(&w.t).await;
    let key =
        w.h.ok(
            Method::POST,
            &format!("/tenants/{}/projects/mine/keys", w.t),
            json!({ "name": "agent", "owner": w.h.owner(&w.t).await }),
        )
        .await["key"]
            .as_str()
            .unwrap()
            .to_owned();
    let c = w.h.connect(&w.t, "mine", &key).await;
    let (is_error, text) = call(&c, "ping").await;
    c.cancel().await.unwrap();
    assert!(!is_error, "{text}");

    let (s, _) = b
        .api(Method::DELETE, &w.api("/projects/mine"), None, Some(&csrf))
        .await;
    assert_eq!(s, 204);
    let (s, _) = b
        .api(Method::GET, &w.api("/projects/mine"), None, None)
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn self_service_obeys_policy() {
    let Some(w) = world(json!({ "http_tools": true, "db_connections": true })).await else {
        return;
    };
    let (b, csrf) = w.person("admin").await;
    let (s, _) = b
        .api(
            Method::POST,
            &w.api("/projects"),
            Some(json!({ "slug": "mine", "name": "Mine" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201);
    let import = |bundle: String| {
        let b = &b;
        let csrf = &csrf;
        let url = w.api("/projects/mine/import?dry_run=false");
        async move {
            b.api(
                Method::POST,
                &url,
                Some(json!({ "bundle": bundle })),
                Some(csrf),
            )
            .await
        }
    };
    // A host outside the allowlist.
    let (s, v) = import(w.http_bundle("https://evil.example")).await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("allowlist"), "{v}");
    // SQLite is never allowed to tenants.
    let sqlite = json!({
        "version": 1,
        "db_connections": [{ "name": "local", "driver": "sqlite", "url": "sqlite::memory:" }]
    })
    .to_string();
    let (s, v) = import(sqlite).await;
    assert_eq!(s, 422, "{v}");
    let (_, p) = b
        .api(Method::GET, &w.api("/projects/mine"), None, None)
        .await;
    assert_eq!(
        p["tools"].as_array().map(Vec::len),
        Some(0),
        "nothing written"
    );
    // CSRF and role still apply.
    let (s, _) = b
        .api(
            Method::POST,
            &w.api("/projects"),
            Some(json!({ "slug": "nocsrf", "name": "X" })),
            None,
        )
        .await;
    assert_eq!(s, 403);
    let (m, mcsrf) = w.person("member").await;
    let (s, _) = m
        .api(
            Method::POST,
            &w.api("/projects"),
            Some(json!({ "slug": "theirs", "name": "X" })),
            Some(&mcsrf),
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = m
        .api(Method::DELETE, &w.api("/projects/mine"), None, Some(&mcsrf))
        .await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn needs_capability() {
    let Some(w) = world(json!({})).await else {
        return;
    };
    let (b, csrf) = w.person("admin").await;
    let (_, session) = b.api(Method::GET, &w.api("/session"), None, None).await;
    assert_eq!(
        session["self_service"],
        json!({ "http_tools": false, "db_connections": false })
    );
    let (s, _) = b
        .api(
            Method::POST,
            &w.api("/projects"),
            Some(json!({ "slug": "mine", "name": "Mine" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 403);

    // Connections only: a project is fine, HTTP tools are not.
    w.h.ok(
        Method::PATCH,
        &format!("/tenants/{}", w.t),
        json!({ "policy": { "capabilities": { "db_connections": true } } }),
    )
    .await;
    let (s, _) = b
        .api(
            Method::POST,
            &w.api("/projects"),
            Some(json!({ "slug": "mine", "name": "Mine" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201);
    let (s, v) = b
        .api(
            Method::POST,
            &w.api("/projects/mine/import?dry_run=false"),
            Some(json!({ "bundle": w.http_bundle(&w.up.uri()) })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("http_tools"), "{v}");
}

#[tokio::test]
async fn template_projects_are_curated() {
    let Some(w) = world(json!({ "http_tools": true })).await else {
        return;
    };
    let tpl = uniq("tpl");
    w.h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": tpl, "name": "CRM" }),
    )
    .await;
    w.h.ok(
        Method::POST,
        &format!("/templates/{tpl}/versions"),
        json!({ "document": TEMPLATE }),
    )
    .await;
    w.h.ok(
        Method::POST,
        &format!("/templates/{tpl}/versions/1/publish"),
        Value::Null,
    )
    .await;
    w.h.ok(
        Method::POST,
        &format!("/tenants/{}/projects?dry_run=false", w.t),
        json!({ "slug": "crm", "name": "CRM", "template": tpl,
                "variables": { "api": "http://127.0.0.1:1" } }),
    )
    .await;
    let (b, csrf) = w.person("admin").await;
    let (s, v) = b
        .api(
            Method::POST,
            &w.api("/projects/crm/import?dry_run=false"),
            Some(json!({ "bundle": w.http_bundle(&w.up.uri()) })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 409, "{v}");
    let (s, _) = b
        .api(Method::DELETE, &w.api("/projects/crm"), None, Some(&csrf))
        .await;
    assert_eq!(s, 409);
    let (s, _) = b
        .api(Method::GET, &w.api("/projects/crm"), None, None)
        .await;
    assert_eq!(s, 200, "still there");
    let (s, _) = b
        .api(
            Method::POST,
            &w.api("/projects/nope/import"),
            Some(json!({ "bundle": "version: 1" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 404);
}
