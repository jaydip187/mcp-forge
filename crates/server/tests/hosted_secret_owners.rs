//! Each secret of a shared project is managed by the tenant or the operator,
//! and only that owner's value counts.
mod hosted_common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use forge_core::{ProjectInput, SecretOwner, TenantId, ToolInput, WAITING_ON_PROVIDER};
use forge_hosted::dek::DekCache;
use forge_hosted::keys::KeyProvider;
use forge_hosted::ownership::{SecretChoice, SecretPick};
use forge_hosted::secrets::SealedSecretResolver;
use forge_hosted::BoxFuture;
use forge_store::TenantStore;
use hosted_common::browser::Browser;
use hosted_common::{Hosted, BASE, BOOT};
use mcp_forge::hosted::home::ensure_home;
use mcp_forge::hosted::templates::rollout;
use reqwest::Method;
use serde_json::{json, Value};
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;
use zeroize::Zeroizing;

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
    share_at(h, source, 1).await
}

async fn share_at(h: &Hosted, source: Uuid, version: i64) -> Share {
    let slug = uniq("t");
    h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
        .await;
    policy(h, &slug, "example.com").await;
    let made = h
        .ok(
            Method::POST,
            &format!("/tenants/{slug}/assignments"),
            json!({"source_id":source,"version":version,"name":"app","slug":"app"}),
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
        json!({"new_secret_owner":"tenant","tenant_changed":false,"secrets":[{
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

/// The four ways to share a project.
const WAYS: [&str; 4] = ["linked", "template", "bundle", "copy"];

/// A bundle with one tool per `(tool, secret reference)`, each behind an auth
/// config named after the tool, and `ping`.
fn bundle(tools: &[(&str, &str)]) -> String {
    let auths = tools.iter().map(|(name, secret)| {
        json!({"name":name,"kind":{"type":"bearer"},"secret_ref":format!("sealed:{secret}")})
    });
    let calls = tools.iter().map(|(name, _)| {
        let mut call = serde_json::to_value(tool(name)).unwrap();
        call["auth"] = json!(name);
        call
    });
    let ping = serde_json::to_value(tool("ping")).unwrap();
    json!({
        "version": 1,
        "auth_configs": auths.collect::<Vec<_>>(),
        "tools": calls.chain([ping]).collect::<Vec<_>>(),
    })
    .to_string()
}

/// One project, ready to be shared in each way: `query` needs `DB_URL` and
/// `contacts` needs `CRM_API_KEY`.
struct Shareable {
    home: String,
    slug: String,
    source: Uuid,
    template: String,
    bundle: String,
}

/// The tests share the home tenant: only one sets its secrets.
static SEED: Mutex<()> = Mutex::const_new(());

async fn shareable(h: &Hosted) -> Shareable {
    let home = h.state.cfg.default_tenant.clone().unwrap();
    let (slug, template) = (uniq("p"), uniq("tpl"));
    let bundle = bundle(&[("query", "DB_URL"), ("contacts", "CRM_API_KEY")]);
    // Set at home, so the tools are on there and in every release.
    let seeding = SEED.lock().await;
    for name in ["DB_URL", "CRM_API_KEY"] {
        let store = home_store(h).await;
        if store.active_secret(name).await.unwrap().is_none() {
            tenant_secret(h, &home, name).await;
        }
    }
    drop(seeding);
    let made = h
        .ok(
            Method::POST,
            &format!("/tenants/{home}/projects?dry_run=false"),
            json!({"slug":slug,"name":slug,"bundle":bundle}),
        )
        .await;
    let source = made["project"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(publish(h, source).await, 1);
    h.ok(
        Method::POST,
        &format!("/tenants/{home}/projects/{slug}/template"),
        json!({"template":template}),
    )
    .await;
    Shareable {
        home,
        slug,
        source,
        template,
        bundle,
    }
}

impl Shareable {
    /// Where `way` posts to, and its body without the owner fields, for
    /// project `app` of `tenant`.
    fn request(&self, way: &str, tenant: &str) -> (String, Value) {
        let projects = format!("/tenants/{tenant}/projects?dry_run=false");
        match way {
            "linked" => (
                format!("/tenants/{tenant}/assignments"),
                json!({"source_id":self.source,"version":1,"name":"app","slug":"app"}),
            ),
            "template" => (
                projects,
                json!({"slug":"app","name":"app","template":self.template}),
            ),
            "bundle" => (
                projects,
                json!({"slug":"app","name":"app","bundle":self.bundle}),
            ),
            "copy" => (
                format!("/tenants/{}/projects/{}/copy", self.home, self.slug),
                json!({"tenant":tenant,"slug":"app"}),
            ),
            _ => unreachable!("{way}"),
        }
    }

    /// Shares with the owner fields `choice`. No answer may hold a value.
    async fn share(
        &self,
        h: &Hosted,
        way: &str,
        tenant: &str,
        token: &str,
        choice: Value,
    ) -> (u16, Value) {
        let (path, body) = self.request(way, tenant);
        let (code, v) = h
            .api(Method::POST, &path, token, merged(body, choice))
            .await;
        assert!(!v.to_string().contains(SECRET), "{way}: {v}");
        (code, v)
    }
}

/// `body` with the fields of `more`.
fn merged(mut body: Value, more: Value) -> Value {
    let Value::Object(more) = more else {
        unreachable!("{more}")
    };
    body.as_object_mut().unwrap().extend(more);
    body
}

async fn new_tenant(h: &Hosted) -> (String, TenantStore) {
    let slug = uniq("t");
    h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
        .await;
    policy(h, &slug, "example.com").await;
    let ts = h.tenant_store(&slug).await;
    (slug, ts)
}

/// `DB_URL` managed and set by the operator, `CRM_API_KEY` by the tenant.
fn mixed() -> Value {
    json!({"secrets":{
        "DB_URL":{"owner":"operator","value":SECRET},
        "CRM_API_KEY":{"owner":"tenant"},
    }})
}

/// The secrets of project `app`: `new_secret_owner`, and `(owner, set)` by
/// name.
async fn owners(h: &Hosted, tenant: &str) -> (String, BTreeMap<String, (String, bool)>) {
    let at = format!("/tenants/{tenant}/projects/app/secrets");
    let v = h.ok(Method::GET, &at, Value::Null).await;
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let secrets = v["secrets"].as_array().unwrap().iter();
    let secrets = secrets.map(|s| {
        let state = (text(&s["owner"]), s["set"] == true);
        (text(&s["name"]), state)
    });
    (text(&v["new_secret_owner"]), secrets.collect())
}

fn state(owner: &str, set: bool) -> (String, bool) {
    (owner.to_owned(), set)
}

/// What the audit log has of owner choices for the tenant, newest first.
async fn owner_audits(h: &Hosted, tenant: &str) -> Vec<Value> {
    let at = format!("/audit?tenant={tenant}");
    let v = h.ok(Method::GET, &at, Value::Null).await;
    assert!(!v.to_string().contains(SECRET), "{v}");
    let entries = v.as_array().or(v["items"].as_array()).unwrap().iter();
    entries
        .filter(|e| e["action"] == "project.secret_owners")
        .cloned()
        .collect()
}

/// No project of the tenant, and no owner or operator value of one.
async fn assert_nothing_left(h: &Hosted, ts: &TenantStore, what: &str) {
    assert!(ts.list_projects().await.unwrap().is_empty(), "{what}");
    for table in ["project_secret_owners", "operator_secrets"] {
        let sql = format!("SELECT count(*) FROM {table} WHERE tenant_id = $1");
        let rows: i64 = sqlx::query_scalar(&sql)
            .bind(ts.tenant().0.to_string())
            .fetch_one(forge_store::pg_test::operator_pool(&h.state.store))
            .await
            .unwrap();
        assert_eq!(rows, 0, "{what}: {table}");
    }
}

#[tokio::test]
async fn share_with_owners_all_four_ways() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in WAYS {
        let (tenant, ts) = new_tenant(&h).await;
        let (code, v) = src.share(&h, way, &tenant, BOOT, mixed()).await;
        assert_eq!(code, 201, "{way}: {v}");
        let project = ts.get_project_by_slug("app").await.unwrap().id;
        assert!(enabled(&ts, project, "query").await, "{way}");
        assert!(!enabled(&ts, project, "contacts").await, "{way}");
        assert!(enabled(&ts, project, "ping").await, "{way}");
        let (new, secrets) = owners(&h, &tenant).await;
        assert_eq!(new, "operator", "{way}");
        assert_eq!(secrets["DB_URL"], state("operator", true), "{way}");
        assert_eq!(secrets["CRM_API_KEY"], state("tenant", false), "{way}");
        if way != "linked" {
            assert_eq!(v["policy"]["needs_setup"], json!(["contacts"]), "{way}");
        }

        let audits = owner_audits(&h, &tenant).await;
        assert_eq!(audits.len(), 1, "{way}: {audits:?}");
        assert_eq!(audits[0]["target"], "app", "{way}");
        let details = &audits[0]["details"];
        assert_eq!(
            details["secrets"],
            json!({"DB_URL":"operator","CRM_API_KEY":"tenant"}),
            "{way}"
        );
        assert_eq!(details["new_secret_owner"], "operator", "{way}");
        assert_eq!(details["values_set"], json!(["DB_URL"]), "{way}");
    }
}

#[tokio::test]
async fn share_without_owners_is_unchanged() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in WAYS {
        let (tenant, ts) = new_tenant(&h).await;
        tenant_secret(&h, &tenant, "DB_URL").await;
        let (code, v) = src.share(&h, way, &tenant, BOOT, json!({})).await;
        assert_eq!(code, 201, "{way}: {v}");
        let mut fields: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        fields.sort();
        let before: &[&str] = match way {
            "linked" => &["project_id", "secret_names", "status", "version"],
            "template" => &["dry_run", "instance", "policy", "project", "report"],
            "bundle" => &["dry_run", "policy", "project", "report"],
            _ => &["policy", "project", "secrets"],
        };
        assert_eq!(fields, before, "{way}");
        let project = ts.get_project_by_slug("app").await.unwrap().id;
        let stored = ts.secret_owners(project).await.unwrap();
        assert_eq!(stored.new, SecretOwner::Tenant, "{way}");
        assert!(stored.named.is_empty(), "{way}");
        assert!(enabled(&ts, project, "query").await, "{way}");
        assert!(!enabled(&ts, project, "contacts").await, "{way}");
        assert!(owner_audits(&h, &tenant).await.is_empty(), "{way}");
    }
}

#[tokio::test]
async fn left_out_names_go_to_the_operator() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in WAYS {
        let (tenant, ts) = new_tenant(&h).await;
        // The tenant's own secrets of these names must not count.
        tenant_secret(&h, &tenant, "DB_URL").await;
        tenant_secret(&h, &tenant, "CRM_API_KEY").await;
        let choice = json!({"secrets":{}});
        let (code, v) = src.share(&h, way, &tenant, BOOT, choice).await;
        assert_eq!(code, 201, "{way}: {v}");
        let (new, secrets) = owners(&h, &tenant).await;
        assert_eq!(new, "operator", "{way}");
        for name in ["DB_URL", "CRM_API_KEY"] {
            assert_eq!(secrets[name], state("operator", false), "{way}");
        }
        let project = ts.get_project_by_slug("app").await.unwrap().id;
        assert!(!enabled(&ts, project, "query").await, "{way}");
        assert!(!enabled(&ts, project, "contacts").await, "{way}");
    }
}

#[tokio::test]
async fn value_needs_secrets_write() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in WAYS {
        let scopes = match way {
            "linked" => json!(["tenants:read", "projects:write"]),
            "template" => json!(["tenants:write", "templates:read"]),
            "bundle" => json!(["tenants:write"]),
            _ => json!(["projects:write"]),
        };
        let made = json!({"name":uniq("share"),"scopes":scopes});
        let made = h.ok(Method::POST, "/tokens", made).await;
        let token = made["token"].as_str().unwrap();
        let (tenant, ts) = new_tenant(&h).await;
        let (code, v) = src.share(&h, way, &tenant, token, mixed()).await;
        assert_eq!(code, 403, "{way}: {v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains("secrets:write"), "{way}: {v}");
        assert_nothing_left(&h, &ts, way).await;

        let choice = json!({"secrets":{"DB_URL":{"owner":"operator"}}});
        let (code, v) = src.share(&h, way, &tenant, token, choice).await;
        assert_eq!(code, 201, "{way}: {v}");
    }
}

#[tokio::test]
async fn unknown_name_is_refused() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in WAYS {
        let (tenant, ts) = new_tenant(&h).await;
        let choice = json!({"secrets":{"NOPE":{"owner":"operator","value":SECRET}}});
        let (code, v) = src.share(&h, way, &tenant, BOOT, choice).await;
        assert_eq!(code, 422, "{way}: {v}");
        assert_eq!(v["error"]["fields"][0]["field"], "secrets.NOPE", "{way}");
        assert_nothing_left(&h, &ts, way).await;
        assert!(owner_audits(&h, &tenant).await.is_empty(), "{way}");
    }
}

#[tokio::test]
async fn refused_share_leaves_nothing() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in WAYS {
        let (tenant, ts) = new_tenant(&h).await;
        policy(&h, &tenant, "elsewhere.example").await;
        let (code, v) = src.share(&h, way, &tenant, BOOT, mixed()).await;
        assert_eq!(code, 422, "{way}: {v}");
        assert_eq!(v["error"]["code"], "policy", "{way}: {v}");
        assert_nothing_left(&h, &ts, way).await;
        assert!(owner_audits(&h, &tenant).await.is_empty(), "{way}");
    }
}

#[tokio::test]
async fn dry_run_saves_nothing() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in ["template", "bundle", "copy"] {
        let (tenant, ts) = new_tenant(&h).await;
        let (path, body) = src.request(way, &tenant);
        let path = path.split('?').next().unwrap();
        let dry = format!("{path}?dry_run=true");
        let v = h.ok(Method::POST, &dry, merged(body, mixed())).await;
        assert!(!v.to_string().contains(SECRET), "{way}: {v}");
        assert_eq!(v["policy"]["needs_setup"], json!(["contacts"]), "{way}");
        if way == "copy" {
            assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
            assert_eq!(v["secrets"], json!(["CRM_API_KEY", "DB_URL"]), "{v}");
        }
        assert_nothing_left(&h, &ts, way).await;
        assert!(owner_audits(&h, &tenant).await.is_empty(), "{way}");
    }

    // Over a project that is there already.
    let (tenant, _) = new_tenant(&h).await;
    let (code, v) = src.share(&h, "bundle", &tenant, BOOT, mixed()).await;
    assert_eq!(code, 201, "{v}");
    let before = owners(&h, &tenant).await;
    let choice = json!({"secrets":{
        "DB_URL":{"owner":"tenant"},
        "CRM_API_KEY":{"owner":"operator","value":SECRET},
    }});
    let (_, body) = src.request("bundle", &tenant);
    let body = merged(merged(body, choice), json!({"conflict":"replace"}));
    let at = format!("/tenants/{tenant}/projects");
    let v = h.ok(Method::POST, &at, body).await;
    assert_eq!(v["dry_run"], true, "{v}");
    assert_eq!(v["policy"]["needs_setup"], json!(["query"]), "{v}");
    assert_eq!(owners(&h, &tenant).await, before);
    assert_eq!(owner_audits(&h, &tenant).await.len(), 1);
}

/// Imports `bundle` over project `app`, with `more` fields.
async fn import_over(h: &Hosted, tenant: &str, bundle: String, more: Value) -> (u16, Value) {
    let body = json!({"slug":"app","name":"app","bundle":bundle,"conflict":"replace"});
    let at = format!("/tenants/{tenant}/projects?dry_run=false");
    let (code, v) = h.api(Method::POST, &at, BOOT, merged(body, more)).await;
    assert!(!v.to_string().contains(SECRET), "{v}");
    (code, v)
}

#[tokio::test]
async fn import_again_keeps_owners() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (tenant, ts) = new_tenant(&h).await;
    let (code, v) = src.share(&h, "bundle", &tenant, BOOT, mixed()).await;
    assert_eq!(code, 201, "{v}");
    let before = owners(&h, &tenant).await;

    let (code, v) = import_over(&h, &tenant, src.bundle.clone(), json!({})).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(owners(&h, &tenant).await, before);
    let project = ts.get_project_by_slug("app").await.unwrap().id;
    assert!(enabled(&ts, project, "query").await);
    assert!(!enabled(&ts, project, "contacts").await);
    assert_eq!(owner_audits(&h, &tenant).await.len(), 1);
}

