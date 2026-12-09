//! The tenant portal API (`{site}/portal/api`): signed in with the 3a
//! session cookie, writes need the session's CSRF token, members see only
//! what they may use.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::{Hosted, BASE};
use reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

const TEMPLATE: &str = r#"version: 2
variables:
  api: { type: url, description: "The customer's API root" }
secrets:
  key: { description: "The customer's API key" }
overridable: [description, enabled]
auth_configs:
- name: crm
  kind: { type: api_key, location: header, name: x-api-key }
  secret_ref: "{{secret.key}}"
tools:
- name: list_items
  key: list
  description: List items
  auth: crm
  kind: { type: http, method: GET, base_url: "{{var.api}}", path_template: /items }
"#;

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

struct World {
    h: Hosted,
    t: String,
}

/// A tenant with `crm` (from a template, its tool waiting for the `key`
/// secret) and `billing` (a plain bundle).
async fn world() -> Option<World> {
    let h = Hosted::start(env!("CARGO_CRATE_NAME"), false).await?;
    let t = uniq("t");
    let tpl = uniq("tpl");
    h.ok(
        Method::POST,
        "/templates",
        json!({ "slug": tpl, "name": "CRM" }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/templates/{tpl}/versions"),
        json!({ "document": TEMPLATE }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/templates/{tpl}/versions/1/publish"),
        Value::Null,
    )
    .await;
    h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": t, "name": format!("Acme {t}") }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "crm", "name": "CRM", "template": tpl,
                "variables": { "api": "https://api.example.com" } }),
    )
    .await;
    h.ok(
        Method::POST,
        &format!("/tenants/{t}/projects?dry_run=false"),
        json!({ "slug": "billing", "name": "Billing", "bundle": json!({ "version": 1 }).to_string() }),
    )
    .await;
    Some(World { h, t })
}

impl World {
    fn api(&self, path: &str) -> String {
        format!("https://{}.{BASE}/portal/api{path}", self.t)
    }

    /// A browser signed in through an embed link.
    async fn person(&self, role: &str) -> (Browser, String, String) {
        let subject = uniq("sub");
        let email = format!("{subject}@acme.test");
        let link = self
            .h
            .ok(
                Method::POST,
                &format!("/tenants/{}/embed-sessions", self.t),
                json!({ "subject": subject, "email": email, "role": role }),
            )
            .await;
        let b = Browser::new(&self.h, &[&self.t]);
        let landed = b.follow(link["url"].as_str().unwrap()).await;
        assert!(landed.status < 400, "{}", landed.body);
        let (s, session) = b.api(Method::GET, &self.api("/session"), None, None).await;
        assert_eq!(s, 200, "{session}");
        let csrf = session["csrf"].as_str().unwrap().to_owned();
        (b, csrf, email)
    }

