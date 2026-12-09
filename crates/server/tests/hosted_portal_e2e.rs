//! Phase 3b "done when", over HTTP only: an operator sets up a tenant, its
//! admin runs it from the portal, a member sees only what they may use,
//! every write is audited as its person, and the pages are on the right
//! hosts.
#![cfg(feature = "hosted")]

mod hosted_common;

use hosted_common::browser::Browser;
use hosted_common::mock_idp::MockIdp;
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
  enabled: false
  kind: { type: http, method: GET, base_url: "{{var.api}}", path_template: /items }
"#;

const SECRET_VALUE: &str = "sk-live-e2e-very-secret";

fn uniq(p: &str) -> String {
    format!("{p}{}", &Uuid::new_v4().simple().to_string()[..8])
}

#[tokio::test]
async fn portal_end_to_end() {
    let idp = MockIdp::start().await;
    let Some(h) = Hosted::start_oidc(env!("CARGO_CRATE_NAME"), &idp).await else {
        return;
    };
    // The operator: a template, a tenant, a project from the template, a plain one.
    let (t, tpl) = (uniq("t"), uniq("tpl"));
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
        json!({ "slug": t, "name": "Acme" }),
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
    let api = |p: &str| format!("https://{t}.{BASE}/portal/api{p}");

    // Alice, admin, arrives through an embed link and lands on the portal.
    let link = h
        .ok(
            Method::POST,
            &format!("/tenants/{t}/embed-sessions"),
            json!({ "subject": uniq("alice"), "email": "alice@acme.test", "role": "admin" }),
        )
        .await;
    let alice = Browser::new(&h, &[&t]);
    let landed = alice.follow(link["url"].as_str().unwrap()).await;
    assert_eq!(landed.status, 200, "{}", landed.body);
    assert!(landed.body.contains("forge-portal"), "{}", landed.body);
    let (_, session) = alice.api(Method::GET, &api("/session"), None, None).await;
    let acsrf = session["csrf"].as_str().unwrap().to_owned();
    // The portal names her member id (her own keys' owner) and the admin pages.
    assert!(
        session["member_id"]
            .as_str()
            .is_some_and(|id| id.parse::<uuid::Uuid>().is_ok()),
        "{session}"
    );
    for page in ["users", "access", "connect", "verify"] {
        assert!(
            session["pages"].as_array().unwrap().contains(&json!(page)),
            "{session}"
        );
    }

    // The project needs its secret; she sets it and turns the tool on.
    let (_, projects) = alice.api(Method::GET, &api("/projects"), None, None).await;
    let crm = projects
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["slug"] == "crm")
        .unwrap();
    assert_eq!(crm["missing_secrets"], json!(["key"]), "{projects}");
    assert_eq!(crm["needs_setup"], 1);
    let (s, _) = alice
        .api(
            Method::PUT,
            &api("/secrets/key"),
            Some(json!({ "value": SECRET_VALUE })),
            Some(&acsrf),
        )
        .await;
    assert_eq!(s, 200);
    let (s, tool) = alice
        .api(
            Method::PATCH,
            &api("/projects/crm/tools/list_items"),
            Some(json!({ "enabled": true })),
            Some(&acsrf),
        )
        .await;
    assert_eq!(s, 200, "{tool}");
    let (_, detail) = alice
        .api(Method::GET, &api("/projects/crm"), None, None)
        .await;
    assert_eq!(detail["tools"][0]["enabled"], true, "{detail}");
    assert_eq!(detail["tools"][0]["needs_setup"], false, "{detail}");

    // Bob joins, limited to crm; Alice issues an access key.
    let (s, bob_member) = alice
        .api(
            Method::POST,
            &api("/members"),
            Some(json!({ "email": "bob@acme.test", "role": "member", "projects": ["crm"] })),
            Some(&acsrf),
        )
        .await;
    assert_eq!(s, 201, "{bob_member}");
    let (s, key) = alice
        .api(
            Method::POST,
            &api("/projects/crm/keys"),
            Some(json!({ "name": "ci", "owner": h.owner(&t).await })),
            Some(&acsrf),
        )
        .await;
    assert_eq!(s, 201, "{key}");
    assert!(key["key"].as_str().unwrap().starts_with("mcpf_"));

    // Bob signs in through the identity provider with his verified email.
    idp.sign_in_as(&uniq("bob"), Some("bob@acme.test"), true);
    let bob = Browser::new(&h, &[&t]);
    let page = bob
        .follow(&format!("https://{t}.{BASE}/auth/login?via=oidc"))
        .await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("forge-portal"), "{}", page.body);
    let (_, session) = bob.api(Method::GET, &api("/session"), None, None).await;
    assert_eq!(session["role"], "member", "{session}");
    for page in ["users", "access", "connect", "verify", "keys"] {
        assert!(
            !session["pages"].as_array().unwrap().contains(&json!(page)),
            "{session}"
        );
    }
    let bcsrf = session["csrf"].as_str().unwrap().to_owned();
    let (_, mine) = bob.api(Method::GET, &api("/projects"), None, None).await;
    let slugs: Vec<&str> = mine
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, ["crm"], "{mine}");
    assert_eq!(
        bob.api(Method::GET, &api("/projects/billing"), None, None)
            .await
            .0,
        404
    );
    let (s, grants) = bob.api(Method::GET, &api("/grants"), None, None).await;
    assert_eq!((s, grants), (200, json!([])));
    for path in ["/secrets", "/members", "/projects/crm/keys"] {
        assert_eq!(
            bob.api(Method::GET, &api(path), None, None).await.0,
            403,
            "{path}"
        );
    }
    // A write without the CSRF token is refused before anything else.
    let (s, _) = bob
        .api(
            Method::DELETE,
            &api(&format!("/grants/{}", Uuid::new_v4())),
            None,
            None,
        )
        .await;
    assert_eq!(s, 403);
    let (s, _) = bob
        .api(
            Method::DELETE,
            &api(&format!("/grants/{}", Uuid::new_v4())),
            None,
            Some(&bcsrf),
        )
        .await;
    assert_eq!(s, 404);

    // Every write is in the audit log as Alice, and no secret value is.
    let audit = h
        .ok(Method::GET, &format!("/audit?tenant={t}"), Value::Null)
        .await;
    assert!(!audit.to_string().contains(SECRET_VALUE));
    let portal: Vec<(&str, &str)> = audit
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["action"].as_str().unwrap().starts_with("portal "))
        .map(|a| (a["actor"].as_str().unwrap(), a["action"].as_str().unwrap()))
        .collect();
    let actions: Vec<&str> = portal.iter().rev().map(|(_, a)| *a).collect();
    assert_eq!(
        actions,
        [
            "portal PUT /portal/api/secrets/{name}",
            "portal PATCH /portal/api/projects/{project}/tools/{tool}",
            "portal POST /portal/api/members",
            "portal POST /portal/api/projects/{project}/keys",
        ],
        "{audit}"
    );
    // All four by the same person (Alice: Bob made no successful write).
    let actors: std::collections::BTreeSet<&str> = portal.iter().map(|(a, _)| *a).collect();
    assert_eq!(actors.len(), 1, "{audit}");
    assert!(actors.iter().all(|a| a.starts_with("person:")), "{audit}");

    // Pages on the right hosts only.
    let get = |host: String, path: &str| {
        let url = h.url(&host, path);
        let c = h.http(&host);
        async move { c.get(url).send().await.unwrap() }
    };
    let r = get(format!("{t}.{BASE}"), "/").await;
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("frame-ancestors 'none'"));
    let r = get(BASE.into(), "/console").await;
    assert_eq!(r.status(), 200);
    assert!(r.headers().contains_key("content-security-policy"));
    assert_eq!(get(format!("{t}.{BASE}"), "/console").await.status(), 404);
    assert_eq!(get(BASE.into(), "/").await.status(), 404);
}
