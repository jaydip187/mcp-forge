//! Each secret of a shared project is managed by the tenant or the operator,
//! and only that owner's value counts.
mod hosted_common;

use std::collections::BTreeMap;
use std::time::Duration;

use forge_core::{ProjectInput, SecretOwner, TenantId, ToolInput};
use forge_hosted::ownership::{SecretChoice, SecretPick};
use forge_store::TenantStore;
use hosted_common::browser::Browser;
use hosted_common::{Hosted, BASE, BOOT};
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

const SECRET: &str = "sk-very-secret";

/// The operator's secret routes of the share's project, at `path` under
/// them. No answer may hold a value.
async fn managing(
    h: &Hosted,
    s: &Share,
    method: Method,
    path: &str,
    token: &str,
    body: Value,
) -> (u16, Value) {
    let at = format!("/tenants/{}/projects/app/secrets{path}", s.slug);
    let (code, v) = h.api(method, &at, token, body).await;
    assert!(!v.to_string().contains(SECRET), "{v}");
    (code, v)
}

/// [`managing`] as the bootstrap operator, asserting success.
async fn managed(h: &Hosted, s: &Share, method: Method, path: &str, body: Value) -> Value {
    let (code, v) = managing(h, s, method.clone(), path, BOOT, body).await;
    assert!((200..300).contains(&code), "{method} {path}: {code} {v}");
    v
}

fn owned_by(owner: &str) -> Value {
    json!({"secrets":{"ORDERS_TOKEN":{"owner":owner}}})
}

/// Every route that changes or reads one name, with the body it takes.
fn per_name(name: &str) -> [(Method, String, Value); 3] {
    [
        (Method::PUT, format!("/{name}"), json!({"value":SECRET})),
        (Method::DELETE, format!("/{name}"), Value::Null),
        (Method::POST, format!("/{name}/restore"), Value::Null),
    ]
}

#[tokio::test]
async fn operator_manages_its_values() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    let v = managed(&h, &s, Method::PATCH, "", owned_by("operator")).await;
    assert_eq!(
        v,
        json!({"new_secret_owner":"tenant","secrets":[{
            "name":"ORDERS_TOKEN","owner":"operator","set":false,"used":true,
            "version":null,"set_at":null,"restorable_until":null,
        }]})
    );
    let set = json!({"value":SECRET});
    let v = managed(&h, &s, Method::PUT, "/ORDERS_TOKEN", set.clone()).await;
    assert_eq!(v, json!({"name":"ORDERS_TOKEN","version":1}));
    assert!(enabled(&s.ts, s.project, "list_orders").await);
    let v = managed(&h, &s, Method::GET, "", Value::Null).await;
    assert_eq!(v["secrets"][0]["set"], true, "{v}");
    assert_eq!(v["secrets"][0]["version"], 1, "{v}");
    // Nothing to go back to yet.
    let at = "/ORDERS_TOKEN/restore";
    let (code, v) = managing(&h, &s, Method::POST, at, BOOT, Value::Null).await;
    assert_eq!(code, 409, "{v}");

    let v = managed(&h, &s, Method::PUT, "/ORDERS_TOKEN", set).await;
    assert_eq!(v["version"], 2, "{v}");
    let v = managed(&h, &s, Method::POST, at, Value::Null).await;
    assert_eq!(v, json!({"name":"ORDERS_TOKEN","version":3}));
    let v = managed(&h, &s, Method::GET, "/ORDERS_TOKEN/versions", Value::Null).await;
    assert_eq!(v[0]["version"], 3, "{v}");
    assert_eq!(v[0]["status"], "active", "{v}");

    let v = managed(&h, &s, Method::DELETE, "/ORDERS_TOKEN", Value::Null).await;
    assert_eq!(v, Value::Null);
    assert!(!enabled(&s.ts, s.project, "list_orders").await);
    let v = managed(&h, &s, Method::GET, "", Value::Null).await;
    assert_eq!(v["secrets"][0]["set"], false, "{v}");
    assert_eq!(v["secrets"][0]["owner"], "operator", "{v}");

    // Not set, and a name the project doesn't know.
    let gone = per_name("ORDERS_TOKEN").into_iter().skip(1);
    for (method, path, body) in gone.chain(per_name("NOPE")) {
        let (code, v) = managing(&h, &s, method, &path, BOOT, body).await;
        assert_eq!(code, 404, "{path}: {v}");
    }
    for name in ["ORDERS_TOKEN", "NOPE"] {
        let path = format!("/{name}/versions");
        let (code, v) = managing(&h, &s, Method::GET, &path, BOOT, Value::Null).await;
        assert_eq!(code, 404, "{path}: {v}");
    }
}