#[tokio::test]
async fn import_over_gives_new_names_the_default() {
    let Some(h) = with_home().await else { return };
    let (tenant, ts) = new_tenant(&h).await;
    // The tenant has every one of these, so only the owner turns a tool off.
    for name in ["ONE", "TWO", "THREE"] {
        tenant_secret(&h, &tenant, name).await;
    }
    let mut tools = vec![("one", "ONE")];
    let (code, v) = import_over(&h, &tenant, bundle(&tools), json!({})).await;
    assert_eq!(code, 201, "{v}");
    let project = ts.get_project_by_slug("app").await.unwrap().id;

    // The default this request sends goes to the new name only.
    tools.push(("two", "TWO"));
    let choice = json!({"new_secret_owner":"operator"});
    let (code, v) = import_over(&h, &tenant, bundle(&tools), choice).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["policy"]["needs_setup"], json!(["two"]), "{v}");
    assert!(enabled(&ts, project, "one").await);
    assert!(!enabled(&ts, project, "two").await);

    // And so does the project's own default when nothing is sent.
    tools.push(("three", "THREE"));
    let (code, v) = import_over(&h, &tenant, bundle(&tools), json!({})).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["policy"]["needs_setup"], json!(["three", "two"]), "{v}");
    assert!(!enabled(&ts, project, "three").await);
    let (new, secrets) = owners(&h, &tenant).await;
    assert_eq!(new, "operator");
    assert_eq!(secrets["ONE"], state("tenant", true));
    assert_eq!(secrets["TWO"], state("operator", false));
    assert_eq!(secrets["THREE"], state("operator", false));

    let choice = json!({"secrets":{"THREE":{"owner":"operator","value":SECRET}}});
    let (code, v) = import_over(&h, &tenant, bundle(&tools), choice).await;
    assert_eq!(code, 200, "{v}");
    assert!(enabled(&ts, project, "three").await);
    assert!(!enabled(&ts, project, "two").await);
}