    async fn member_id(&self, email: &str) -> String {
        let list = self
            .h
            .ok(
                Method::GET,
                &format!("/tenants/{}/members", self.t),
                Value::Null,
            )
            .await;
        list.as_array()
            .unwrap()
            .iter()
            .find(|m| m["email"] == json!(email))
            .unwrap_or_else(|| panic!("{email} not in {list}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

#[tokio::test]
async fn session_shows_person_and_role() {
    let Some(w) = world().await else { return };
    let (b, _, email) = w.person("admin").await;
    let (s, v) = b.api(Method::GET, &w.api("/session"), None, None).await;
    assert_eq!(s, 200);
    assert_eq!(v["tenant"]["slug"], json!(w.t));
    assert_eq!(v["tenant"]["name"], json!(format!("Acme {}", w.t)));
    assert_eq!(v["person"]["email"], json!(email));
    assert_eq!(v["role"], "admin");
    assert!(v["csrf"].as_str().is_some_and(|c| c.len() >= 20));
}

#[tokio::test]
async fn signed_out_gets_login_url() {
    let Some(w) = world().await else { return };
    let b = Browser::new(&w.h, &[&w.t]);
    let (s, v) = b.api(Method::GET, &w.api("/projects"), None, None).await;
    assert_eq!(s, 401, "{v}");
    assert_eq!(v["error"]["code"], "signed_out");
    assert!(
        v["error"]["login"]
            .as_str()
            .is_some_and(|l| l.starts_with("/auth/login?next=")),
        "{v}"
    );
    // Nothing on the bare base domain.
    let (s, _) = b
        .api(
            Method::GET,
            &format!("https://{BASE}/portal/api/session"),
            None,
            None,
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn member_sees_only_reach() {
    let Some(w) = world().await else { return };
    let (b, _, email) = w.person("member").await;
    let id = w.member_id(&email).await;
    w.h.ok(
        Method::PATCH,
        &format!("/tenants/{}/members/{id}", w.t),
        json!({ "projects": ["crm"] }),
    )
    .await;
    let (s, v) = b.api(Method::GET, &w.api("/projects"), None, None).await;
    assert_eq!(s, 200, "{v}");
    let slugs: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, ["crm"]);
    let (s, _) = b
        .api(Method::GET, &w.api("/projects/billing"), None, None)
        .await;
    assert_eq!(s, 404);
    let (s, _) = b
        .api(Method::GET, &w.api("/projects/crm"), None, None)
        .await;
    assert_eq!(s, 200);

    // An admin sees both.
    let (a, _, _) = w.person("admin").await;
    let (_, v) = a.api(Method::GET, &w.api("/projects"), None, None).await;
    assert_eq!(v.as_array().unwrap().len(), 2, "{v}");
}

#[tokio::test]
async fn project_detail_lists_tools_and_missing_secrets() {
    let Some(w) = world().await else { return };
    let (b, _, _) = w.person("admin").await;
    let (s, v) = b
        .api(Method::GET, &w.api("/projects/crm"), None, None)
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["slug"], "crm");
    assert_eq!(
        v["mcp_url"],
        json!(format!("https://{}.{BASE}/mcp/crm", w.t))
    );
    assert_eq!(v["template"]["version"], 1);
    let tool = &v["tools"][0];
    assert_eq!(tool["name"], "list_items");
    assert_eq!(tool["enabled"], false);
    assert_eq!(tool["needs_setup"], true);
    assert_eq!(tool["overridable"], json!(["description", "enabled"]));
    assert_eq!(
        v["secrets"],
        json!([{ "name": "key", "description": "The customer's API key", "set": false }])
    );
    // The list says the same in short.
    let (_, list) = b.api(Method::GET, &w.api("/projects"), None, None).await;
    let crm = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["slug"] == "crm")
        .unwrap();
    assert_eq!(crm["needs_setup"], 1);
    assert_eq!(crm["missing_secrets"], json!(["key"]));
    assert_eq!(crm["tools"], 1);
}

#[tokio::test]
async fn writes_need_csrf() {
    let Some(w) = world().await else { return };
    let (b, csrf, _) = w.person("admin").await;
    let url = w.api("/projects/crm/tools/list_items");
    let body = json!({ "description": "Our items" });
    let (s, v) = b.api(Method::PATCH, &url, Some(body.clone()), None).await;
    assert_eq!((s, v["error"]["code"].clone()), (403, json!("csrf")), "{v}");
    let (s, _) = b
        .api(Method::PATCH, &url, Some(body.clone()), Some("wrong"))
        .await;
    assert_eq!(s, 403);
    let (s, v) = b.api(Method::PATCH, &url, Some(body), Some(&csrf)).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["description"], "Our items");
    // Members can't change tools at all.
    let (m, mcsrf, _) = w.person("member").await;
    let (s, v) = m
        .api(
            Method::PATCH,
            &url,
            Some(json!({ "enabled": true })),
            Some(&mcsrf),
        )
        .await;
    assert_eq!(
        (s, v["error"]["code"].clone()),
        (403, json!("forbidden")),
        "{v}"
    );
}

#[tokio::test]
async fn path_session_cant_reach_other_tenant() {
    let Some(w) = world().await else { return };
    let other = uniq("g");
    w.h.ok(
        Method::POST,
        "/tenants",
        json!({ "slug": other, "name": other }),
    )
    .await;
    let link =
        w.h.ok(
            Method::POST,
            &format!("/tenants/{}/embed-sessions", w.t),
            json!({ "subject": uniq("s"), "role": "admin" }),
        )
        .await;
    let path_link = link["url"].as_str().unwrap().replace(
        &format!("https://{}.{BASE}", w.t),
        &format!("https://{BASE}/t/{}", w.t),
    );
    let b = Browser::new(&w.h, &[]);
    b.follow(&path_link).await;
    let mine = format!("https://{BASE}/t/{}/portal/api/session", w.t);
    assert_eq!(b.api(Method::GET, &mine, None, None).await.0, 200);
    let token = b
        .cookie(BASE, "forge_session")
        .expect("a path session cookie");
    b.plant(BASE, &format!("/t/{other}"), "forge_session", &token);
    let theirs = format!("https://{BASE}/t/{other}/portal/api/session");
    assert_eq!(b.api(Method::GET, &theirs, None, None).await.0, 401);
}

const SECRET_VALUE: &str = "s3cret-value-9f8e7d";

#[tokio::test]
async fn admin_sets_secret_and_enables_tool() {
    let Some(w) = world().await else { return };
    let (b, csrf, _) = w.person("admin").await;
    let (s, v) = b
        .api(
            Method::PUT,
            &w.api("/secrets/key"),
            Some(json!({ "value": SECRET_VALUE })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["name"], "key");
    let (_, p) = b
        .api(Method::GET, &w.api("/projects/crm"), None, None)
        .await;
    assert_eq!(p["secrets"][0]["set"], true, "{p}");
    assert_eq!(p["tools"][0]["needs_setup"], false, "{p}");
    let (s, v) = b
        .api(
            Method::PATCH,
            &w.api("/projects/crm/tools/list_items"),
            Some(json!({ "enabled": true })),
            Some(&csrf),
        )
        .await;
    assert_eq!((s, v["enabled"].clone()), (200, json!(true)), "{v}");
}

#[tokio::test]
async fn secrets_are_write_only() {
    let Some(w) = world().await else { return };
    let (b, csrf, _) = w.person("admin").await;
    let (s, _) = b
        .api(
            Method::PUT,
            &w.api("/secrets/key"),
            Some(json!({ "value": SECRET_VALUE })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200);
    let (s, list) = b.api(Method::GET, &w.api("/secrets"), None, None).await;
    assert_eq!(s, 200, "{list}");
    assert_eq!(list["secrets"][0]["name"], "key", "{list}");
    assert_eq!(list["secrets"][0]["used_by"], json!(["crm"]), "{list}");
    assert_eq!(list["missing"], json!([]), "{list}");
    let (_, detail) = b
        .api(Method::GET, &w.api("/projects/crm"), None, None)
        .await;
    let audit =
        w.h.ok(Method::GET, &format!("/audit?tenant={}", w.t), Value::Null)
            .await;
    for v in [&list, &detail, &audit] {
        assert!(!v.to_string().contains(SECRET_VALUE), "{v}");
    }
    // Removing it.
    let (s, _) = b
        .api(Method::DELETE, &w.api("/secrets/key"), None, Some(&csrf))
        .await;
    assert_eq!(s, 204);
    let (_, list) = b.api(Method::GET, &w.api("/secrets"), None, None).await;
    assert_eq!(list["secrets"], json!([]));
    assert_eq!(
        list["missing"],
        json!([{ "name": "key", "projects": ["crm"] }])
    );
    let (s, _) = b
        .api(Method::DELETE, &w.api("/secrets/key"), None, Some(&csrf))
        .await;
    assert_eq!(s, 404);
    // Members can't see or set secrets.
    let (m, mcsrf, _) = w.person("member").await;
    assert_eq!(
        m.api(Method::GET, &w.api("/secrets"), None, None).await.0,
        403
    );
    let (s, _) = m
        .api(
            Method::PUT,
            &w.api("/secrets/key"),
            Some(json!({ "value": "x" })),
            Some(&mcsrf),
        )
        .await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn keys_issue_and_revoke() {
    let Some(w) = world().await else { return };
    let (b, csrf, email) = w.person("admin").await;
    let me = w.member_id(&email).await;
    let (s, k) = b
        .api(
            Method::POST,
            &w.api("/projects/crm/keys"),
            Some(json!({ "name": "agent", "owner": { "member": me } })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201, "{k}");
    let secret = k["key"].as_str().unwrap();
    assert!(secret.starts_with("mcpf_"));
    let (_, list) = b
        .api(Method::GET, &w.api("/projects/crm/keys"), None, None)
        .await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert!(!list.to_string().contains(secret));
    let id = k["id"].as_str().unwrap();
    let (s, _) = b
        .api(
            Method::DELETE,
            &w.api(&format!("/keys/{id}")),
            None,
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 204);
    let (_, list) = b
        .api(Method::GET, &w.api("/projects/crm/keys"), None, None)
        .await;
    assert_eq!(list, json!([]));
    let (m, mcsrf, _) = w.person("member").await;
    let (s, _) = m
        .api(
            Method::POST,
            &w.api("/projects/crm/keys"),
            Some(json!({ "name": "x" })),
            Some(&mcsrf),
        )
        .await;
    assert_eq!(s, 403);
    assert_eq!(
        m.api(Method::GET, &w.api("/projects/crm/keys"), None, None)
            .await
            .0,
        403
    );
}

#[tokio::test]
async fn portal_writes_are_audited_as_person() {
    let Some(w) = world().await else { return };
    let (b, csrf, _) = w.person("admin").await;
    b.api(
        Method::PUT,
        &w.api("/secrets/key"),
        Some(json!({ "value": SECRET_VALUE })),
        Some(&csrf),
    )
    .await;
    let log =
        w.h.ok(Method::GET, &format!("/audit?tenant={}", w.t), Value::Null)
            .await;
    let e = &log[0];
    assert_eq!(
        e["action"], "portal PUT /portal/api/secrets/{name}",
        "{log}"
    );
    assert!(e["actor"].as_str().unwrap().starts_with("person:"), "{log}");
    assert_eq!(e["target"], "/portal/api/secrets/key");
    assert_eq!(e["details"], json!({}));
    // Refused writes aren't recorded.
    b.api(
        Method::PUT,
        &w.api("/secrets/key"),
        Some(json!({ "value": "x" })),
        None,
    )
    .await;
    let again =
        w.h.ok(Method::GET, &format!("/audit?tenant={}", w.t), Value::Null)
            .await;
    assert_eq!(
        again.as_array().unwrap().len(),
        log.as_array().unwrap().len()
    );
}

#[tokio::test]
async fn template_rules_apply_in_portal() {
    let Some(w) = world().await else { return };
    let (b, csrf, _) = w.person("admin").await;
    let (s, v) = b
        .api(
            Method::PATCH,
            &w.api("/projects/crm/tools/list_items"),
            Some(json!({ "tags": ["x"] })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    assert!(v.to_string().contains("set by the template"), "{v}");
}

#[tokio::test]
async fn operator_lists_projects_and_deletes_secrets() {
    let Some(w) = world().await else { return };
    let list =
        w.h.ok(
            Method::GET,
            &format!("/tenants/{}/projects", w.t),
            Value::Null,
        )
        .await;
    let slugs: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, ["billing", "crm"], "{list}");
    let crm = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["slug"] == "crm")
        .unwrap();
    assert_eq!(crm["template"]["version"], 1, "{list}");
    let tool = crm["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "list_items")
        .unwrap_or_else(|| panic!("no list_items tool: {list}"));
    assert!(tool["enabled"].is_boolean(), "{list}");
    w.h.ok(
        Method::PUT,
        &format!("/tenants/{}/secrets/key", w.t),
        json!({ "value": SECRET_VALUE }),
    )
    .await;
    let (s, _) =
        w.h.api(
            Method::DELETE,
            &format!("/tenants/{}/secrets/key", w.t),
            hosted_common::BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 204);
    let (s, _) =
        w.h.api(
            Method::DELETE,
            &format!("/tenants/{}/secrets/key", w.t),
            hosted_common::BOOT,
            Value::Null,
        )
        .await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn admin_manages_members() {
    let Some(w) = world().await else { return };
    let (b, csrf, _) = w.person("admin").await;
    let email = format!("{}@acme.test", uniq("bob"));
    let (s, m) = b
        .api(
            Method::POST,
            &w.api("/members"),
            Some(json!({ "email": email, "role": "member", "projects": ["crm"] })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 201, "{m}");
    assert_eq!(m["projects"], json!(["crm"]));
    let id = m["id"].as_str().unwrap();
    let (s, m) = b
        .api(
            Method::PATCH,
            &w.api(&format!("/members/{id}")),
            Some(json!({ "role": "admin", "projects": null })),
            Some(&csrf),
        )
        .await;
    assert_eq!(
        (s, m["role"].clone(), m["projects"].clone()),
        (200, json!("admin"), Value::Null),
        "{m}"
    );
    let (_, list) = b.api(Method::GET, &w.api("/members"), None, None).await;
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|x| x["email"] == json!(email)),
        "{list}"
    );
    let (s, _) = b
        .api(
            Method::DELETE,
            &w.api(&format!("/members/{id}")),
            None,
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 204);
    // Members can't manage members, or even list them.
    let (m, mcsrf, _) = w.person("member").await;
    assert_eq!(
        m.api(Method::GET, &w.api("/members"), None, None).await.0,
        403
    );
    let (s, _) = m
        .api(
            Method::POST,
            &w.api("/members"),
            Some(json!({ "email": "x@y.z", "role": "admin" })),
            Some(&mcsrf),
        )
        .await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn admin_cant_remove_self() {
    let Some(w) = world().await else { return };
    let (b, csrf, email) = w.person("admin").await;
    let id = w.member_id(&email).await;
    let (s, v) = b
        .api(
            Method::DELETE,
            &w.api(&format!("/members/{id}")),
            None,
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 409, "{v}");
    let (s, v) = b
        .api(
            Method::PATCH,
            &w.api(&format!("/members/{id}")),
            Some(json!({ "role": "member" })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 409, "{v}");
    // Changing their own project list is fine.
    let (s, _) = b
        .api(
            Method::PATCH,
            &w.api(&format!("/members/{id}")),
            Some(json!({ "projects": null })),
            Some(&csrf),
        )
        .await;
    assert_eq!(s, 200);
}

/// A grant for the person behind `email`, made the way OAuth makes them.
async fn grant_for(w: &World, email: &str) -> String {
    let tid =
        w.h.ok(Method::GET, &format!("/tenants/{}", w.t), Value::Null)
            .await["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
    let ts = w.h.state.store.tenant(forge_core::TenantId(tid));
    let member: uuid::Uuid = w.member_id(email).await.parse().unwrap();
    let subject = ts.get_member(member).await.unwrap().identity_id.unwrap();
    let crm = ts.get_project_by_slug("crm").await.unwrap();
    let (client, _) = ts
        .register_oauth_client("Claude", &["https://claude.ai/cb".into()], "none")
        .await
        .unwrap();
    ts.create_oauth_grant(
        &client.client_id,
        crm.id,
        Some(email),
        Some(subject),
        chrono::Duration::hours(1),
        chrono::Duration::days(30),
    )
    .await
    .unwrap()
    .grant
    .id
    .to_string()
}

#[tokio::test]
async fn member_grants_are_own() {
    let Some(w) = world().await else { return };
    let (a, acsrf, aemail) = w.person("admin").await;
    let (m, mcsrf, memail) = w.person("member").await;
    let admins = grant_for(&w, &aemail).await;
    let mine = grant_for(&w, &memail).await;
    let (_, list) = m.api(Method::GET, &w.api("/grants"), None, None).await;
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [mine.as_str()], "{list}");
    assert_eq!(list[0]["project"], "crm");
    assert_eq!(list[0]["client_name"], "Claude");
    // Someone else's: as if it didn't exist.
    let (s, _) = m
        .api(
            Method::DELETE,
            &w.api(&format!("/grants/{admins}")),
            None,
            Some(&mcsrf),
        )
        .await;
    assert_eq!(s, 404);
    let (s, _) = m
        .api(
            Method::DELETE,
            &w.api(&format!("/grants/{mine}")),
            None,
            Some(&mcsrf),
        )
        .await;
    assert_eq!(s, 204);
    // The admin sees and revokes anyone's.
    let (_, all) = a.api(Method::GET, &w.api("/grants"), None, None).await;
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
    assert_eq!(all[0]["subject_email"], json!(aemail));
    let (s, _) = a
        .api(
            Method::DELETE,
            &w.api(&format!("/grants/{admins}")),
            None,
            Some(&acsrf),
        )
        .await;
    assert_eq!(s, 204);
}

#[tokio::test]
async fn calls_respect_reach() {
    let Some(w) = world().await else { return };
    let (b, _, email) = w.person("member").await;
    let id = w.member_id(&email).await;
    w.h.ok(
        Method::PATCH,
        &format!("/tenants/{}/members/{id}", w.t),
        json!({ "projects": ["crm"] }),
    )
    .await;
    let (s, v) = b
        .api(Method::GET, &w.api("/calls?project=crm"), None, None)
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v, json!([]));
    let (s, _) = b
        .api(Method::GET, &w.api("/calls?project=billing"), None, None)
        .await;
    assert_eq!(s, 404);
    let (s, _) = b.api(Method::GET, &w.api("/calls"), None, None).await;
    assert_eq!(s, 400);
}

#[tokio::test]
async fn embed_link_requests_are_validated() {
    let Some(w) = world().await else { return };
    let (s, v) =
        w.h.api(
            Method::POST,
            &format!("/tenants/{}/embed-sessions", w.t),
            hosted_common::BOOT,
            json!({ "subject": "u-1", "email": "not-an-email", "ttl_secs": 9999 }),
        )
        .await;
    assert_eq!(s, 422, "{v}");
    let text = v.to_string();
    assert!(text.contains("email") && text.contains("ttl_secs"), "{v}");
    let made =
        w.h.ok(
            Method::POST,
            &format!("/tenants/{}/embed-sessions", w.t),
            json!({ "subject": "u-1", "email": " ana@example.com ", "role": "member" }),
        )
        .await;
    assert!(
        made["url"].as_str().unwrap().contains("/auth/embed?token="),
        "{made}"
    );
}