#[tokio::test]
async fn tenant_owned_names_are_refused() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    tenant_secret(&h, &s.slug, "ORDERS_TOKEN").await;
    let theirs = format!("/tenants/{}/secrets/ORDERS_TOKEN", s.slug);
    for (method, path, body) in per_name("ORDERS_TOKEN") {
        let (code, v) = managing(&h, &s, method, &path, BOOT, body).await;
        assert_eq!(code, 409, "{path}: {v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains(&theirs), "{path}: {v}");
    }
    assert!(s.ts.active_secret("ORDERS_TOKEN").await.unwrap().is_some());
}

#[tokio::test]
async fn patch_leaves_out_what_isnt_sent() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    let body = json!({"new_secret_owner":"operator"});
    let v = managed(&h, &s, Method::PATCH, "", body).await;
    assert_eq!(v["secrets"][0]["owner"], "tenant", "{v}");

    let v = managed(&h, &s, Method::PATCH, "", owned_by("operator")).await;
    assert_eq!(v["new_secret_owner"], "operator", "{v}");
    assert_eq!(v["secrets"][0]["owner"], "operator", "{v}");

    let body = json!({"secrets":{
        "ORDERS_TOKEN":{"owner":"tenant"},"NOPE":{"owner":"operator"}}});
    let (code, v) = managing(&h, &s, Method::PATCH, "", BOOT, body).await;
    assert_eq!(code, 422, "{v}");
    assert_eq!(v["error"]["fields"][0]["field"], "secrets.NOPE", "{v}");
    let v = managed(&h, &s, Method::GET, "", Value::Null).await;
    assert_eq!(v["secrets"][0]["owner"], "operator", "nothing saved: {v}");
}

#[tokio::test]
async fn patch_without_a_change_is_refused() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    for body in [json!({}), json!({"new_owner":"operator"})] {
        let (code, v) = managing(&h, &s, Method::PATCH, "", BOOT, body).await;
        assert_eq!(code, 422, "{v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains("new_secret_owner"), "{v}");
    }
    let at = format!("/audit?tenant={}", s.slug);
    let audit = h.ok(Method::GET, &at, Value::Null).await;
    assert!(
        !audit.to_string().contains("project.secret_owners"),
        "{audit}"
    );
}

#[tokio::test]
async fn managing_needs_scopes() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    let made = h
        .ok(
            Method::POST,
            "/tokens",
            json!({"name":uniq("read"),"scopes":["tenants:read"]}),
        )
        .await;
    let read = made["token"].as_str().unwrap();
    let (code, v) = managing(&h, &s, Method::GET, "", read, Value::Null).await;
    assert_eq!(code, 200, "{v}");
    let at = "/ORDERS_TOKEN/versions";
    let (code, v) = managing(&h, &s, Method::GET, at, read, Value::Null).await;
    assert_eq!(code, 404, "allowed, and not set: {v}");
    let patch = (Method::PATCH, String::new(), owned_by("operator"));
    for (method, path, body) in per_name("ORDERS_TOKEN").into_iter().chain([patch]) {
        let (code, v) = managing(&h, &s, method, &path, read, body).await;
        assert_eq!(code, 403, "{path}: {v}");
    }
}

#[tokio::test]
async fn tenant_route_ignores_operator_values() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    managed(&h, &s, Method::PATCH, "", owned_by("operator")).await;
    let body = json!({"value":SECRET});
    managed(&h, &s, Method::PUT, "/ORDERS_TOKEN", body).await;

    let secrets = format!("/tenants/{}/secrets", s.slug);
    let v = h.ok(Method::GET, &secrets, Value::Null).await;
    assert_eq!(v, json!([]));
    let at = format!("{secrets}/ORDERS_TOKEN");
    let (code, v) = h.api(Method::DELETE, &at, BOOT, Value::Null).await;
    assert_eq!(code, 404, "{v}");
    // The tenant's own secret of that name isn't what the project uses.
    tenant_secret(&h, &s.slug, "ORDERS_TOKEN").await;
    let v = h.ok(Method::GET, &secrets, Value::Null).await;
    assert_eq!(v[0]["used_by"], json!([]), "{v}");
}