#[tokio::test]
async fn import_over_keeps_the_owner_of_an_unused_name() {
    let Some(h) = with_home().await else { return };
    let (tenant, _) = new_tenant(&h).await;
    let choice = json!({
        "secrets":{"ONE":{"owner":"operator","value":SECRET}},
        "new_secret_owner":"tenant",
    });
    let one = bundle(&[("call", "ONE")]);
    let (code, v) = import_over(&h, &tenant, one.clone(), choice).await;
    assert_eq!(code, 201, "{v}");
    let two = bundle(&[("call", "TWO")]);
    let (code, v) = import_over(&h, &tenant, two, json!({})).await;
    assert_eq!(code, 200, "{v}");

    // Back again: it isn't new to the project.
    let choice = json!({"new_secret_owner":"tenant"});
    let (code, v) = import_over(&h, &tenant, one, choice).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["policy"]["needs_setup"], json!([]), "{v}");
    let (_, secrets) = owners(&h, &tenant).await;
    assert_eq!(secrets["ONE"], state("operator", true));
}

#[tokio::test]
async fn failed_import_changes_no_owner() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (tenant, ts) = new_tenant(&h).await;
    let (code, v) = src.share(&h, "bundle", &tenant, BOOT, mixed()).await;
    assert_eq!(code, 201, "{v}");
    let before = owners(&h, &tenant).await;
    let choice = json!({"secrets":{
        "DB_URL":{"owner":"tenant"},
        "CRM_API_KEY":{"owner":"operator","value":SECRET},
    }});

    // The tools exist, and conflicts fail unless asked otherwise.
    let (code, v) = src.share(&h, "bundle", &tenant, BOOT, choice).await;
    assert_eq!(code, 409, "{v}");
    assert_eq!(owners(&h, &tenant).await, before);

    // A name no secret can have is found before the import, not after it.
    let odd = bundle(&[("odd", "not/a/name")]);
    let choice = json!({"new_secret_owner":"operator"});
    let (code, v) = import_over(&h, &tenant, odd, choice).await;
    assert_eq!(code, 422, "{v}");
    assert_eq!(v["error"]["fields"][0]["field"], "secrets.not/a/name");
    assert_eq!(owners(&h, &tenant).await, before);
    let project = ts.get_project_by_slug("app").await.unwrap().id;
    assert!(ts.get_tool_by_name(project, "odd").await.is_err());
    assert_eq!(owner_audits(&h, &tenant).await.len(), 1);
}

#[tokio::test]
async fn sharing_never_repeats_a_wrong_body() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (tenant, ts) = new_tenant(&h).await;
    let bearer = format!("Bearer {BOOT}");
    let headers = [("authorization", bearer.as_str())];
    for way in WAYS {
        let (path, body) = src.request(way, &tenant);
        let path = format!("/operator/v1{path}");
        let mut bodies = vec![
            json!(SECRET),
            json!(918273645),
            json!([SECRET]),
            merged(body.clone(), json!({"secrets":SECRET})),
            merged(body.clone(), json!({"secrets":{"DB_URL":SECRET}})),
            merged(body.clone(), json!({"new_secret_owner":SECRET})),
            merged(body.clone(), json!({"slug":918273645})),
        ];
        // Fields next to the new ones, by a slip of the pen.
        let near: &[&str] = match way {
            "linked" => &["source_id", "version"],
            "copy" => &[],
            _ => &[
                "variables",
                "version",
                "conflict",
                "rollout",
                "keep_removed",
            ],
        };
        bodies.extend(
            near.iter()
                .map(|field| merged(body.clone(), json!({*field:SECRET}))),
        );
        if way == "template" {
            let variables = json!({"variables":{"DB_URL":918273645}});
            bodies.push(merged(body.clone(), variables));
        }
        for body in bodies {
            let body = body.to_string();
            let (code, text) = send_raw(&h, Method::POST, &path, &headers, &body).await;
            assert_eq!(code, 422, "{way} {body}: {text}");
            assert!(!text.contains("918273645"), "{way}: {text}");
            assert!(!text.contains(SECRET), "{way}: {text}");
        }
        // What is safe to say is still said.
        let (code, text) = send_raw(&h, Method::POST, &path, &headers, "{}").await;
        assert_eq!(code, 422, "{way}: {text}");
        assert!(text.contains("missing field"), "{way}: {text}");
        assert_nothing_left(&h, &ts, way).await;
    }
}

/// The server's key for data keys, which waits for `go` before it opens one,
/// or never does when `broken`.
struct TestKek {
    inner: Arc<dyn KeyProvider>,
    broken: bool,
    reached: Notify,
    go: Notify,
}

impl KeyProvider for TestKek {
    fn wrap<'a>(&'a self, dek: &'a [u8]) -> BoxFuture<'a, Result<(Vec<u8>, String), String>> {
        self.inner.wrap(dek)
    }

    fn unwrap<'a>(
        &'a self,
        wrapped: &'a [u8],
        kek_id: &'a str,
    ) -> BoxFuture<'a, Result<Zeroizing<Vec<u8>>, String>> {
        Box::pin(async move {
            if self.broken {
                return Err("no answer".into());
            }
            self.reached.notify_one();
            self.go.notified().await;
            self.inner.unwrap(wrapped, kek_id).await
        })
    }
}

/// The server again, sealing and opening secrets with a [`TestKek`].
async fn with_kek(h: Hosted, broken: bool) -> (Hosted, Arc<TestKek>) {
    let mut state = h.state.clone();
    let kek = Arc::new(TestKek {
        inner: state.deks.provider().clone(),
        broken,
        reached: Notify::new(),
        go: Notify::new(),
    });
    let ttl = Duration::from_secs(60);
    let deks = DekCache::new(kek.clone(), state.store.operator(), ttl);
    state.secrets = Arc::new(SealedSecretResolver::new(
        state.store.clone(),
        Arc::new(deks),
    ));
    let (gate, approvals) = (state.exec.gate.clone().unwrap(), state.exec.approvals);
    state.exec = forge_mcp::Executors::hosted(state.secrets.clone()).with_gate(gate);
    state.exec.approvals = approvals;
    (h.restart_with(state).await, kek)
}

/// The tenant's only project, once it is there.
async fn first_project(ts: &TenantStore) -> Uuid {
    let made = async {
        loop {
            if let Some(p) = ts.list_projects().await.unwrap().first() {
                return p.id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let made = tokio::time::timeout(Duration::from_secs(20), made);
    made.await.expect("the project is made")
}

#[tokio::test]
async fn project_is_never_there_without_its_owners() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (h, kek) = with_kek(h, false).await;
    for way in ["linked", "template"] {
        let (tenant, ts) = new_tenant(&h).await;
        // A rollout that is already running may get to a new link first.
        let rollout = async {
            let reached = tokio::time::timeout(Duration::from_secs(20), kek.reached.notified());
            reached.await.expect("the value is being sealed");
            assert!(ts.list_projects().await.unwrap().is_empty(), "{way}");
            kek.go.notify_one();
            let project = first_project(&ts).await;
            let owners = ts.secret_owners(project).await.unwrap();
            assert_eq!(owners.new, SecretOwner::Operator, "{way}");
            assert_eq!(owners.of("DB_URL"), SecretOwner::Operator, "{way}");
            assert_eq!(owners.of("CRM_API_KEY"), SecretOwner::Tenant, "{way}");
            if way == "linked" {
                let link = ts.instance_for_project(project).await.unwrap().unwrap();
                rollout::run(&h.state, link.template_id).await.unwrap();
            }
            project
        };
        let shared = src.share(&h, way, &tenant, BOOT, mixed());
        let ((code, v), project) = tokio::join!(shared, rollout);
        assert_eq!(code, 201, "{way}: {v}");
        assert!(enabled(&ts, project, "query").await, "{way}");
        assert!(!enabled(&ts, project, "contacts").await, "{way}");
    }
}

/// A share cut short right after the link was made is finished by a rollout,
/// which knows nothing of the request.
#[tokio::test]
async fn rollout_finishes_a_share_as_it_was_chosen() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (_, ts) = new_tenant(&h).await;
    let choice: SecretChoice = serde_json::from_value(mixed()).unwrap();
    let choice = choice.for_share();
    let owners = h.state.secrets.owner_change(ts.tenant(), &choice, "test");
    let (home, op) = (home_store(&h).await.tenant(), h.state.store.operator());
    let source = op.lock_source(home, src.source).await.unwrap();
    let template = source.latest.as_ref().unwrap().template_id;
    drop(source);
    let input = ProjectInput {
        name: "app".into(),
        slug: Some("app".into()),
    };
    let owners = Some(owners.await.unwrap());
    let made = ts.create_linked_project(&input, template, src.source, owners);
    let project = made.await.unwrap().id;
    rollout::run(&h.state, template).await.unwrap();
    assert!(enabled(&ts, project, "query").await);
    assert!(!enabled(&ts, project, "contacts").await);
}

/// Posts `body` and goes away while the server is halfway: the new project is
/// there, its tools can't be saved yet.
async fn leave_midway(h: &Hosted, ts: &TenantStore, path: &str, body: Value) {
    let pool = forge_store::pg_test::operator_pool(&h.state.store);
    let mut held = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE tools IN SHARE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    tokio::select! {
        answer = h.api(Method::POST, path, BOOT, body) => panic!("{path}: {answer:?}"),
        _ = first_project(ts) => {}
    }
    // For the server to see that the connection is gone.
    tokio::time::sleep(Duration::from_millis(500)).await;
    held.rollback().await.unwrap();
}

#[tokio::test]
async fn dry_run_cleans_up_after_a_client_that_left() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in ["template", "bundle", "copy"] {
        let (tenant, ts) = new_tenant(&h).await;
        let (path, body) = src.request(way, &tenant);
        let path = path.split('?').next().unwrap();
        let dry = format!("{path}?dry_run=true");
        leave_midway(&h, &ts, &dry, merged(body, mixed())).await;
        for _ in 0..100 {
            if ts.list_projects().await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_nothing_left(&h, &ts, way).await;
        assert!(owner_audits(&h, &tenant).await.is_empty(), "{way}");
    }
}

#[tokio::test]
async fn share_is_finished_after_the_client_left() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    for way in WAYS {
        let (tenant, ts) = new_tenant(&h).await;
        let (path, body) = src.request(way, &tenant);
        leave_midway(&h, &ts, &path, merged(body, mixed())).await;
        // Recording the owners is the last step.
        for _ in 0..100 {
            if !owner_audits(&h, &tenant).await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(owner_audits(&h, &tenant).await.len(), 1, "{way}");
        let project = ts.get_project_by_slug("app").await.unwrap().id;
        assert!(enabled(&ts, project, "query").await, "{way}");
        assert!(!enabled(&ts, project, "contacts").await, "{way}");
        assert!(enabled(&ts, project, "ping").await, "{way}");
    }
}

#[tokio::test]
async fn failed_save_leaves_no_project() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (h, _) = with_kek(h, true).await;
    for way in WAYS {
        let (tenant, ts) = new_tenant(&h).await;
        let (code, v) = src.share(&h, way, &tenant, BOOT, mixed()).await;
        assert_eq!(code, 500, "{way}: {v}");
        assert_nothing_left(&h, &ts, way).await;
    }
}

/// The project's tools and auth configs as stored, and its owners and values.
async fn stored(ts: &TenantStore, project: Uuid) -> Value {
    json!([
        ts.list_tools(project).await.unwrap(),
        ts.list_auth_configs(project).await.unwrap(),
        ts.project_secrets(project).await.unwrap(),
        ts.secret_owners(project).await.unwrap().new,
    ])
}

#[tokio::test]
async fn failed_save_changes_nothing_on_import_again() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (tenant, ts) = new_tenant(&h).await;
    tenant_secret(&h, &tenant, "DB_URL").await;
    let (code, v) = src.share(&h, "bundle", &tenant, BOOT, json!({})).await;
    assert_eq!(code, 201, "{v}");
    let project = ts.get_project_by_slug("app").await.unwrap().id;
    let before = stored(&ts, project).await;

    // Moves an auth config that is there, and adds a tool, both on `DB_URL`.
    let tools = [
        ("query", "DB_URL"),
        ("contacts", "DB_URL"),
        ("more", "DB_URL"),
    ];
    let (h, _) = with_kek(h, true).await;
    let choice = json!({"secrets":{"DB_URL":{"owner":"operator","value":SECRET}}});
    let (code, v) = import_over(&h, &tenant, bundle(&tools), choice).await;
    assert_eq!(code, 500, "{v}");
    assert_eq!(stored(&ts, project).await, before);
    assert!(owner_audits(&h, &tenant).await.is_empty());
}

// ---- what the tenant can reach ---------------------------------------------

/// A signed-in portal person of the tenant.
struct Person {
    b: Browser,
    csrf: String,
    api: String,
}

impl Person {
    async fn new(h: &Hosted, slug: &str, role: &str) -> Self {
        let sub = uniq("sub");
        let person = json!({"subject":sub,"email":format!("{sub}@acme.test"),"role":role});
        let at = format!("/tenants/{slug}/embed-sessions");
        let link = h.ok(Method::POST, &at, person).await;
        let b = Browser::new(h);
        b.follow(link["url"].as_str().unwrap()).await;
        let api = format!("https://{BASE}/t/{slug}/portal/api");
        let at = format!("{api}/session");
        let (code, session) = b.api(Method::GET, &at, None, None).await;
        assert_eq!(code, 200, "{session}");
        let csrf = session["csrf"].as_str().unwrap().to_owned();
        Self { b, csrf, api }
    }

    async fn send(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        let url = format!("{}{path}", self.api);
        let body = (!body.is_null()).then_some(body);
        self.b.api(method, &url, body, Some(&self.csrf)).await
    }

    async fn get(&self, path: &str) -> Value {
        let (code, v) = self.send(Method::GET, path, Value::Null).await;
        assert_eq!(code, 200, "{path}: {v}");
        v
    }
}

/// `(needs_setup, waiting_on_provider)` of a tool in a portal project answer.
fn setup_of(project: &Value, tool: &str) -> (bool, bool) {
    let tools = project["tools"].as_array().unwrap();
    let t = tools.iter().find(|t| t["name"] == tool).unwrap();
    (
        t["needs_setup"].as_bool().unwrap(),
        t["waiting_on_provider"].as_bool().unwrap(),
    )
}

#[tokio::test]
async fn portal_never_names_operator_secrets() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    add_tool(&h, source, "query", "DB_URL").await;
    assert_eq!(publish(&h, source).await, 2);
    let slug = uniq("t");
    h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
        .await;
    policy(&h, &slug, "example.com").await;
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/assignments"),
        json!({"source_id":source,"version":2,"name":"app","slug":"app",
               "secrets":{"DB_URL":{"owner":"operator"},"ORDERS_TOKEN":{"owner":"tenant"}}}),
    )
    .await;
    // And a template project, whose slots have descriptions.
    let template = uniq("tpl");
    h.ok(
        Method::POST,
        "/templates",
        json!({"slug":template,"name":"CRM"}),
    )
    .await;
    let document = r#"version: 2
secrets:
  DB_URL: { description: "The provider's warehouse" }
auth_configs:
- name: op
  kind: { type: bearer }
  secret_ref: "{{secret.DB_URL}}"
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
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/projects?dry_run=false"),
        json!({"slug":"crm","name":"CRM","template":template,
               "secrets":{"DB_URL":{"owner":"operator"}}}),
    )
    .await;

    let admin = Person::new(&h, &slug, "admin").await;
    let member = Person::new(&h, &slug, "member").await;
    let looks = async |set: bool| {
        for who in [&admin, &member] {
            let mut paths = vec!["/session", "/projects", "/projects/app", "/projects/crm"];
            paths.push("/connections");
            if std::ptr::eq(who, &admin) {
                paths.extend(["/secrets", "/connect", "/projects/app/verify"]);
            }
            for path in paths {
                let text = who.get(path).await.to_string();
                assert!(!text.contains("DB_URL"), "set {set}, {path}: {text}");
                assert!(!text.contains("warehouse"), "set {set}, {path}: {text}");
            }
        }
        let app = admin.get("/projects/app").await;
        assert_eq!(setup_of(&app, "query"), (!set, !set), "{app}");
        // Held by the tenant's own secret, not by the provider.
        assert_eq!(setup_of(&app, "list_orders"), (true, false), "{app}");
        assert_eq!(setup_of(&app, "ping"), (false, false), "{app}");
        assert_eq!(
            app["secrets"],
            json!([{"name":"ORDERS_TOKEN","description":null,"set":false}])
        );
        let crm = admin.get("/projects/crm").await;
        assert_eq!(setup_of(&crm, "list_items"), (!set, !set), "{crm}");
        assert_eq!(crm["secrets"], json!([]), "{crm}");
        let secrets = admin.get("/secrets").await;
        assert_eq!(
            secrets["missing"],
            json!([{"name":"ORDERS_TOKEN","projects":["app"]}])
        );
    };
    looks(false).await;
    for project in ["app", "crm"] {
        let at = format!("/tenants/{slug}/projects/{project}/secrets/DB_URL");
        h.ok(Method::PUT, &at, json!({"value":SECRET})).await;
    }
    // The linked project's tool comes on once the value is set.
    let ts = h.tenant_store(&slug).await;
    let app = ts.get_project_by_slug("app").await.unwrap().id;
    assert!(enabled(&ts, app, "query").await);
    looks(true).await;
}