/// The status and raw text of a body sent as it is, signed in by `headers`.
async fn send_raw(
    h: &Hosted,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut req = h.http(BASE).request(method, h.url(BASE, path));
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let r = req
        .header("content-type", "application/json")
        .body(body.to_owned())
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

/// A portal admin's session cookie and CSRF token.
async fn portal_admin(h: &Hosted, slug: &str) -> (String, String) {
    let person = json!({"subject":uniq("sub"),"email":"ann@acme.test","role":"admin"});
    let at = format!("/tenants/{slug}/embed-sessions");
    let link = h.ok(Method::POST, &at, person).await;
    let b = Browser::new(h);
    b.follow(link["url"].as_str().unwrap()).await;
    let site = format!("{BASE}/t/{slug}");
    let at = format!("https://{site}/portal/api/session");
    let (code, session) = b.api(Method::GET, &at, None, None).await;
    assert_eq!(code, 200, "{session}");
    let cookie = b.cookie(&site, "forge_session").unwrap();
    let csrf = session["csrf"].as_str().unwrap().to_owned();
    (format!("forge_session={cookie}"), csrf)
}

#[tokio::test]
async fn values_never_appear() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    let s = share(&h, source).await;
    let body = json!({
        "secrets":{"ORDERS_TOKEN":{"owner":"operator","value":SECRET}},
        "new_secret_owner":"operator",
    });
    managed(&h, &s, Method::PATCH, "", body).await;
    managed(&h, &s, Method::GET, "", Value::Null).await;
    let body = json!({"value":SECRET});
    managed(&h, &s, Method::PUT, "/ORDERS_TOKEN", body).await;
    managed(&h, &s, Method::POST, "/ORDERS_TOKEN/restore", Value::Null).await;
    managed(&h, &s, Method::GET, "/ORDERS_TOKEN/versions", Value::Null).await;
    managed(&h, &s, Method::DELETE, "/ORDERS_TOKEN", Value::Null).await;

    // A body of the wrong shape is refused without being repeated.
    let tenant = format!("/operator/v1/tenants/{}", s.slug);
    let bearer = format!("Bearer {BOOT}");
    let operator = vec![("authorization", bearer.as_str())];
    let (cookie, csrf) = portal_admin(&h, &s.slug).await;
    let admin = vec![("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
    for (path, headers) in [
        (
            format!("{tenant}/projects/app/secrets/ORDERS_TOKEN"),
            &operator,
        ),
        (format!("{tenant}/secrets/ORDERS_TOKEN"), &operator),
        (
            format!("/t/{}/portal/api/secrets/ORDERS_TOKEN", s.slug),
            &admin,
        ),
    ] {
        for body in [r#"{"value":918273645}"#, "918273645", r#""sk-very-secret""#] {
            let (code, text) = send_raw(&h, Method::PUT, &path, headers, body).await;
            assert_eq!(code, 422, "{path} {body}: {text}");
            assert!(!text.contains("918273645"), "{path}: {text}");
            assert!(!text.contains(SECRET), "{path}: {text}");
        }
    }

    let at = format!("/audit?tenant={}", s.slug);
    let audit = h.ok(Method::GET, &at, Value::Null).await;
    assert!(!audit.to_string().contains(SECRET), "{audit}");
    let entries = audit.as_array().or(audit["items"].as_array()).unwrap();
    let entry = |action: &str| {
        let e = entries.iter().find(|e| e["action"] == action);
        e.unwrap_or_else(|| panic!("no {action}: {audit}")).clone()
    };
    let owners = entry("project.secret_owners");
    assert_eq!(owners["target"], "app", "{owners}");
    assert_eq!(
        owners["details"]["secrets"],
        json!({"ORDERS_TOKEN":"operator"})
    );
    assert_eq!(owners["details"]["new_secret_owner"], "operator");
    assert_eq!(owners["details"]["values_set"], json!(["ORDERS_TOKEN"]));
    for action in [
        "project.secret_set",
        "project.secret_restored",
        "project.secret_deleted",
    ] {
        let e = entry(action);
        assert_eq!(e["target"], "app", "{e}");
        assert_eq!(e["details"]["name"], "ORDERS_TOKEN", "{e}");
    }
}