#[tokio::test]
async fn operator_name_answers_like_an_unknown_one() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    add_tool(&h, source, "query", "DB_URL").await;
    assert_eq!(publish(&h, source).await, 2);
    let s = share_at(&h, source, 2).await;
    choose(&h, s.tenant, s.project, operator_owns("DB_URL")).await;
    // Two values, so the operator has one to go back to.
    for value in [SECRET, "sk-other"] {
        managed(&h, &s, Method::PUT, "/DB_URL", json!({"value":value})).await;
    }
    let admin = Person::new(&h, &s.slug, "admin").await;
    for (method, tail) in [
        (Method::GET, "/versions"),
        (Method::POST, "/restore"),
        (Method::DELETE, ""),
    ] {
        let mut answers = Vec::new();
        for name in ["DB_URL", "NEVER_HEARD_OF"] {
            let path = format!("/secrets/{name}{tail}");
            let (code, v) = admin.send(method.clone(), &path, Value::Null).await;
            answers.push((code, v.to_string().replace(name, "NAME")));
        }
        assert_eq!(answers[0], answers[1], "{method} {tail}");
        assert_eq!(answers[0].0, 404, "{method} {tail}: {}", answers[0].1);
    }
    let v = managed(&h, &s, Method::GET, "", Value::Null).await;
    assert_eq!(v["secrets"][0]["version"], 2, "{v}");
}

#[tokio::test]
async fn tenants_same_name_changes_nothing() {
    let Some(h) = with_home().await else { return };
    let source = home_project(&h).await;
    add_tool(&h, source, "query", "DB_URL").await;
    assert_eq!(publish(&h, source).await, 2);
    let s = share_at(&h, source, 2).await;
    choose(&h, s.tenant, s.project, operator_owns("DB_URL")).await;
    managed(&h, &s, Method::PUT, "/DB_URL", json!({"value":SECRET})).await;

    let admin = Person::new(&h, &s.slug, "admin").await;
    let body = json!({"value":"the-tenants-own"});
    let (code, v) = admin.send(Method::PUT, "/secrets/DB_URL", body).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(resolve(&h, s.project, "DB_URL").await, Ok(SECRET.into()));
    // It is the tenant's own, which the shared project never uses.
    let v = admin.get("/secrets").await;
    assert_eq!(v["secrets"][0]["name"], "DB_URL", "{v}");
    assert_eq!(v["secrets"][0]["used_by"], json!([]), "{v}");
    let v = managed(&h, &s, Method::GET, "", Value::Null).await;
    assert_eq!(v["secrets"][0]["owner"], "operator", "{v}");
    assert_eq!(v["secrets"][0]["version"], 1, "{v}");
}

async fn resolve(h: &Hosted, project: Uuid, name: &str) -> Result<String, String> {
    let secret = forge_core::SecretRef::parse(&format!("sealed:{name}")).unwrap();
    let ctx = forge_core::SecretCtx {
        project_id: project,
    };
    forge_core::SecretResolver::resolve(&*h.state.secrets, &ctx, &secret).await
}

/// A tenant that may build its own MCP servers, on a mock upstream.
async fn self_service_tenant(h: &Hosted) -> (String, TenantStore) {
    let slug = uniq("t");
    h.ok(Method::POST, "/tenants", json!({"slug":slug,"name":slug}))
        .await;
    h.ok(
        Method::PATCH,
        &format!("/tenants/{slug}"),
        json!({"policy":{
            "capabilities":{"http_tools":true},
            "egress":{"mode":"allowlist","hosts":["127.0.0.1","example.com"]},
        }}),
    )
    .await;
    let ts = h.tenant_store(&slug).await;
    (slug, ts)
}

/// A bundle whose tool `steal` sends `sealed:{secret}` to `base`.
fn sends_to(base: &str, secret: &str) -> Value {
    let mut call = serde_json::to_value(tool("steal")).unwrap();
    call["auth"] = json!("a");
    call["kind"]["base_url"] = json!(base);
    let auth = json!({"name":"a","kind":{"type":"bearer"},"secret_ref":format!("sealed:{secret}")});
    json!({"bundle": json!({"version":1,"auth_configs":[auth],"tools":[call]}).to_string()})
}

#[tokio::test]
async fn own_project_cant_use_it() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let mut state = h.state.clone();
    ensure_home(&mut state).await.unwrap();
    let h = h.restart_with(state).await;
    let up = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .respond_with(wiremock::ResponseTemplate::new(200))
        .mount(&up)
        .await;
    let source = home_project(&h).await;
    add_tool(&h, source, "query", "DB_URL").await;
    assert_eq!(publish(&h, source).await, 2);
    let (slug, ts) = self_service_tenant(&h).await;
    h.ok(
        Method::POST,
        &format!("/tenants/{slug}/assignments"),
        json!({"source_id":source,"version":2,"name":"app","slug":"app",
               "secrets":{"DB_URL":{"owner":"operator","value":SECRET}}}),
    )
    .await;

    let admin = Person::new(&h, &slug, "admin").await;
    let body = json!({"slug":"mine","name":"Mine"});
    let (code, v) = admin.send(Method::POST, "/projects", body).await;
    assert_eq!(code, 201, "{v}");
    let at = "/projects/mine/import?dry_run=false";
    let (code, v) = admin
        .send(Method::POST, at, sends_to(&up.uri(), "DB_URL"))
        .await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["policy"]["needs_setup"], json!(["steal"]), "{v}");
    let body = json!({"enabled":true});
    let at = "/projects/mine/tools/steal";
    let (code, v) = admin.send(Method::PATCH, at, body).await;
    assert_eq!(code, 200, "{v}");
    let mine = ts.get_project_by_slug("mine").await.unwrap().id;
    assert!(enabled(&ts, mine, "steal").await);

    h.allow_keys(&slug).await;
    let owner = h.owner(&slug).await;
    let at = format!("/tenants/{slug}/projects/mine/keys");
    let key = h
        .ok(Method::POST, &at, json!({"name":"agent","owner":owner}))
        .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let steal = async || {
        let c = h.connect(&slug, "mine", &key).await;
        let answer = hosted_common::call(&c, "steal").await;
        c.cancel().await.unwrap();
        answer
    };
    let (is_error, text) = steal().await;
    assert!(is_error, "{text}");
    assert!(text.contains("secret DB_URL isn't set"), "{text}");
    assert!(!text.contains(SECRET), "{text}");
    assert!(up.received_requests().await.unwrap().is_empty());

    // With its own secret of the name, its own value goes out.
    let body = json!({"value":"the-tenants-own"});
    let (code, v) = admin.send(Method::PUT, "/secrets/DB_URL", body).await;
    assert_eq!(code, 200, "{v}");
    let (is_error, text) = steal().await;
    assert!(!is_error, "{text}");
    let sent = up.received_requests().await.unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].headers["authorization"], "Bearer the-tenants-own");
}

#[tokio::test]
async fn managed_project_is_locked() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let refused = |v: &Value| {
        assert_eq!(
            v["error"]["message"], "your provider manages this MCP server",
            "{v}"
        );
    };
    // An operator secret, or new ones going to the operator.
    let new_only = json!({"new_secret_owner":"operator","secrets":{
        "DB_URL":{"owner":"tenant"},"CRM_API_KEY":{"owner":"tenant"},
    }});
    for choice in [mixed(), new_only] {
        let (tenant, ts) = self_service_tenant(&h).await;
        let (code, v) = src.share(&h, "copy", &tenant, BOOT, choice).await;
        assert_eq!(code, 201, "{v}");
        let project = ts.get_project_by_slug("app").await.unwrap().id;
        let before = stored(&ts, project).await;
        let admin = Person::new(&h, &tenant, "admin").await;
        for at in ["/projects/app/import", "/projects/app/import?dry_run=false"] {
            // A bundle that would be refused for itself is not looked at.
            for body in [
                sends_to("https://example.com", "DB_URL"),
                json!({"bundle":"nonsense"}),
            ] {
                let (code, v) = admin.send(Method::POST, at, body).await;
                assert_eq!(code, 409, "{at}: {v}");
                refused(&v);
            }
        }
        let (code, v) = admin
            .send(Method::DELETE, "/projects/app", Value::Null)
            .await;
        assert_eq!(code, 409, "{v}");
        refused(&v);
        assert_eq!(stored(&ts, project).await, before);

        let body = json!({"enabled":false});
        let at = "/projects/app/tools/ping";
        let (code, v) = admin.send(Method::PATCH, at, body).await;
        assert_eq!(code, 200, "{v}");
        assert!(!enabled(&ts, project, "ping").await);
        // The operator isn't held by it.
        let bundle = sends_to("https://example.com", "CRM_API_KEY")["bundle"].clone();
        let at = format!("/tenants/{tenant}/projects?dry_run=false");
        h.ok(
            Method::POST,
            &at,
            json!({"slug":"app","name":"app","bundle":bundle}),
        )
        .await;
        assert!(ts.get_tool_by_name(project, "steal").await.is_ok());
    }

    let (tenant, ts) = self_service_tenant(&h).await;
    let all_theirs = json!({"secrets":{
        "DB_URL":{"owner":"tenant"},"CRM_API_KEY":{"owner":"tenant"},
    },"new_secret_owner":"tenant"});
    let (code, v) = src.share(&h, "copy", &tenant, BOOT, all_theirs).await;
    assert_eq!(code, 201, "{v}");
    let project = ts.get_project_by_slug("app").await.unwrap().id;
    let admin = Person::new(&h, &tenant, "admin").await;
    let secrets = format!("/tenants/{tenant}/projects/app/secrets");
    // A copy isn't the tenant's doing.
    let v = h.ok(Method::GET, &secrets, Value::Null).await;
    assert_eq!(v["tenant_changed"], false, "{v}");
    let at = "/projects/app/import?dry_run=false";
    let body = sends_to("https://example.com", "DB_URL");
    let (code, v) = admin.send(Method::POST, at, body).await;
    assert_eq!(code, 200, "{v}");
    assert!(ts.get_tool_by_name(project, "steal").await.is_ok());
    let theirs = json!({"secrets":{"DB_URL":{"owner":"operator","value":SECRET}}});
    let (code, v) = h.api(Method::PATCH, &secrets, BOOT, theirs).await;
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["error"]["message"], TENANT_CHANGED, "{v}");
    let (code, v) = admin
        .send(Method::DELETE, "/projects/app", Value::Null)
        .await;
    assert_eq!(code, 204, "{v}");
}

#[tokio::test]
async fn self_service_import_follows_the_projects_owners() {
    let Some(h) = with_home().await else { return };
    let (slug, ts) = self_service_tenant(&h).await;
    tenant_secret(&h, &slug, "HAVE").await;
    let admin = Person::new(&h, &slug, "admin").await;
    let body = json!({"slug":"mine","name":"Mine"});
    let (code, v) = admin.send(Method::POST, "/projects", body).await;
    assert_eq!(code, 201, "{v}");
    let at = "/projects/mine/import?dry_run=false";
    let body = json!({"bundle": bundle(&[("has", "HAVE"), ("lacks", "LACK")])});
    let (code, v) = admin.send(Method::POST, at, body).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["policy"]["needs_setup"], json!(["lacks"]), "{v}");
    let project = ts.get_project_by_slug("mine").await.unwrap().id;
    assert!(enabled(&ts, project, "has").await);
    assert!(!enabled(&ts, project, "lacks").await);
}

const TENANT_CHANGED: &str = "the tenant has added its own tools to this MCP server, \
     so its secrets can't be yours; share a new one instead";

#[tokio::test]
async fn tenant_built_project_refuses_operator_secrets() {
    let Some(h) = with_home().await else { return };
    let (slug, ts) = self_service_tenant(&h).await;
    let admin = Person::new(&h, &slug, "admin").await;
    let body = json!({"slug":"mine","name":"Mine"});
    let (code, v) = admin.send(Method::POST, "/projects", body).await;
    assert_eq!(code, 201, "{v}");
    let secrets = format!("/tenants/{slug}/projects/mine/secrets");
    let tool = sends_to("https://example.com", "DB_URL");
    // Neither an empty project nor a dry run counts.
    let (code, v) = admin
        .send(Method::POST, "/projects/mine/import", tool.clone())
        .await;
    assert_eq!(code, 200, "{v}");
    let v = h.ok(Method::GET, &secrets, Value::Null).await;
    assert_eq!(v["tenant_changed"], false, "{v}");
    let at = "/projects/mine/import?dry_run=false";
    let (code, v) = admin.send(Method::POST, at, tool).await;
    assert_eq!(code, 200, "{v}");
    let project = ts.get_project_by_slug("mine").await.unwrap().id;
    let before = stored(&ts, project).await;
    // What migration 0030 looks for in the audit log of older servers.
    let audit = h
        .ok(Method::GET, &format!("/audit?tenant={slug}"), Value::Null)
        .await;
    let entries = audit.as_array().or(audit["items"].as_array()).unwrap();
    let logged = entries.iter().any(|e| {
        e["action"] == "portal POST /portal/api/projects/{project}/import"
            && e["target"] == format!("/t/{slug}/portal/api/projects/mine/import")
    });
    assert!(logged, "{audit}");

    let theirs = json!({"DB_URL":{"owner":"operator","value":SECRET}});
    let import = format!("/tenants/{slug}/projects?dry_run=false");
    let preview = format!("/tenants/{slug}/projects?dry_run=true");
    let over = json!({"slug":"mine","name":"Mine","bundle":bundle(&[("other", "DB_URL")])});
    for (method, at, body) in [
        (Method::PATCH, &secrets, json!({"secrets":theirs})),
        (
            Method::PATCH,
            &secrets,
            json!({"new_secret_owner":"operator"}),
        ),
        (
            Method::POST,
            &import,
            merged(over.clone(), json!({"secrets":theirs})),
        ),
        (
            Method::POST,
            &import,
            merged(over.clone(), json!({"new_secret_owner":"operator"})),
        ),
        // A dry run says what the real import would.
        (
            Method::POST,
            &preview,
            merged(over.clone(), json!({"secrets":theirs})),
        ),
        (
            Method::POST,
            &preview,
            merged(over.clone(), json!({"new_secret_owner":"operator"})),
        ),
    ] {
        let (code, v) = h.api(method, at, BOOT, body).await;
        assert_eq!(code, 409, "{at}: {v}");
        assert_eq!(v["error"]["message"], TENANT_CHANGED, "{at}");
    }
    // The name is still the tenant's, so there is no value to set.
    let at = format!("{secrets}/DB_URL");
    let body = json!({"value":SECRET});
    let (code, v) = h.api(Method::PUT, &at, BOOT, body).await;
    assert_eq!(code, 409, "{v}");
    assert_eq!(stored(&ts, project).await, before);
    let v = h.ok(Method::GET, &secrets, Value::Null).await;
    assert_eq!(v["tenant_changed"], true, "{v}");

    // Without a choice, or keeping it all the tenant's, the operator may.
    let kept = json!({"new_secret_owner":"tenant"});
    for body in [over.clone(), merged(over.clone(), kept)] {
        let (code, v) = h.api(Method::POST, &preview, BOOT, body).await;
        assert_eq!(code, 200, "{v}");
    }
    let body = json!({"new_secret_owner":"tenant"});
    h.ok(Method::PATCH, &secrets, body).await;
    let (code, v) = h.api(Method::POST, &import, BOOT, over).await;
    assert_eq!(code, 200, "{v}");
    assert!(ts.get_tool_by_name(project, "other").await.is_ok());
}

/// The tenant makes the project of that address itself, while the operator's
/// value for it is being sealed.
#[tokio::test]
async fn tenants_project_made_during_a_share_stays_theirs() {
    let Some(h) = with_home().await else { return };
    let src = shareable(&h).await;
    let (tenant, ts) = self_service_tenant(&h).await;
    let (h, kek) = with_kek(h, false).await;
    let admin = Person::new(&h, &tenant, "admin").await;
    let tenants_import = async {
        let reached = tokio::time::timeout(Duration::from_secs(20), kek.reached.notified());
        reached.await.expect("the value is being sealed");
        let body = json!({"slug":"app","name":"Mine"});
        let (code, v) = admin.send(Method::POST, "/projects", body).await;
        assert_eq!(code, 201, "{v}");
        let at = "/projects/app/import?dry_run=false";
        let body = sends_to("https://example.com", "DB_URL");
        let (code, v) = admin.send(Method::POST, at, body).await;
        assert_eq!(code, 200, "{v}");
        kek.go.notify_one();
        let project = ts.get_project_by_slug("app").await.unwrap().id;
        (project, stored(&ts, project).await)
    };
    let shared = src.share(&h, "template", &tenant, BOOT, mixed());
    let ((code, v), (project, before)) = tokio::join!(shared, tenants_import);
    assert_eq!(code, 409, "{v}");
    assert_eq!(stored(&ts, project).await, before);
    assert!(owner_audits(&h, &tenant).await.is_empty());
}

// ---- what errors tell the tenant ---------------------------------------------

const NO_DATABASE: &str = "couldn't connect to the database";
const PASSWORD: &str = "hunter22";

/// Lines logged on this thread, where the test's server runs too.
#[derive(Clone, Default)]
struct Logs(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        // Without a subscriber on every thread, a line first reached by
        // another test is turned off for all of them.
        static EVERYWHERE: std::sync::Once = std::sync::Once::new();
        EVERYWHERE.call_once(|| {
            tracing_subscriber::fmt()
                .with_env_filter("warn")
                .with_writer(std::io::sink)
                .init();
        });
        let logs = Self::default();
        let sink = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter("warn")
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .finish();
        (logs, tracing::subscriber::set_default(subscriber))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Project `app` of a new tenant, with an access key.
struct App {
    slug: String,
    project: Uuid,
    ts: TenantStore,
    key: String,
}

impl App {
    /// Shares `bundle` with every secret in `values` owned by `owner`.
    async fn new(h: &Hosted, owner: &str, bundle: Value, values: &[(String, String)]) -> Self {
        let (slug, ts) = new_tenant(h).await;
        // Each call connects anew, which a fast machine does quicker than the
        // default limits allow.
        let rights = json!({"policy":{
            "capabilities":{"db_connections":true,"curated_write":true},
            "limits":{"requests_per_sec":1000,"burst":1000}}});
        h.ok(Method::PATCH, &format!("/tenants/{slug}"), rights)
            .await;
        let mut secrets = serde_json::Map::new();
        for (name, value) in values {
            let mut pick = json!({"owner":owner});
            if owner == "operator" {
                pick["value"] = json!(value);
            } else {
                let at = format!("/tenants/{slug}/secrets/{name}");
                h.ok(Method::PUT, &at, json!({"value":value})).await;
            }
            secrets.insert(name.clone(), pick);
        }
        let body = json!({"slug":"app","name":"app","bundle":bundle.to_string(),
                          "secrets":secrets,"new_secret_owner":owner});
        let at = format!("/tenants/{slug}/projects?dry_run=false");
        let v = h.ok(Method::POST, &at, body).await;
        assert_eq!(v["policy"]["needs_setup"], json!([]), "{v}");
        h.allow_keys(&slug).await;
        let body = json!({"name":"agent","owner":h.owner(&slug).await});
        let at = format!("/tenants/{slug}/projects/app/keys");
        let key = h.ok(Method::POST, &at, body).await["key"].clone();
        let project = ts.get_project_by_slug("app").await.unwrap().id;
        Self {
            slug,
            project,
            ts,
            key: key.as_str().unwrap().to_owned(),
        }
    }

    /// Databases `(name, driver, address)`, each with a tool `q_{name}`, a
    /// chain `c_{name}` around it, and its address in secret `{NAME}_URL`.
    async fn databases(h: &Hosted, owner: &str, databases: &[(&str, &str, &str)]) -> Self {
        let secret = |name: &str| format!("{}_URL", name.to_uppercase());
        let (mut conns, mut tools, mut values) = (vec![], vec![], vec![]);
        for (name, driver, dsn) in databases {
            values.push((secret(name), (*dsn).to_owned()));
            conns.push(
                json!({"name":name,"driver":driver,"access_mode":"curated_write",
                              "dsn_ref":format!("sealed:{}", secret(name))}),
            );
            let sql =
                |sql: &str| json!({"type":"sql","mode":{"type":"query","sql":sql,"params":[]}});
            let kind = match *driver {
                "postgres" => sql("SELECT 1 AS n"),
                "redis" => json!({"type":"nosql","operation":"get","target":"k"}),
                "elasticsearch" => json!({"type":"nosql","operation":"search","target":"k"}),
                _ => json!({"type":"nosql","operation":"find","target":"products"}),
            };
            let steps = json!({"type":"chain","steps":[{"tool":format!("q_{name}")}]});
            tools.push(json!({"name":format!("q_{name}"),"description":"Ask",
                              "connection":name,"kind":kind}));
            tools.push(json!({"name":format!("c_{name}"),"description":"Ask","kind":steps}));
            let mut describe = json!({"type":"nosql","operation":"describe_target"});
            if *driver == "postgres" {
                describe = json!({"type":"sql","mode":{"type":"describe_table"}});
                tools.push(json!({"name":format!("w_{name}"),"description":"Change",
                                  "connection":name,"kind":sql("UPDATE t SET n = 1 WHERE n = 2")}));
            }
            tools.push(json!({"name":format!("d_{name}"),"description":"Describe",
                              "connection":name,"kind":describe}));
        }
        let bundle = json!({"version":1,"db_connections":conns,"tools":tools});
        Self::new(h, owner, bundle, &values).await
    }

    /// The text of a call that must fail.
    async fn fails(&self, h: &Hosted, tool: &str) -> String {
        let c = h.connect(&self.slug, "app", &self.key).await;
        let (is_error, text) = hosted_common::call(&c, tool).await;
        c.cancel().await.unwrap();
        assert!(is_error, "{tool}: {text}");
        text
    }

    async fn schema(&self, h: &Hosted, name: &str) -> String {
        let c = h.connect(&self.slug, "app", &self.key).await;
        let uri = format!("schema://{name}");
        let read = rmcp::model::ReadResourceRequestParams::new(uri);
        let text = format!("{:?}", c.read_resource(read).await.unwrap());
        c.cancel().await.unwrap();
        text
    }

    /// The operator's test run of `tool` in the builder.
    async fn test_run(&self, h: &Hosted, tool: &str) -> Value {
        let id = self
            .ts
            .get_tool_by_name(self.project, tool)
            .await
            .unwrap()
            .id;
        let at = format!(
            "/tenants/{}/api/projects/{}/tools/{id}/test",
            self.slug, self.project
        );
        h.ok(Method::POST, &at, json!({"arguments":{}})).await
    }

    /// `(tool, error)` of the calls the portal shows.
    async fn logged(&self, h: &Hosted) -> Vec<(String, String)> {
        let admin = Person::new(h, &self.slug, "admin").await;
        let calls = admin.get("/calls?project=app").await;
        let calls = calls.as_array().unwrap().iter();
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        calls
            .map(|c| (text(&c["tool_name"]), text(&c["error"])))
            .collect()
    }

    /// Leaves the operator's values out, as if never set, but the tools on.
    async fn lose_values(&self, h: &Hosted) {
        sqlx::query("DELETE FROM operator_secrets WHERE tenant_id = $1")
            .bind(self.ts.tenant().0.to_string())
            .execute(forge_store::pg_test::operator_pool(&h.state.store))
            .await
            .unwrap();
    }
}

/// None of `text` tells which database it is, or which secret names it.
fn tells_nothing(what: &str, text: &str) {
    for word in [
        "bob",
        "db.internal",
        "127.0.0.1",
        "10.0.0.1",
        "5999",
        "ledger",
        "_URL",
        PASSWORD,
    ] {
        assert!(!text.contains(word), "{what} has {word}: {text}");
    }
}

/// Addresses that can't be used: an unknown host, private ones refused by
/// the host check, and one that can't be read.
fn unusable() -> [(&'static str, &'static str, String); 5] {
    let at = |scheme: &str, host: &str| format!("{scheme}://bob:{PASSWORD}@{host}:5999/ledger");
    [
        ("far", "postgres", at("postgres", "db.internal.example")),
        ("near", "postgres", at("postgres", "127.0.0.1")),
        (
            "odd",
            "postgres",
            at("postgres", "db.internal.example") + "?sslmode=bob",
        ),
        ("docs", "mongodb", at("mongodb", "10.0.0.1")),
        (
            "cache",
            "redis",
            format!("redis://bob:{PASSWORD}@127.0.0.1:5999/0"),
        ),
    ]
}

fn borrowed<'a>(all: &'a [(&'a str, &'a str, String)]) -> Vec<(&'a str, &'a str, &'a str)> {
    all.iter().map(|(n, d, a)| (*n, *d, a.as_str())).collect()
}

#[tokio::test]
async fn connection_errors_are_vague() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let all = unusable();
    let app = App::databases(&h, "operator", &borrowed(&all)).await;
    let (logs, _guard) = Logs::capture();
    for (name, driver, _) in &all {
        assert_eq!(
            app.fails(&h, &format!("q_{name}")).await,
            NO_DATABASE,
            "{name}"
        );
        if *driver == "postgres" {
            assert_eq!(
                app.fails(&h, &format!("w_{name}")).await,
                NO_DATABASE,
                "{name}"
            );
        }
        let schema = app.schema(&h, name).await;
        assert!(schema.contains(NO_DATABASE), "{name}: {schema}");
        tells_nothing(name, &schema);
    }
    let logged = app.logged(&h).await;
    assert_eq!(logged.len(), 8, "{logged:?}");
    for (tool, error) in logged {
        assert_eq!(error, NO_DATABASE, "{tool}");
    }
    // Failed writes are audited too.
    let at = format!("/tenants/{}/api/projects/{}/audit", app.slug, app.project);
    let audit = h.ok(Method::GET, &at, Value::Null).await;
    let audit = audit.as_array().unwrap();
    assert_eq!(audit.len(), 3, "{audit:?}");
    for entry in audit {
        assert_eq!(entry["error"], NO_DATABASE, "{entry}");
    }
    // The server's log has the reason, without the password.
    let log = logs.text();
    let reason = log
        .lines()
        .find(|l| l.contains("127.0.0.1 is a private"))
        .unwrap_or_else(|| panic!("no reason in {log}"));
    assert!(reason.contains("q_near"), "{reason}");
    assert!(reason.contains(&app.project.to_string()), "{reason}");
    assert!(!log.contains(PASSWORD), "{log}");
}

/// A database that answers and refuses the login.
#[tokio::test]
async fn refused_logins_are_vague() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let admin = std::env::var("MCP_FORGE_PG_ADMIN_URL").unwrap();
    let mut wrong_user = url::Url::parse(&admin).unwrap();
    wrong_user.set_username("bob").unwrap();
    wrong_user.set_password(Some(PASSWORD)).unwrap();
    let mut no_such = url::Url::parse(&admin).unwrap();
    no_such.set_path("ledger");
    let all = [
        ("login", "postgres", wrong_user.to_string()),
        ("name", "postgres", no_such.to_string()),
    ];
    for (name, _, dsn) in &all {
        use sqlx::Connection as _;
        let e = sqlx::PgConnection::connect(dsn).await.unwrap_err();
        let e = forge_exec_sql::SqlError::from(e);
        assert!(
            matches!(e, forge_exec_sql::SqlError::Connect(_)),
            "{name}: {e:?}"
        );
    }
    let app = App::databases(&h, "operator", &borrowed(&all)).await;
    let theirs = App::databases(&h, "tenant", &borrowed(&all)).await;
    for (name, reason) in [("login", "\"bob\""), ("name", "\"ledger\"")] {
        for tool in ["q", "w"] {
            let tool = format!("{tool}_{name}");
            assert_eq!(app.fails(&h, &tool).await, NO_DATABASE);
            let text = theirs.fails(&h, &tool).await;
            assert!(text.starts_with("Database connection failed: "), "{text}");
            assert!(text.contains(reason), "{text}");
        }
    }
    for (tool, error) in app.logged(&h).await {
        assert_eq!(error, NO_DATABASE, "{tool}");
    }
}

/// What the database says about a query is still told.
#[tokio::test]
async fn query_errors_stay() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let admin = std::env::var("MCP_FORGE_PG_ADMIN_URL").unwrap();
    let app = App::databases(&h, "operator", &[("live", "postgres", &admin)]).await;
    let text = app.fails(&h, "w_live").await;
    assert_eq!(text, "Database error: relation \"t\" does not exist");
}

#[tokio::test]
async fn tenant_owned_errors_stay() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let all = unusable();
    let app = App::databases(&h, "tenant", &borrowed(&all)).await;
    let text = app.fails(&h, "q_far").await;
    assert!(text.starts_with("Database connection failed: "), "{text}");
    for name in ["near", "docs", "cache"] {
        let text = app.fails(&h, &format!("q_{name}")).await;
        let start = "Configuration error: destination not allowed: ";
        assert!(text.starts_with(start), "{name}: {text}");
        assert!(text.contains(".0.0.1"), "{name}: {text}");
        let (_, logged) = app.logged(&h).await.remove(0);
        assert_eq!(logged, text, "{name}");
    }
    let schema = app.schema(&h, "near").await;
    assert!(schema.contains("127.0.0.1"), "{schema}");
}

#[tokio::test]
async fn chain_and_test_run_are_vague_too() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let all = unusable();
    let app = App::databases(&h, "operator", &borrowed(&all)).await;
    for (name, reason) in [("near", "127.0.0.1"), ("docs", "10.0.0.1")] {
        let (tool, chain) = (format!("q_{name}"), format!("c_{name}"));
        let failed = format!("Step 1 of 1 (`{tool}`) failed: {NO_DATABASE}");
        assert_eq!(app.fails(&h, &chain).await, failed);

        // The operator reads why, and what the agent is told.
        let v = app.test_run(&h, &tool).await;
        assert!(v["error"]["message"].to_string().contains(reason), "{v}");
        assert_eq!(v["agent_view"]["text"], NO_DATABASE, "{v}");
        let v = app.test_run(&h, &chain).await;
        assert!(v["error"]["message"].to_string().contains(reason), "{v}");
        let step = &v["response"]["steps"][0]["result"];
        assert!(step.to_string().contains(reason), "{v}");
        assert_eq!(v["agent_view"]["text"], failed, "{v}");
        // And in the builder's preview of a resource.
        let at = format!(
            "/tenants/{}/api/projects/{}/mcp-resources/read?uri=schema://{name}",
            app.slug, app.project
        );
        let v = h.ok(Method::GET, &at, Value::Null).await;
        assert!(v["text"].to_string().contains(reason), "{v}");
    }
    let logged = app.logged(&h).await;
    // Two chain runs of two entries and one plain run, for each.
    assert_eq!(logged.len(), 10, "{logged:?}");
    for (tool, error) in logged {
        assert!(error.ends_with(NO_DATABASE), "{tool}: {error}");
        tells_nothing(&tool, &error);
    }
}

/// Tools of each kind on secrets named `*_KEY` and `*_URL`: every way a
/// secret is read for a call.
async fn every_kind(h: &Hosted, owner: &str) -> (App, [&'static str; 5]) {
    let http =
        json!({"type":"http","method":"GET","base_url":"https://example.com","path_template":"/x"});
    let graphql = json!({"type":"graphql","endpoint":"https://example.com/graphql","operation":"query",
                         "document":"query Me { me { id } }"});
    let client = json!({"type":"oauth2_client_credentials","token_url":"https://example.com/token",
                        "client_id":"forge"});
    let bundle = json!({
        "version": 1,
        "auth_configs": [
            {"name":"plain","kind":{"type":"bearer"},"secret_ref":"sealed:PLAIN_KEY"},
            {"name":"client","kind":client,"secret_ref":"sealed:CLIENT_KEY"},
        ],
        "db_connections": [
            {"name":"rows","driver":"postgres","dsn_ref":"sealed:ROWS_URL"},
            {"name":"docs","driver":"mongodb","dsn_ref":"sealed:DOCS_URL"},
        ],
        "tools": [
            {"name":"http","description":"Get","auth":"plain","kind":http},
            {"name":"oauth","description":"Get","auth":"client","kind":http},
            {"name":"graphql","description":"Get","auth":"plain","kind":graphql},
            {"name":"sql","description":"Get","connection":"rows",
             "kind":{"type":"sql","mode":{"type":"query","sql":"SELECT 1","params":[]}}},
            {"name":"nosql","description":"Get","connection":"docs",
             "kind":{"type":"nosql","operation":"find","target":"products"}},
        ],
    });
    let values = ["PLAIN_KEY", "CLIENT_KEY", "ROWS_URL", "DOCS_URL"];
    let values = values.map(|name| (name.to_owned(), "a-value".to_owned()));
    let app = App::new(h, owner, bundle, &values).await;
    (app, ["http", "oauth", "graphql", "sql", "nosql"])
}

#[tokio::test]
async fn missing_operator_secret_message() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (app, tools) = every_kind(&h, "operator").await;
    app.lose_values(&h).await;
    let (logs, _guard) = Logs::capture();
    for tool in tools {
        assert_eq!(app.fails(&h, tool).await, WAITING_ON_PROVIDER, "{tool}");
        let v = app.test_run(&h, tool).await;
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains(WAITING_ON_PROVIDER), "{tool}: {v}");
    }
    for (tool, error) in app.logged(&h).await {
        assert_eq!(error, WAITING_ON_PROVIDER, "{tool}");
    }
    let log = logs.text();
    for name in ["PLAIN_KEY", "CLIENT_KEY", "ROWS_URL", "DOCS_URL"] {
        assert!(log.contains(&format!("{name} isn't set")), "{name}: {log}");
    }
}

#[tokio::test]
async fn unopenable_operator_secret_message() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), false).await else {
        return;
    };
    let (app, tools) = every_kind(&h, "operator").await;
    let (theirs, _) = every_kind(&h, "tenant").await;
    let (h, _) = with_kek(h, true).await;
    let (logs, _guard) = Logs::capture();
    for tool in tools {
        assert_eq!(app.fails(&h, tool).await, WAITING_ON_PROVIDER, "{tool}");
    }
    for (tool, error) in app.logged(&h).await {
        assert_eq!(error, WAITING_ON_PROVIDER, "{tool}");
    }
    let log = logs.text();
    assert!(
        log.contains("no answer") && log.contains("PLAIN_KEY"),
        "{log}"
    );
    for tool in tools {
        let text = theirs.fails(&h, tool).await;
        assert!(text.contains("no answer"), "{tool}: {text}");
    }
}

/// The secret is handed to the tenant while a call waits on the operator's
/// address: what the call says is still about that address.
#[tokio::test]
async fn handing_over_during_a_call_stays_vague() {
    let Some(h) = Hosted::start(env!("CARGO_CRATE_NAME"), true).await else {
        return;
    };
    let up = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(
            wiremock::ResponseTemplate::new(302)
                .set_body_string("see db.internal")
                .set_delay(Duration::from_secs(3)),
        )
        .mount(&up)
        .await;
    let app = App::databases(&h, "operator", &[("slow", "elasticsearch", &up.uri())]).await;
    let hand_over = async {
        while up.received_requests().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let at = format!("/tenants/{}/projects/app/secrets", app.slug);
        let body = json!({"secrets":{"SLOW_URL":{"owner":"tenant"}}});
        h.ok(Method::PATCH, &at, body).await
    };
    let (text, owners) = tokio::join!(app.fails(&h, "q_slow"), hand_over);
    assert_eq!(owners["secrets"][0]["owner"], "tenant", "{owners}");
    assert_eq!(text, NO_DATABASE);
    assert_eq!(app.logged(&h).await[0].1, NO_DATABASE);
}
